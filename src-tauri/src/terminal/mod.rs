//! 终端会话管理器。
//!
//! 一个 `terminal` 工具覆盖完整生命周期：open / exec / run / read / write /
//! status / list / kill。会话进程使用管道 stdin/stdout（无 PTY），输出进入每会话
//! 256 KB 的环形缓冲，按字符游标增量读取，同时节流推送给终端画布。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};

use crate::agent::tools::Outcome;
use crate::cancel::Cancel;
use crate::util::now_ms;

/// 每会话保留的输出上限（字符）
const CAP: usize = 256 * 1024;
/// 模型一次最多看到的输出
const MAX_OUTPUT: usize = 12_000;
/// 输出推送到画布的最小间隔
const EMIT_GAP_MS: u64 = 50;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Starting,
    Running,
    Exited(i32),
    Killed,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Starting => "starting",
            Status::Running => "running",
            Status::Exited(_) => "exited",
            Status::Killed => "killed",
        }
    }

    pub fn exit_code(&self) -> Option<i32> {
        match self {
            Status::Exited(c) => Some(*c),
            _ => None,
        }
    }
}

pub struct Session {
    pub id: String,
    /// 所属 Silo 任务会话
    pub silo: String,
    pub name: String,
    pub cwd: PathBuf,
    pub shell: String,
    pub status: Status,
    pub pid: Option<u32>,
    pub created_at: u64,
    pub last_active: u64,
    /// 已返回给模型的绝对字符游标
    pub cursor: u64,
    buf: Vec<char>,
    /// buf[0] 的绝对字符偏移
    base: u64,
    child: Option<Child>,
    stdin: Option<Arc<tokio::sync::Mutex<ChildStdin>>>,
    killed: bool,
    last_emit: u64,
    #[cfg(windows)]
    job: Option<job::Job>,
}

impl Session {
    fn end(&self) -> u64 {
        self.base + self.buf.len() as u64
    }

    fn push(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.buf.extend(text.chars());
        if self.buf.len() > CAP {
            let excess = self.buf.len() - CAP;
            self.buf.drain(0..excess);
            self.base += excess as u64;
            self.cursor = self.cursor.max(self.base);
        }
    }

    /// 从绝对字符位置取一段输出，返回 (文本, 下一个游标, 是否因缓冲淘汰丢字)
    fn slice_from(&self, from: u64, max_chars: usize, max_lines: usize) -> (String, u64, bool) {
        let dropped = from < self.base;
        let start = from.max(self.base);
        let idx = ((start - self.base) as usize).min(self.buf.len());
        let mut out = String::new();
        let mut lines = 0usize;
        let mut taken = 0usize;
        for ch in self.buf[idx..].iter() {
            if taken >= max_chars || lines >= max_lines {
                break;
            }
            out.push(*ch);
            taken += 1;
            if *ch == '\n' {
                lines += 1;
            }
        }
        (out, start + taken as u64, dropped)
    }

    fn tail(&self, max_chars: usize) -> String {
        let start = self.end().saturating_sub(max_chars as u64);
        self.slice_from(start, max_chars, usize::MAX).0
    }

    pub fn snapshot(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "cwd": self.cwd.to_string_lossy(),
            "shell": self.shell,
            "status": self.status.as_str(),
            "exitCode": self.status.exit_code(),
            "pid": self.pid,
            "cursor": self.end(),
            "createdAt": self.created_at,
            "lastActive": self.last_active,
            "tail": self.tail(6000),
        })
    }
}

pub struct TerminalManager {
    sessions: Mutex<HashMap<String, Arc<Mutex<Session>>>>,
}

impl Default for TerminalManager {
    fn default() -> Self {
        TerminalManager {
            sessions: Mutex::new(HashMap::new()),
        }
    }
}

impl TerminalManager {
    pub fn list_for(&self, silo: &str) -> Vec<Value> {
        let mut out: Vec<Value> = self
            .sessions
            .lock()
            .unwrap()
            .values()
            .filter_map(|arc| {
                let s = arc.lock().unwrap();
                if s.silo == silo {
                    Some(s.snapshot())
                } else {
                    None
                }
            })
            .collect();
        out.sort_by_key(|v| v.get("createdAt").and_then(|x| x.as_u64()).unwrap_or(0));
        out
    }

    pub fn get(&self, id: &str) -> Option<Arc<Mutex<Session>>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    /// 指定 Silo 任务的 main 会话；不存在则创建
    pub fn ensure_main(&self, silo: &str, cwd: &str) -> Arc<Mutex<Session>> {
        if let Some(arc) = self
            .sessions
            .lock()
            .unwrap()
            .values()
            .find(|a| {
                let s = a.lock().unwrap();
                s.silo == silo && s.name == "main"
            })
            .cloned()
        {
            return arc;
        }
        self.create(silo, "main", cwd, "cmd")
    }

    pub fn create(&self, silo: &str, name: &str, cwd: &str, shell: &str) -> Arc<Mutex<Session>> {
        let now = now_ms();
        // cwd 为空会让 CreateProcess 报「文件名、目录名或卷标语法不正确 (os error 123)」，
        // 未配置工作区时退回进程当前目录
        let cwd = if cwd.trim().is_empty() {
            std::env::current_dir().unwrap_or_default()
        } else {
            let p = PathBuf::from(cwd);
            if p.is_absolute() {
                p
            } else {
                std::env::current_dir().unwrap_or_default().join(p)
            }
        };
        let sess = Session {
            id: format!("t_{}", crate::util::hex_id(3)),
            silo: silo.to_string(),
            name: if name.trim().is_empty() { "session".to_string() } else { name.trim().to_string() },
            cwd,
            shell: if shell == "powershell" { "powershell".into() } else { "cmd".into() },
            status: Status::Starting,
            pid: None,
            created_at: now,
            last_active: now,
            cursor: 0,
            buf: Vec::new(),
            base: 0,
            child: None,
            stdin: None,
            killed: false,
            last_emit: 0,
            #[cfg(windows)]
            job: None,
        };
        let arc = Arc::new(Mutex::new(sess));
        self.sessions.lock().unwrap().insert(
            arc.lock().unwrap().id.clone(),
            arc.clone(),
        );
        crate::hub::emit(
            "canvas-event",
            json!({ "type": "terminal-status", "sessionId": arc.lock().unwrap().id, "status": "starting" }),
        );
        arc
    }
}

/* ---------------- Job Object（进程树收尾） ---------------- */

#[cfg(windows)]
mod job {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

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

/* ---------------- 进程启动 / 输出收尾 ---------------- */

fn spawn_process(sess: &mut Session, command: &str, envs: &[(String, String)]) -> Result<(), String> {
    if sess.child.is_some() {
        return Err("会话正忙：已有进程在运行，请先等待结束或 kill".into());
    }
    if sess.cwd.as_os_str().is_empty() {
        sess.cwd = std::env::current_dir().map_err(|e| format!("会话缺少工作目录：{}", e))?;
    }
    let mut cmd = if sess.shell == "powershell" {
        let mut c = Command::new("powershell.exe");
        c.arg("-NoLogo").arg("-NoProfile").arg("-NonInteractive").arg("-Command").arg(command);
        c
    } else {
        let mut c = Command::new("cmd.exe");
        c.arg("/d").arg("/s").arg("/c");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.as_std_mut().raw_arg(format!("\"{}\"", command));
            c.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(not(windows))]
        {
            c.arg(command);
        }
        c
    };
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.current_dir(&sess.cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    sess.stdin = child.stdin.take().map(|s| Arc::new(tokio::sync::Mutex::new(s)));
    sess.pid = pid;
    sess.status = Status::Running;
    sess.killed = false;
    sess.last_active = now_ms();
    sess.child = Some(child);

    #[cfg(windows)]
    {
        let j = job::create();
        if let (Some(j), Some(pid)) = (&j, pid) {
            job::assign(j, pid);
        }
        sess.job = j;
    }

    let id = sess.id.clone();
    if let Some(out) = stdout {
        read_into(id.clone(), out, false);
    }
    if let Some(err) = stderr {
        read_into(id, err, true);
    }
    watch(id_of(sess));
    Ok(())
}

fn id_of(sess: &Session) -> String {
    sess.id.clone()
}

fn read_into<R>(id: String, mut reader: R, stderr: bool)
where
    R: AsyncReadExt + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    let (cursor, emit) = {
                        let Some(arc) = crate::hub::terminals().get(&id) else { break };
                        let mut s = arc.lock().unwrap();
                        s.push(&text);
                        s.last_active = now_ms();
                        let end = s.end();
                        let now = now_ms();
                        let emit = now.saturating_sub(s.last_emit) >= EMIT_GAP_MS;
                        if emit {
                            s.last_emit = now;
                        }
                        (end, emit)
                    };
                    if emit {
                        crate::hub::emit(
                            "canvas-event",
                            json!({
                                "type": "terminal-output",
                                "sessionId": id,
                                "chunk": text,
                                "cursor": cursor,
                                "stderr": stderr,
                            }),
                        );
                    }
                }
            }
        }
    });
}

/// 轮询子进程退出，更新状态并通知画布
fn watch(id: String) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let Some(arc) = crate::hub::terminals().get(&id) else { break };
            let mut s = arc.lock().unwrap();
            let Some(child) = s.child.as_mut() else { break };
            match child.try_wait() {
                Ok(Some(status)) => {
                    let code = status.code().unwrap_or(-1);
                    s.status = if s.killed { Status::Killed } else { Status::Exited(code) };
                    s.child = None;
                    s.stdin = None;
                    s.last_active = now_ms();
                    #[cfg(windows)]
                    if let Some(j) = &s.job {
                        job::terminate(j);
                    }
                    let status_text = s.status.as_str();
                    let cursor = s.end();
                    drop(s);
                    crate::hub::emit(
                        "canvas-event",
                        json!({
                            "type": "terminal-status",
                            "sessionId": id,
                            "status": status_text,
                            "exitCode": code,
                            "cursor": cursor,
                        }),
                    );
                    break;
                }
                Ok(None) => {}
                Err(_) => {
                    s.child = None;
                    s.stdin = None;
                    s.status = Status::Exited(-1);
                    drop(s);
                    crate::hub::emit(
                        "canvas-event",
                        json!({ "type": "terminal-status", "sessionId": id, "status": "exited", "exitCode": -1 }),
                    );
                    break;
                }
            }
        }
    });
}

fn kill_session(sess: &mut Session) {
    sess.killed = true;
    sess.status = Status::Killed;
    if let Some(child) = sess.child.as_mut() {
        let _ = child.start_kill();
    }
    #[cfg(windows)]
    if let Some(j) = &sess.job {
        job::terminate(j);
    }
}

/* ---------------- 工具定义 ---------------- */

pub fn spec(default_timeout: u64) -> Value {
    crate::agent::tools::spec(
        "terminal",
        "终端会话管理器。open 建会话（命令在 exec/run 时启动）；exec 执行并等待；run 后台运行；read 拉取新输出；write 向正在运行的进程输入；status/list 查看状态；kill 结束。读写文件、跑脚本与测试都走这里。",
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["open", "exec", "run", "read", "write", "status", "list", "kill"] },
                "session": { "type": "string", "description": "会话 id；exec/run 省略时使用当前任务的 main 会话" },
                "command": { "type": "string", "description": "exec/run 必填；优先使用非交互参数（-y、--no-edit、CI=1）" },
                "cwd": { "type": "string", "description": "工作区内路径；open/exec 可用" },
                "name": { "type": "string", "description": "open 时的会话名" },
                "shell": { "type": "string", "enum": ["cmd", "powershell"], "description": "open 时的会话 shell；exec 传了会把该会话切到指定 shell 再执行" },
                "timeoutSec": { "type": "number", "description": format!("exec 超时秒数，默认 {}，上限 600", default_timeout) },
                "text": { "type": "string", "description": "write 发送的内容，支持 \\n 与 \\u0003" },
                "cursor": { "type": "number", "description": "read 起始游标；省略则从上次位置继续" },
                "limit": { "type": "number", "description": "read 最大行数，默认 200" },
                "maxChars": { "type": "number", "description": "read 最大字符数，默认 12000" }
            },
            "required": ["action"]
        }),
    )
}

/// 审批风险：open/exec/run/write 为写；read/status/list/kill 自动放行
/// （kill 只能结束本任务创建且仍存活的会话）
pub fn risk(args: &Value) -> &'static str {
    match args.get("action").and_then(|v| v.as_str()).unwrap_or("") {
        "open" | "exec" | "run" | "write" => crate::agent::policy::RISK_WRITE,
        "kill" => crate::agent::policy::RISK_READ,
        "read" | "status" | "list" => crate::agent::policy::RISK_READ,
        // 缺省 action 但有 command：按 exec 处理
        _ if args.get("command").is_some() => crate::agent::policy::RISK_WRITE,
        _ => crate::agent::policy::RISK_READ,
    }
}

fn text(args: &Value, key: &str) -> String {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

fn resolve_session(
    mgr: &TerminalManager,
    args: &Value,
    silo: &str,
    workspace: &str,
) -> Result<Arc<Mutex<Session>>, String> {
    if let Some(id) = args.get("session").and_then(|v| v.as_str()) {
        if !id.trim().is_empty() {
            return mgr.get(id).ok_or_else(|| format!("找不到会话 {}", id));
        }
    }
    Ok(mgr.ensure_main(silo, workspace))
}

/// 会话 cwd 必须落在工作区内
fn resolve_cwd(workspace: &str, raw: &str) -> Result<PathBuf, String> {
    let root = PathBuf::from(workspace);
    let root = root.canonicalize().unwrap_or(root);
    let target = if raw.trim().is_empty() {
        root.clone()
    } else {
        let p = PathBuf::from(raw.trim());
        if p.is_absolute() {
            p
        } else {
            root.join(p)
        }
    };
    let canonical = target
        .canonicalize()
        .map_err(|_| "工作目录不存在".to_string())?;
    if !canonical.starts_with(&root) {
        return Err("工作目录必须在工作区内".into());
    }
    Ok(canonical)
}

fn decode_input(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Ok(n) = u32::from_str_radix(&hex, 16) {
                    if let Some(ch) = char::from_u32(n) {
                        out.push(ch);
                    }
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/* ---------------- 工具执行 ---------------- */

pub async fn execute(
    args: &Value,
    workspace: &str,
    session_id: &str,
    default_timeout: u64,
    cancel: &Cancel,
    envs: &[(String, String)],
) -> Outcome {
    // 工作区为空（未配置）时退回进程当前目录；否则会话 cwd 为空会让 spawn 直接失败
    let workspace = if workspace.trim().is_empty() {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        workspace.to_string()
    };
    let workspace = workspace.as_str();
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let action = if action.is_empty() && args.get("command").is_some() {
        "exec".to_string()
    } else {
        action
    };
    let mgr = crate::hub::terminals();
    let silo = if session_id.is_empty() { "task" } else { session_id };

    match action.as_str() {
        "list" => {
            let list = mgr.list_for(silo);
            let summary = format!("{} 个会话", list.len());
            Outcome::new(true, summary, json!({ "sessions": list }).to_string())
        }
        "open" => {
            let cwd = match resolve_cwd(workspace, &text(args, "cwd")) {
                Ok(p) => p,
                Err(e) => return Outcome::err("工作目录无效", format!("错误：{}", e)),
            };
            let name = text(args, "name");
            let shell = text(args, "shell");
            let arc = mgr.create(silo, &name, &cwd.to_string_lossy(), &shell);
            let snap = arc.lock().unwrap().snapshot();
            let id = snap.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            Outcome::new(
                true,
                format!("已创建会话 {}", id),
                json!({ "session": snap }).to_string(),
            )
        }
        "status" => {
            let arc = match resolve_session(mgr, args, silo, workspace) {
                Ok(a) => a,
                Err(e) => return Outcome::err("会话不存在", format!("错误：{}", e)),
            };
            let snap = arc.lock().unwrap().snapshot();
            Outcome::new(true, "会话状态", json!({ "session": snap }).to_string())
        }
        "kill" => {
            let arc = match resolve_session(mgr, args, silo, workspace) {
                Ok(a) => a,
                Err(e) => return Outcome::err("会话不存在", format!("错误：{}", e)),
            };
            let mut s = arc.lock().unwrap();
            kill_session(&mut s);
            let snap = s.snapshot();
            drop(s);
            Outcome::new(true, "已终止", json!({ "session": snap }).to_string())
        }
        "write" => {
            let arc = match resolve_session(mgr, args, silo, workspace) {
                Ok(a) => a,
                Err(e) => return Outcome::err("会话不存在", format!("错误：{}", e)),
            };
            let payload = decode_input(&text(args, "text"));
            if payload.is_empty() {
                return Outcome::err("缺少内容", "错误：write 需要 text。");
            }
            let (sid, stdin) = {
                let s = arc.lock().unwrap();
                (s.id.clone(), s.stdin.clone())
            };
            let Some(stdin) = stdin else {
                return Outcome::err("进程未运行", "错误：会话里没有正在运行的进程，无法写入。");
            };
            let mut guard = stdin.lock().await;
            let result = match guard.write_all(payload.as_bytes()).await {
                Ok(_) => {
                    let _ = guard.flush().await;
                    Ok(())
                }
                Err(e) => Err(e.to_string()),
            };
            drop(guard);
            match result {
                Ok(_) => {
                    if let Ok(mut s) = arc.lock() {
                        s.last_active = now_ms();
                    }
                    Outcome::new(true, "已写入", format!("已向会话 {} 写入 {} 字符", sid, payload.chars().count()))
                }
                Err(e) => Outcome::err("写入失败", format!("错误：{}", e)),
            }
        }
        "read" => {
            let arc = match resolve_session(mgr, args, silo, workspace) {
                Ok(a) => a,
                Err(e) => return Outcome::err("会话不存在", format!("错误：{}", e)),
            };
            let from_arg = args.get("cursor").and_then(|v| v.as_u64());
            let max_chars = args
                .get("maxChars")
                .and_then(|v| v.as_f64())
                .map(|v| v as usize)
                .unwrap_or(MAX_OUTPUT)
                .clamp(200, 60_000);
            let max_lines = args
                .get("limit")
                .and_then(|v| v.as_f64())
                .map(|v| v as usize)
                .unwrap_or(200)
                .clamp(1, 2000);
            let mut s = arc.lock().unwrap();
            let from = from_arg.unwrap_or(s.cursor);
            let (text, next, dropped) = s.slice_from(from, max_chars, max_lines);
            s.cursor = next;
            let snap = s.snapshot();
            let body = json!({
                "session": snap["id"],
                "status": snap["status"],
                "cursor": from,
                "nextCursor": next,
                "droppedChars": if dropped { from.saturating_sub(s.base) } else { 0 },
                "text": text,
                "truncated": next < s.end(),
            });
            let summary = format!("{} 字符 · {}", body["text"].as_str().unwrap_or("").chars().count(), snap["status"].as_str().unwrap_or(""));
            Outcome::new(true, summary, body.to_string())
        }
        "exec" | "run" => {
            let command = text(args, "command");
            if command.trim().is_empty() {
                return Outcome::err("缺少命令", "错误：缺少 command 参数。");
            }
            let blocked = crate::agent::tools::blocked_command(&command);
            if !blocked.is_empty() {
                return Outcome::err(
                    format!("已拒绝：{}", blocked),
                    format!("错误：不支持{}。交互式场景请用 run + read + write，或改用非交互参数（-y、--no-edit、CI=1）。", blocked),
                );
            }
            let arc = match resolve_session(mgr, args, silo, workspace) {
                Ok(a) => a,
                Err(e) => return Outcome::err("会话不存在", format!("错误：{}", e)),
            };
            let cwd_arg = text(args, "cwd");
            let (start_cursor, sid) = {
                let mut s = arc.lock().unwrap();
                if !cwd_arg.trim().is_empty() {
                    match resolve_cwd(workspace, &cwd_arg) {
                        Ok(p) => s.cwd = p,
                        Err(e) => return Outcome::err("工作目录无效", format!("错误：{}", e)),
                    }
                } else if s.cwd.as_os_str().is_empty() {
                    if let Ok(p) = resolve_cwd(workspace, "") {
                        s.cwd = p;
                    }
                }
                // exec 也认 shell：模型常把 Get-ChildItem 之类丢进 cmd 会话，
                // 忽略该参数会让命令全变「不是内部或外部命令」，白烧步数
                if s.child.is_none() {
                    let want = text(args, "shell").to_ascii_lowercase();
                    if want == "cmd" || want == "powershell" {
                        s.shell = want;
                    }
                }
                let start = s.end();
                if let Err(e) = spawn_process(&mut s, &command, envs) {
                    return Outcome::err(
                        "启动失败",
                        format!(
                            "错误：{}（shell={}，工作目录={}）",
                            e,
                            s.shell,
                            s.cwd.to_string_lossy()
                        ),
                    );
                }
                let id = s.id.clone();
                let pid = s.pid.unwrap_or(0);
                drop(s);
                crate::hub::emit(
                    "canvas-event",
                    json!({ "type": "terminal-status", "sessionId": id, "status": "running", "pid": pid }),
                );
                (start, id)
            };
            if action == "run" {
                let pid = arc.lock().unwrap().pid.unwrap_or(0);
                return Outcome::new(
                    true,
                    format!("后台运行 {}", sid),
                    json!({ "session": sid, "pid": pid, "status": "running", "note": "用 terminal read 拉取输出" }).to_string(),
                );
            }

            let timeout = args
                .get("timeoutSec")
                .and_then(|v| v.as_f64())
                .map(|v| v as u64)
                .unwrap_or(default_timeout)
                .clamp(5, 600);
            let deadline = Instant::now() + Duration::from_secs(timeout);
            let mut killed_by = "";
            loop {
                if cancel.is_cancelled() {
                    killed_by = "aborted";
                } else if Instant::now() >= deadline {
                    killed_by = "timeout";
                }
                let done = {
                    let s = arc.lock().unwrap();
                    s.child.is_none()
                };
                if done {
                    break;
                }
                if !killed_by.is_empty() {
                    let mut s = arc.lock().unwrap();
                    kill_session(&mut s);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
            // 等读线程把最后一块输出放进缓冲
            tokio::time::sleep(Duration::from_millis(60)).await;

            let (code, status, text) = {
                let mut s = arc.lock().unwrap();
                let (text, next, _) = s.slice_from(start_cursor, MAX_OUTPUT, 4000);
                s.cursor = next;
                (s.status.exit_code(), s.status.as_str().to_string(), text)
            };
            let _ = status;
            let code_text = code.map(|c| c.to_string()).unwrap_or_else(|| "无（被终止）".into());
            let mut head = format!("$ {}\n会话：{}\n退出码：{}", command, sid, code_text);
            if !killed_by.is_empty() {
                head.push_str(&format!("\n已终止：{}", killed_by));
            }
            let content = if text.is_empty() {
                head
            } else {
                format!("{}\n\n--- 输出 ---\n{}", head, text)
            };
            let ok = killed_by.is_empty() && code == Some(0);
            Outcome {
                ok,
                summary: format!(
                    "退出码 {}{}",
                    code.map(|c| c.to_string()).unwrap_or_else(|| "—".into()),
                    if killed_by.is_empty() { String::new() } else { format!(" · {}", killed_by) }
                ),
                content,
                evidence: Some(format!("{} → 退出码 {}", command, code_text)),
                sources: None,
            }
        }
        other => Outcome::err("未知 action", format!("错误：未知 action {}", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_keeps_recent_output_and_reports_drop() {
        let mut s = Session {
            id: "t_test".into(),
            silo: "s".into(),
            name: "main".into(),
            cwd: PathBuf::from("."),
            shell: "cmd".into(),
            status: Status::Running,
            pid: None,
            created_at: 0,
            last_active: 0,
            cursor: 0,
            buf: Vec::new(),
            base: 0,
            child: None,
            stdin: None,
            killed: false,
            last_emit: 0,
            #[cfg(windows)]
            job: None,
        };
        s.push("hello\n");
        let (text, next, dropped) = s.slice_from(0, 100, 100);
        assert_eq!(text, "hello\n");
        assert_eq!(next, 6);
        assert!(!dropped);

        let big = "x".repeat(CAP + 10);
        s.push(&big);
        assert!(s.buf.len() <= CAP);
        let (_, _, dropped) = s.slice_from(0, 10, 10);
        assert!(dropped, "超限后旧数据应报告 dropped");
    }

    #[test]
    fn decodes_write_escapes() {
        assert_eq!(decode_input("y\\n"), "y\n");
        assert_eq!(decode_input("\\u0003"), "\u{3}");
    }

    #[tokio::test]
    async fn exec_run_read_kill_cycle() {
        let dir = std::env::temp_dir().join(format!("silo-term-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = dir.to_string_lossy().to_string();
        let cancel = Cancel::new();
        let silo = format!("sess-term-{}", crate::util::hex_id(3));
        let envs: Vec<(String, String)> = Vec::new();

        let out = execute(
            &json!({ "action": "exec", "command": "echo hello-term" }),
            &ws,
            &silo,
            10,
            &cancel,
            &envs,
        )
        .await;
        assert!(out.ok, "exec 应成功：{}", out.content);
        assert!(out.content.contains("hello-term"));

        let run = execute(
            &json!({ "action": "run", "command": "ping -n 6 127.0.0.1 >nul & echo done-bg" }),
            &ws,
            &silo,
            10,
            &cancel,
            &envs,
        )
        .await;
        assert!(run.ok, "run 应成功：{}", run.content);
        let sid = serde_json::from_str::<Value>(&run.content)
            .ok()
            .and_then(|v| v.get("session").and_then(|s| s.as_str()).map(|s| s.to_string()))
            .unwrap_or_default();
        assert!(!sid.is_empty());

        tokio::time::sleep(Duration::from_millis(300)).await;
        let st = execute(
            &json!({ "action": "status", "session": sid }),
            &ws,
            &silo,
            10,
            &cancel,
            &envs,
        )
        .await;
        assert!(st.content.contains("running"), "应仍在运行：{}", st.content);

        let killed = execute(
            &json!({ "action": "kill", "session": sid }),
            &ws,
            &silo,
            10,
            &cancel,
            &envs,
        )
        .await;
        assert!(killed.ok);
        assert!(killed.content.contains("killed"), "{}", killed.content);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn exec_honors_shell_argument() {
        let dir = std::env::temp_dir().join(format!("silo-term-sh-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = dir.to_string_lossy().to_string();
        let cancel = Cancel::new();
        let silo = format!("sess-sh-{}", crate::util::hex_id(3));
        let envs: Vec<(String, String)> = Vec::new();

        // 默认会话是 cmd，但 exec 传 shell=powershell 应切过去
        let out = execute(
            &json!({ "action": "exec", "command": "Write-Output ps-ok", "shell": "powershell" }),
            &ws,
            &silo,
            60,
            &cancel,
            &envs,
        )
        .await;
        assert!(out.ok, "powershell exec 应成功：{}", out.content);
        assert!(out.content.contains("ps-ok"), "{}", out.content);

        // 再显式切回 cmd
        let out = execute(
            &json!({ "action": "exec", "command": "echo cmd-ok", "shell": "cmd" }),
            &ws,
            &silo,
            10,
            &cancel,
            &envs,
        )
        .await;
        assert!(out.ok, "cmd exec 应成功：{}", out.content);
        assert!(out.content.contains("cmd-ok"), "{}", out.content);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn exec_works_without_workspace() {
        let cancel = Cancel::new();
        let silo = format!("sess-nws-{}", crate::util::hex_id(3));
        let envs: Vec<(String, String)> = Vec::new();
        let out = execute(
            &json!({ "action": "exec", "command": "echo ws-empty" }),
            "",
            &silo,
            10,
            &cancel,
            &envs,
        )
        .await;
        assert!(out.ok, "工作区为空时不应启动失败：{}", out.content);
        assert!(out.content.contains("ws-empty"), "{}", out.content);
    }
}
