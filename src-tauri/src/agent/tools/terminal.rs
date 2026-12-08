use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

use crate::cancel::Cancel;
use crate::util::now_ms;

use super::Outcome;

const MAX_OUTPUT: usize = 12000;

pub struct RunResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub killed_by: &'static str,
    pub spawn_error: String,
    pub ms: u64,
}

pub fn truncate(text: &str) -> String {
    let len = text.chars().count();
    if len <= MAX_OUTPUT {
        return text.to_string();
    }
    let head: String = text.chars().take(MAX_OUTPUT).collect();
    format!("{}\n…（输出已截断，共 {} 字）", head, len)
}

fn rx(pattern: &str) -> Regex {
    Regex::new(pattern).expect("invalid regex")
}

fn cached(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| rx(pattern))
}

/// 交互式命令直接拒绝，不静默挂起
pub fn classify(command: &str) -> String {
    if cached(&INTERACTIVE, r"(?i)^\s*(vim?|nvim|nano|emacs|top|htop|less|more|man|watch)\b").is_match(command) {
        return "交互式编辑器或分页器".into();
    }
    if cached(&PASSWORD, r"(?i)\bsudo\b|\bssh-keygen\b").is_match(command) {
        return "可能要求输入密码的命令".into();
    }
    if cached(&SSH, r"(?i)^\s*ssh\s+\S+").is_match(command)
        && !cached(&SSH_CMD, r"\s-\w*[cC]\s").is_match(command)
    {
        return "交互式 SSH 会话".into();
    }
    if cached(&BARE_SHELL, r"(?i)^\s*(python|node|npm|pnpm|yarn|powershell|pwsh|cmd|bash|zsh)\s*$").is_match(command) {
        return "交互式 shell".into();
    }
    String::new()
}

static INTERACTIVE: OnceLock<Regex> = OnceLock::new();
static PASSWORD: OnceLock<Regex> = OnceLock::new();
static SSH: OnceLock<Regex> = OnceLock::new();
static SSH_CMD: OnceLock<Regex> = OnceLock::new();
static BARE_SHELL: OnceLock<Regex> = OnceLock::new();

/* ---------------- 进程树收尾（Job Object） ---------------- */

#[cfg(windows)]
mod job {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    pub struct Job(pub HANDLE);

    // 句柄只是内核对象引用，跨 await 传递是安全的
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    pub fn create() -> Option<Job> {
        unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok.is_err() {
                let _ = CloseHandle(job);
                return None;
            }
            Some(Job(job))
        }
    }

    pub fn assign(job: &Job, pid: u32) {
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) {
                let _ = AssignProcessToJobObject(job.0, process);
                let _ = CloseHandle(process);
            }
        }
    }

    pub fn terminate(job: &Job) {
        unsafe {
            let _ = TerminateJobObject(job.0, 1);
        }
    }
}

async fn read_capped<R>(mut reader: R, cap: usize) -> String
where
    R: AsyncReadExt + Unpin,
{
    let mut out = String::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.len() < cap {
                    out.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
        }
    }
    out
}

fn spawn_shell(command: &str, cwd: &str, envs: &[(String, String)]) -> std::io::Result<Child> {
    let mut cmd = Command::new("cmd.exe");
    cmd.arg("/d").arg("/s").arg("/c");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.as_std_mut().raw_arg(format!("\"{}\"", command));
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        cmd.arg(command);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
}

#[allow(dead_code)]
pub async fn run_command(command: &str, cwd: &str, timeout_secs: u64, cancel: &Cancel) -> RunResult {
    run_command_with_env(command, cwd, timeout_secs, cancel, &[]).await
}

/// 带额外环境变量的执行；用于把日志目录 / 会话 id 传给命令，方便模型自己 grep 日志
pub async fn run_command_with_env(
    command: &str,
    cwd: &str,
    timeout_secs: u64,
    cancel: &Cancel,
    envs: &[(String, String)],
) -> RunResult {
    let started = Instant::now();
    let started_ms = now_ms();

    let child = match spawn_shell(command, cwd, envs) {
        Ok(c) => c,
        Err(e) => {
            return RunResult {
                code: None,
                stdout: String::new(),
                stderr: String::new(),
                killed_by: "",
                spawn_error: e.to_string(),
                ms: (now_ms().saturating_sub(started_ms)) as u64,
            }
        }
    };

    let mut child = child;

    #[cfg(windows)]
    let job = job::create();
    #[cfg(windows)]
    if let (Some(j), Some(pid)) = (&job, child.id()) {
        job::assign(j, pid);
    }

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_task = tokio::spawn(async move {
        match stdout {
            Some(s) => read_capped(s, MAX_OUTPUT * 2).await,
            None => String::new(),
        }
    });
    let err_task = tokio::spawn(async move {
        match stderr {
            Some(s) => read_capped(s, MAX_OUTPUT * 2).await,
            None => String::new(),
        }
    });

    let mut killed_by = "";
    let mut code: Option<i32> = None;
    let deadline = tokio::time::sleep(Duration::from_secs(timeout_secs.max(5)));
    let mut wait = Box::pin(child.wait());

    tokio::select! {
        biased;
        status = &mut wait => {
            code = status.ok().and_then(|s| s.code());
        }
        _ = cancel.cancelled() => {
            killed_by = "aborted";
        }
        _ = deadline => {
            killed_by = "timeout";
        }
    }

    if !killed_by.is_empty() {
        #[cfg(windows)]
        if let Some(j) = &job {
            job::terminate(j);
        }
        #[cfg(windows)]
        {
            code = (&mut wait).await.ok().and_then(|s| s.code());
        }
        #[cfg(not(windows))]
        {
            // 非 Windows 平台由 kill_on_drop 在 Child 释放时收尾
            drop(wait);
        }
    }

    let stdout = out_task.await.unwrap_or_default();
    let stderr = err_task.await.unwrap_or_default();

    RunResult {
        code,
        stdout: truncate(&stdout),
        stderr: truncate(&stderr),
        killed_by,
        spawn_error: String::new(),
        ms: started.elapsed().as_millis() as u64,
    }
}

pub fn spec(timeout: u64) -> Value {
    super::spec(
        "terminal",
        "在工作区目录执行一条命令并返回退出码与输出。用于读写文件、运行脚本与测试、查看目录。不支持交互式程序（vim、top 等）与需要输入密码的命令，遇到会直接失败。",
        serde_json::json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "要执行的命令，工作目录已设为任务工作区" },
                "timeout": { "type": "number", "description": format!("超时秒数，默认 {}", timeout) }
            },
            "required": ["command"]
        }),
    )
}

#[allow(dead_code)]
pub async fn execute(args: &Value, workspace: &str, default_timeout: u64, cancel: &Cancel) -> Outcome {
    execute_with_env(args, workspace, default_timeout, cancel, &[]).await
}

/// 同 execute，额外注入环境变量（SILO_LOG_DIR / SILO_SESSION_ID 等）
pub async fn execute_with_env(
    args: &Value,
    workspace: &str,
    default_timeout: u64,
    cancel: &Cancel,
    envs: &[(String, String)],
) -> Outcome {
    let command = args.get("command").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if command.is_empty() {
        return Outcome::err("缺少命令", "错误：缺少 command 参数。");
    }
    let blocked = classify(&command);
    if !blocked.is_empty() {
        return Outcome::err(
            format!("已拒绝：{}", blocked),
            format!("错误：不支持{}，请改用非交互命令。", blocked),
        );
    }
    let cwd = if workspace.trim().is_empty() {
        std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| ".".into())
    } else {
        workspace.trim().to_string()
    };
    let secs = args
        .get("timeout")
        .and_then(|v| v.as_f64())
        .map(|v| v as u64)
        .unwrap_or(default_timeout)
        .clamp(5, 600);

    let res = run_command_with_env(&command, &cwd, secs, cancel, envs).await;
    if !res.spawn_error.is_empty() {
        return Outcome::err("启动失败", format!("错误：{}", res.spawn_error));
    }

    let code_text = match res.code {
        Some(c) => c.to_string(),
        None => "无（被终止）".to_string(),
    };
    let mut head = vec![
        format!("$ {}", command),
        format!("退出码：{}", code_text),
        format!("工作目录：{}", cwd),
        format!(
            "耗时：{:.1}s{}{}",
            res.ms as f64 / 1000.0,
            if res.killed_by == "timeout" { format!("（超时 {}s 已终止）", secs) } else { String::new() },
            if res.killed_by == "aborted" { "（已中断）".to_string() } else { String::new() },
        ),
    ]
    .join("\n");
    head.push('\n');

    let mut parts = vec![head.trim_end().to_string()];
    if !res.stdout.is_empty() {
        parts.push(format!("--- stdout ---\n{}", res.stdout));
    }
    if !res.stderr.is_empty() {
        parts.push(format!("--- stderr ---\n{}", res.stderr));
    }

    let ok = res.killed_by.is_empty() && res.code == Some(0);
    Outcome {
        ok,
        summary: format!(
            "退出码 {}{}",
            res.code.map(|c| c.to_string()).unwrap_or_else(|| "—".into()),
            if res.killed_by.is_empty() { String::new() } else { format!(" · {}", res.killed_by) }
        ),
        content: parts.join("\n\n"),
        evidence: Some(format!("{} → 退出码 {}", command, code_text)),
        sources: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_interactive_commands() {
        assert_eq!(classify("vim a.txt"), "交互式编辑器或分页器");
        assert!(classify("sudo shutdown /s").contains("密码"));
        assert_eq!(classify("ssh host -c ls"), "");
        assert_eq!(classify("ssh host"), "交互式 SSH 会话");
        assert_eq!(classify("cargo test"), "");
    }

    #[tokio::test]
    async fn injected_env_reaches_command() {
        let dir = std::env::temp_dir().join(format!("silo-env-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let envs = vec![
            ("SILO_SESSION_ID".to_string(), "sess-env-1".to_string()),
            ("SILO_LOG_DIR".to_string(), dir.to_string_lossy().to_string()),
        ];
        let out = execute_with_env(
            &serde_json::json!({ "command": "echo %SILO_SESSION_ID%" }),
            dir.to_string_lossy().as_ref(),
            10,
            &Cancel::new(),
            &envs,
        )
        .await;
        assert!(out.ok, "命令应成功：{}", out.content);
        assert!(out.content.contains("sess-env-1"), "应能读到注入的会话 id：{}", out.content);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
