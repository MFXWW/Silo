//! 终端会话管理器（进程级单例，入口 `hub::terminals()`）。
//!
//! 一个 `terminal` 工具覆盖完整生命周期：open / exec / run / read / write /
//! status / list / kill。
//!
//! 设计要点：
//! - 会话表：`id → Arc<Mutex<Session>>`，按 `silo`（任务会话 id）分组；同一任务用
//!   `ensure_main` 复用一个名为 "main" 的会话，避免每个命令都新开进程表项；
//! - 无 PTY：子进程 stdin/stdout/stderr 全走管道，因此 vim、ssh 密码提示这类
//!   真交互程序用不了；模型只能靠 run + read + write 做「准交互」；
//! - shell 二选一：cmd 拼 `cmd.exe /d /s /c "<命令>"`；powershell 拼
//!   `powershell.exe -NoLogo -NoProfile -NonInteractive -Command <命令>`。
//!   `open` 决定初始 shell；`exec` / `run` 传了 `shell` 且会话空闲时会临时切换；
//! - 环境变量：每次 spawn 用传入的 `envs` 逐条 `env()` 注入（如 SILO_LOG_DIR、
//!   SILO_SESSION_ID），只作用于该子进程，不污染全局环境；
//! - 输出：读线程按 UTF-8 边界切块 → 每会话 256 KB 字符环形缓冲（`CAP`）；
//!   模型侧按「绝对字符游标」增量读取，界面侧按 50 ms 节流 emit terminal-output；
//! - 结束：Windows 上额外放进 Job Object（KILL_ON_JOB_CLOSE），kill 或释放句柄时
//!   整棵进程树一起收掉，避免 `cmd /c npm run build` 留下孤儿 node 进程。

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

/// 每会话保留的输出上限（按字符计，不是字节）：超出后从头部淘汰。
/// 中文一律算 1 个字符，所以 256 K 字符最坏约占 768 KB 内存。
const CAP: usize = 256 * 1024;
/// 模型一次最多看到的输出字符数：缓冲更大，但单次回给模型的量要受限，
/// 否则一条 `npm install` 日志就能把上下文打爆。
const MAX_OUTPUT: usize = 12_000;
/// 输出推送到画布的最小间隔（毫秒）：高频小输出合并展示，避免前端被事件淹没。
/// 窗口内被节流的 chunk 会攒进 `pending_emit`，等窗口过去后合并补发，
/// 因此画布不会永久缺行；模型侧 read 直接读缓冲，不受节流影响。
const EMIT_GAP_MS: u64 = 50;
/// 会话回收阈值：进程已退出（Exited/Killed）且超过该时长未活动就会被清理。
/// 只在新会话创建时顺手回收，运行中的会话一律不动。
const IDLE_TTL_MS: u64 = 2 * 60 * 60 * 1000;

/// 会话进程状态：Starting → Running → Exited(code) / Killed。
///
/// 这是「会话里当前那个进程」的状态，不是会话本身的生命周期；进程退出后会话仍然
/// 保留（缓冲与 cwd 可复用），下一次 exec/run 再启动新进程并回到 Running。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    /// 会话已建但还没启动过进程（open 之后、exec/run 之前）
    Starting,
    /// 子进程正在运行（stdin 可写）
    Running,
    /// 进程自行退出。附带退出码；被信号杀死等原因拿不到退出码时为 -1
    Exited(i32),
    /// 被 kill 主动终止，或 exec 超时 / 用户取消导致终止
    Killed,
}

impl Status {
    /// 状态字符串（"starting" / "running" / "exited" / "killed"），
    /// 直接进 JSON 快照与 `terminal-status` 事件，前端按此渲染。
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Starting => "starting",
            Status::Running => "running",
            Status::Exited(_) => "exited",
            Status::Killed => "killed",
        }
    }

    /// 仅在 `Exited` 时返回退出码；Running / Killed 没有可信退出码，返回 None，
    /// 调用方（exec 结果、快照）用「无 / —」展示。
    pub fn exit_code(&self) -> Option<i32> {
        match self {
            Status::Exited(c) => Some(*c),
            _ => None,
        }
    }
}

/// 一个终端会话：一个工作目录 + 一种 shell + 一个环形输出缓冲 + （可选）一个正在运行的进程。
///
/// 注意会话本身不会自动消失（`list` 会一直看到），只有进程会启停；
/// 实例被 `Arc<Mutex<..>>` 包裹存放于 `TerminalManager::sessions`。
pub struct Session {
    /// 会话 id，形如 `t_` + 6 位十六进制；同时也是画布事件里的 sessionId
    pub id: String,
    /// 所属 Silo 任务会话（task session id），`list_for` 按此过滤
    pub silo: String,
    /// 会话名；`ensure_main` 靠 "main" 定位任务的主会话
    pub name: String,
    /// 当前工作目录（绝对路径）；误传空值会让 CreateProcess 报 os error 123，
    /// 因此 `create` / `spawn_process` / `execute` 都有退回 `current_dir()` 的兜底
    pub cwd: PathBuf,
    /// "cmd" 或 "powershell"，决定 `spawn_process` 拼哪种命令行
    pub shell: String,
    /// 当前进程状态；会话闲着时停留在上一次的 Exited/Killed/Starting
    pub status: Status,
    /// 子进程 pid；未启动或进程已退出（Exited/Killed）时为 None，快照不会残留旧 pid
    pub pid: Option<u32>,
    /// 会话创建时间（毫秒时间戳），`list_for` 按它升序
    pub created_at: u64,
    /// 最近一次输出/写入/启停时间（毫秒时间戳），供前端展示"活跃"
    pub last_active: u64,
    /// 已返回给模型的绝对字符游标
    pub cursor: u64,
    /// 环形缓冲本体。存 `char` 而非 `u8`：切分只会在字符边界上发生，
    /// 中文不会因为淘汰/截断变成半个码点
    buf: Vec<char>,
    /// buf[0] 的绝对字符偏移
    base: u64,
    /// 正在运行的子进程；None 表示当前空闲
    child: Option<Child>,
    /// 写管道。不能存 `std::sync::Mutex`：MutexGuard 跨 await 不满足 Send，
    /// 所以用 tokio 异步锁；外层再包 `Arc` 以便短暂持锁取出后再 await 写入
    stdin: Option<Arc<tokio::sync::Mutex<ChildStdin>>>,
    /// 是否被主动 kill（含 exec 超时/取消）；决定退出后记 Killed 还是 Exited(code)
    killed: bool,
    /// 上次推送 `terminal-output` 的时间，用于 EMIT_GAP_MS 节流
    last_emit: u64,
    /// 节流窗口内暂存的待发文本（stdout/stderr 合并），窗口结束后补发，避免画布缺行
    pending_emit: String,
    /// `pending_emit` 中是否含 stderr 内容（合并补发时整批按 stderr 标红）
    pending_stderr: bool,
    /// 是否已有补发任务在等窗口结束，避免每次 push 都重复 spawn
    flush_scheduled: bool,
    /// 头部淘汰的粘性计数：游标被顶到 base 后仍能在下一次读取报告丢字，读后清零
    dropped_pending: u64,
    /// Windows Job Object：持有即保活，关闭即杀整棵进程树
    #[cfg(windows)]
    job: Option<job::Job>,
}

impl Session {
    /// 当前输出的绝对字符末尾位置（下一个可读游标）。
    /// 等于 `base + buf.len()`，base 会随头部淘汰而增长。
    fn end(&self) -> u64 {
        self.base + self.buf.len() as u64
    }

    /// 追加一段已解码文本到环形缓冲，超出 `CAP` 时从头部淘汰。
    ///
    /// 淘汰后 `base` 前移；若模型游标落在被淘汰区域，`cursor` 会被顶到 `base`，
    /// 保证后续默认读取不会倒回不可能偏移。
    fn push(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.buf.extend(text.chars());
        if self.buf.len() > CAP {
            let excess = self.buf.len() - CAP;
            // drain 是 O(n) 但每次只挪剩余部分，且 CAP 固定，开销可控
            self.buf.drain(0..excess);
            self.base += excess as u64;
            self.cursor = self.cursor.max(self.base);
            // 游标被顶到 base 后 `from < base` 不再成立，用粘性计数保证下一次读取仍报 dropped
            self.dropped_pending = self.dropped_pending.saturating_add(excess as u64);
        }
    }

    /// 取走并清零「上次读取后被淘汰的字符数」，供 read 报告 dropped。
    /// 粘性标记的意义：cursor 被顶到 base 后，模型按新游标续读不会再触发 `from < base`。
    fn take_dropped_chars(&mut self) -> u64 {
        std::mem::take(&mut self.dropped_pending)
    }

    /// 从绝对字符位置 `from` 取一段输出，返回 `(文本, 下一个游标, 是否丢字)`。
    ///
    /// - `from < base` 说明这部分已被环形缓冲淘汰，置 dropped；实际从 `base` 开始取；
    /// - 同时受 `max_chars` 与 `max_lines` 限制，先到先停；
    /// - 返回的游标是「本次实际返回的最后一个字符之后」的绝对位置，
    ///   调用方把它存回 `cursor` 即可实现不重不漏的增量读取；
    /// - 只在字符边界切分（buf 存 char），不会把中文切成半个。
    fn slice_from(&self, from: u64, max_chars: usize, max_lines: usize) -> (String, u64, bool) {
        let dropped = from < self.base;
        let start = from.max(self.base);
        // start 一定 >= base，但 from 可能超出末尾（模型自己传了个未来游标），用 min 夹住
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

    /// 取缓冲末尾最多 `max_chars` 个字符，无视行数限制。
    /// 用于快照里的 tail（前端展示最近输出），不推进游标。
    fn tail(&self, max_chars: usize) -> String {
        let start = self.end().saturating_sub(max_chars as u64);
        self.slice_from(start, max_chars, usize::MAX).0
    }

    /// 生成会话快照（JSON），供 open/status/kill/read/list 返回给模型与前端。
    ///
    /// 不包含完整输出，只带最后 6000 字符 tail；游标字段是「当前末尾」，
    /// 模型拿到后可继续用 read 的 cursor 参数续读。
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

/// 全局终端会话表（进程级单例，见 `hub::terminals()`）。
///
/// 两层锁：外层 `Mutex` 只保护 HashMap 结构本身，内层每会话一把锁保护会话内容，
/// 这样读取某会话输出不会卡住其它会话。所有路径都是「先外后内」，不存在反向加锁。
pub struct TerminalManager {
    /// key = 会话 id（`t_xxx`）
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
    /// 列出某 Silo 任务下的所有会话快照，按创建时间升序（前端按序渲染 tab）。
    /// 持锁期间会把每个会话再锁一次生成快照，不会读到半截状态。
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

    /// 按 id 取会话句柄（Arc 克隆）。返回 None 表示会话不存在（或已被移除）。
    pub fn get(&self, id: &str) -> Option<Arc<Mutex<Session>>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    /// 取指定 Silo 任务的 main 会话；不存在则创建一个（shell 默认 cmd）。
    /// exec/run/read/write/status/kill 未指定 `session` 时都落到这里。
    ///
    /// 「查-建」必须在同一把 `sessions` 锁内完成：否则并发调用可能各自查到「没有」，
    /// 各自建一个 main，后续命令就会落到不同会话上。
    pub fn ensure_main(&self, silo: &str, cwd: &str) -> Arc<Mutex<Session>> {
        let arc = {
            let mut map = self.sessions.lock().unwrap();
            if let Some(a) = map
                .values()
                .find(|a| {
                    let s = a.lock().unwrap();
                    s.silo == silo && s.name == "main"
                })
                .cloned()
            {
                return a;
            }
            // 顺便回收陈旧会话（与插入同锁，不会误删别人刚建的）
            Self::reap_locked(&mut map);
            let arc = Self::make_session(silo, "main", cwd, "cmd");
            // entry 插入与上面的查找同处一把锁内，整体是原子的
            map.entry(arc.lock().unwrap().id.clone())
                .or_insert_with(|| arc.clone());
            arc
        };
        crate::hub::emit(
            "canvas-event",
            json!({ "type": "terminal-status", "sessionId": arc.lock().unwrap().id, "status": "starting" }),
        );
        arc
    }

    /// 回收「已退出（Exited/Killed）且超过 IDLE_TTL_MS 未活动」的会话，避免会话表无限增长。
    /// 调用方必须已持有 `sessions` 锁；运行中 / 从未启动的会话不会被动。
    fn reap_locked(map: &mut HashMap<String, Arc<Mutex<Session>>>) {
        let now = now_ms();
        map.retain(|_, a| {
            let s = a.lock().unwrap();
            let exited = matches!(s.status, Status::Exited(_) | Status::Killed);
            // 只有进程确实不在、且久未活动的会话才回收
            !(exited && s.child.is_none() && now.saturating_sub(s.last_active) > IDLE_TTL_MS)
        });
    }

    /// 构造会话对象（不登记、不发事件）。
    ///
    /// - `name` 空则回退为 "session"；
    /// - `shell` 只认 "powershell"，其余（含空串）一律按 cmd；
    /// - `cwd` 为空或相对路径都会归一成绝对路径。
    fn make_session(silo: &str, name: &str, cwd: &str, shell: &str) -> Arc<Mutex<Session>> {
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
            pending_emit: String::new(),
            pending_stderr: false,
            flush_scheduled: false,
            dropped_pending: 0,
            #[cfg(windows)]
            job: None,
        };
        Arc::new(Mutex::new(sess))
    }

    /// 新建会话并登记到会话表，返回共享句柄。
    ///
    /// - 登记前顺手回收陈旧会话（已退出且久未活动），避免会话表无限增长；
    /// - 副作用：向画布 emit 一条 status=starting 的 `terminal-status` 事件。
    ///
    /// 这里不启动任何进程，进程由后续 exec/run 的 `spawn_process` 创建。
    pub fn create(&self, silo: &str, name: &str, cwd: &str, shell: &str) -> Arc<Mutex<Session>> {
        let arc = {
            let mut map = self.sessions.lock().unwrap();
            Self::reap_locked(&mut map);
            let arc = Self::make_session(silo, name, cwd, shell);
            map.entry(arc.lock().unwrap().id.clone())
                .or_insert_with(|| arc.clone());
            arc
        };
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

    /// Windows Job Object 句柄包装。
    ///
    /// 创建时设了 KILL_ON_JOB_CLOSE：只要句柄被关闭（Drop）或调用 terminate，
    /// job 内所有进程（含 cmd 拉起的 node/python 等子孙）都会被强制结束。
    pub struct Job(pub HANDLE);

    // 句柄只是内核对象引用，跨 await 传递是安全的
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    /// 关闭句柄；因带 KILL_ON_JOB_CLOSE，会话对象被回收时会顺手收尾残留进程树。
    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// 创建 Job Object 并设置 KILL_ON_JOB_CLOSE 限制。
    /// 任一步失败返回 None（调用方退化为只 kill 顶层进程，子孙可能残留）。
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

    /// 把 pid 对应的进程加入 job。OpenProcess 失败（如进程已退出）时静默忽略，
    /// 此时该进程不受 job 管辖。
    pub fn assign(job: &Job, pid: u32) {
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) {
                let _ = AssignProcessToJobObject(job.0, process);
                let _ = CloseHandle(process);
            }
        }
    }

    /// 立即终止 job 内全部进程（退出码参数 1 无特殊含义）。
    /// 不等进程真正退出，后续由 `watch` 的 try_wait 观察到退出。
    pub fn terminate(job: &Job) {
        unsafe {
            let _ = TerminateJobObject(job.0, 1);
        }
    }
}

/* ---------------- 进程启动 / 输出收尾 ---------------- */

/// 在给定会话里启动一条命令（管道 stdin/stdout/stderr，无 PTY）。
///
/// 参数：
/// - `command`：已经拼好的命令原文（cmd 会把整串当成 `/c` 的载荷，powershell
///   会当成 `-Command` 的字符串），这里不再做转义/引号处理；
/// - `envs`：逐条 `env()` 注入的环境变量，只影响本子进程；
/// - 使用 `sess.cwd` 作为工作目录；为空时退回 `current_dir()`，否则 Windows 的
///   CreateProcess 会报「文件名、目录名或卷标语法不正确 (os error 123)」。
///
/// 返回：启动成功为 Ok，并已完成：状态置 Running、保存 pid/stdin、
/// 起 stdout/stderr 读取任务、起 `watch` 轮询任务；
/// 会话已有进程在跑时直接 Err（一个会话同时只能跑一个进程）；spawn 失败 Err(原因)。
///
/// 副作用：真起进程；置 `kill_on_drop(true)`，会话/Child 被丢弃时会被杀；
/// Windows 上额外创建 Job Object 并把子进程挂进去。
fn spawn_process(sess: &mut Session, command: &str, envs: &[(String, String)]) -> Result<(), String> {
    if sess.child.is_some() {
        return Err("会话正忙：已有进程在运行，请先等待结束或 kill".into());
    }
    if sess.cwd.as_os_str().is_empty() {
        sess.cwd = std::env::current_dir().map_err(|e| format!("会话缺少工作目录：{}", e))?;
    }
    let mut cmd = if sess.shell == "powershell" {
        // -NonInteractive：绝不等待用户输入（无 PTY，等了就是永久挂住）
        let mut c = Command::new("powershell.exe");
        c.arg("-NoLogo").arg("-NoProfile").arg("-NonInteractive").arg("-Command").arg(command);
        c
    } else {
        // /d 跳过 AutoRun 注册表脚本，/s 配合外层引号让 /c 原样收下整条命令
        let mut c = Command::new("cmd.exe");
        c.arg("/d").arg("/s").arg("/c");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            // 整串命令再用一对引号包住，防止含 & | 的命令被外层 shell 提前拆开
            c.as_std_mut().raw_arg(format!("\"{}\"", command));
            // 不弹控制台窗口
            c.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(not(windows))]
        {
            c.arg(command);
        }
        c
    };
    // 注入任务级环境变量（SILO_LOG_DIR / SILO_SESSION_ID 等），不影响全局环境
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.current_dir(&sess.cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        // 兜底：Child 被丢弃时杀进程，防止会话对象回收后留下孤儿
        .kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // stdin 包成异步锁：std::sync 的 guard 不能跨 await，而 write 必须 await
    sess.stdin = child.stdin.take().map(|s| Arc::new(tokio::sync::Mutex::new(s)));
    sess.pid = pid;
    sess.status = Status::Running;
    sess.killed = false;
    sess.last_active = now_ms();
    sess.child = Some(child);

    // Windows：建 Job Object 并挂上子进程，kill 时能连同子孙一起收掉
    #[cfg(windows)]
    {
        let j = job::create();
        if let (Some(j), Some(pid)) = (&j, pid) {
            job::assign(j, pid);
        }
        sess.job = j;
    }

    // 两个读线程分别抽 stdout/stderr；watch 轮询退出并更新状态
    let id = sess.id.clone();
    if let Some(out) = stdout {
        read_into(id.clone(), out, false);
    }
    if let Some(err) = stderr {
        read_into(id.clone(), err, true);
    }
    watch(id);
    Ok(())
}

/// 把一批文本作为 `terminal-output` 事件推到画布（`cursor` 为当前缓冲末尾）。
fn emit_output(id: &str, chunk: String, cursor: u64, stderr: bool) {
    crate::hub::emit(
        "canvas-event",
        json!({
            "type": "terminal-output",
            "sessionId": id,
            "chunk": chunk,
            "cursor": cursor,
            "stderr": stderr,
        }),
    );
}

/// 节流窗口结束后合并补发 `pending_emit`（由 `push_chunk` 或补发任务调用）。
fn flush_pending(id: &str) {
    let Some(arc) = crate::hub::terminals().get(id) else { return };
    let payload = {
        let mut s = arc.lock().unwrap();
        // 先解除「已有补发任务」标记，再取内容，避免后续 push 误以为还有人在等
        s.flush_scheduled = false;
        if s.pending_emit.is_empty() {
            None
        } else {
            s.last_emit = now_ms();
            let chunk = std::mem::take(&mut s.pending_emit);
            let stderr = std::mem::take(&mut s.pending_stderr);
            Some((chunk, s.end(), stderr))
        }
    };
    if let Some((chunk, cursor, stderr)) = payload {
        emit_output(id, chunk, cursor, stderr);
    }
}

/// 让补发任务在 `EMIT_GAP_MS` 之后统一冲一次 pending，保证输出停止时画布也不缺行。
fn schedule_flush(id: &str) {
    let id = id.to_string();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(EMIT_GAP_MS)).await;
        flush_pending(&id);
    });
}

/// 把一段已解码输出追加到会话缓冲，并按 EMIT_GAP_MS 节流 emit `terminal-output`。
///
/// - stdout 与 stderr 共用同一个缓冲（不区分先后顺序），`stderr` 仅透传给前端标红；
/// - 会话已不存在时静默返回；
/// - 内部会短暂持会话锁，调用方不得已持锁再调用（会死锁）；
/// - 窗口内的 chunk 攒进 `pending_emit`，窗口过去后合并补发（画布不会永久缺行）；
///   模型靠 read 读缓冲，本来就不受节流影响。
fn push_chunk(id: &str, text: &str, stderr: bool) {
    if text.is_empty() {
        return;
    }
    let Some(arc) = crate::hub::terminals().get(id) else { return };
    let (payload, need_flush) = {
        let mut s = arc.lock().unwrap();
        s.push(text);
        s.last_active = now_ms();
        // 本块先入待发缓冲；窗口已过就立即整批发出，否则交给补发任务
        s.pending_emit.push_str(text);
        s.pending_stderr |= stderr;
        let now = now_ms();
        if now.saturating_sub(s.last_emit) >= EMIT_GAP_MS {
            s.last_emit = now;
            let chunk = std::mem::take(&mut s.pending_emit);
            let err = std::mem::take(&mut s.pending_stderr);
            (Some((chunk, s.end(), err)), false)
        } else if s.flush_scheduled {
            // 已有补发任务在等窗口结束，届时会一并带走
            (None, false)
        } else {
            s.flush_scheduled = true;
            (None, true)
        }
    };
    if let Some((chunk, cursor, err)) = payload {
        emit_output(id, chunk, cursor, err);
    }
    if need_flush {
        schedule_flush(id);
    }
}

/// 启动一个后台任务持续读取 stdout / stderr，按 UTF-8 边界切块后交给 `push_chunk`。
///
/// 为什么要 `pending`：一次 `read` 可能把一个 3 字节汉字劈成两半，直接 lossy 解码
/// 就会在屏幕上出现「�」。因此只切到 `valid_up_to()`，把尾部不完整字节攒到下次；
/// 只有真遇到非法字节（`error_len` 非 None）才整体 lossy 输出，避免永远卡在 pending。
///
/// EOF 时把残留 pending 冲出去；会话从全局表消失时提前退出。
/// `reader` 由调用方从 Child 上 take 出来，函数内接管所有权并 `tokio::spawn`。
fn read_into<R>(id: String, mut reader: R, stderr: bool)
where
    R: AsyncReadExt + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut buf = [0u8; 8192];
        // 中文字符可能跨块：保留不完整尾巴，下次拼接后再解码
        let mut pending: Vec<u8> = Vec::new();
        loop {
            match reader.read(&mut buf).await {
                // EOF 或读错误：把可能残留的不完整尾巴也交出去，然后结束
                Ok(0) | Err(_) => {
                    if !pending.is_empty() {
                        push_chunk(&id, &String::from_utf8_lossy(&pending), stderr);
                    }
                    break;
                }
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    let cut = match std::str::from_utf8(&pending) {
                        Ok(_) => pending.len(),
                        // 只有“尾部不完整”才保留；真遇到非法字节则整体 lossy 输出
                        Err(e) if e.error_len().is_none() => e.valid_up_to(),
                        Err(_) => pending.len(),
                    };
                    // 整块都只是半个字符：等下一块，不输出空串
                    if cut == 0 {
                        continue;
                    }
                    let text = String::from_utf8_lossy(&pending[..cut]).to_string();
                    pending.drain(..cut);
                    // 会话已被移除就没必要再写缓冲
                    if crate::hub::terminals().get(&id).is_none() {
                        break;
                    }
                    push_chunk(&id, &text, stderr);
                }
            }
        }
    });
}

/// 轮询子进程是否退出（每 80 ms 一次），退出后更新状态并 emit `terminal-status`。
///
/// 退出时：写入 Exited(code) 或 Killed（看 `killed` 标记），清空 child/stdin/pid
/// （快照不应继续报旧 pid），Windows 上再 terminate 一次 job 确保子孙进程也被收掉，
/// 然后结束轮询。`try_wait` 出错时按 Exited(-1) 处理。
/// 依赖的隐含前提：会话里只有一个进程，否则无法区分是哪次 exec 的退出。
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
                    // 进程已不在，pid 必须清掉，否则快照会继续报一个无效 pid
                    s.pid = None;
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
                    // try_wait 出错等同于进程已不可控，同样没 pid 可报
                    s.pid = None;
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

/// 标记 `killed` 并立即发起终止；会话里无进程时只改状态。
///
/// 不等进程真正退出（那是 `watch` 的活），也不清 `child`；
/// 但状态已是 Killed，pid 随即清空，避免快照继续报旧 pid。
fn kill_session(sess: &mut Session) {
    sess.killed = true;
    sess.status = Status::Killed;
    sess.pid = None;
    if let Some(child) = sess.child.as_mut() {
        let _ = child.start_kill();
    }
    #[cfg(windows)]
    if let Some(j) = &sess.job {
        job::terminate(j);
    }
}

/* ---------------- 工具定义 ---------------- */

/// 生成发给模型的 `terminal` 工具 JSON Schema。
///
/// `default_timeout` 只用于拼描述文案（提示默认超时秒数），不影响实际执行；
/// 实际默认值在 `execute` 里由调用方传入。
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

/// 审批风险分级：open/exec/run/write 为写；read/status/list/kill 自动放行
/// （kill 只能结束本任务创建且仍存活的会话）。
/// 缺省 action 但带了 command 时按 exec 处理（同样算写）。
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

/// 从参数里取字符串字段，缺失 / 类型不对一律当空串（后续统一用 trim 判断是否有值）。
fn text(args: &Value, key: &str) -> String {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

/// 解析目标会话：`session` 参数非空则按 id 查找（找不到直接 Err），
/// 否则返回（必要时新建）当前任务的 main 会话。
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

/// 把用户/模型给的工作目录解析成绝对路径，并强制限制在工作区内。
///
/// - `raw` 为空 → 工作区根目录；相对路径 → 相对工作区根；
/// - 必须能 canonicalize（否则报「工作目录不存在」）——同时消除了 `..` 穿越；
/// - 最终路径必须以工作区根开头，否则 Err（防止越界读写）；
/// - 返回的是 canonical 路径，后续 spawn 直接用它做 cwd。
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

/// 解码 `write` 文本里的转义序列：`\n` `\r` `\t` `\\` 与 `\uXXXX`。
///
/// 必需这一层是因为 JSON 参数里模型常写 `"y\n"` 想让程序回车确认，
/// 不转义就会被原样当两个字符 `\` 和 `n` 写进 stdin。
/// 未识别的转义保持原样（`\x` → `\x`），不报错。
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
                // 只有恰好 4 位十六进制才算合法转义；`\u12` / `\uZZZZ` 这类
                // 一律原样保留 `\u` 及后续字符，不能吞掉后面的正文
                let probe: String = chars.clone().take(4).collect();
                if probe.len() == 4 && probe.chars().all(|c| c.is_ascii_hexdigit()) {
                    // 预览确认合法后再真正消费这 4 个字符
                    chars.by_ref().take(4).for_each(drop);
                    match u32::from_str_radix(&probe, 16).ok().and_then(char::from_u32) {
                        Some(ch) => out.push(ch),
                        // 4 位合法十六进制但超出 Unicode 标量范围（如代理项）：原样保留
                        None => {
                            out.push('\\');
                            out.push('u');
                            out.push_str(&probe);
                        }
                    }
                } else {
                    out.push('\\');
                    out.push('u');
                }
            }
            // 未知转义原样保留，不报错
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

/// `terminal` 工具的总入口，按 `action` 分发到各分支。
///
/// 参数：
/// - `args`：模型给的参数（action/command/cwd/shell/session/text/cursor/limit…）；
/// - `workspace`：当前工作区根，空串时退回进程当前目录；
/// - `session_id`：Silo 任务会话 id（用作会话表的 silo 分组 key）；
/// - `default_timeout`：exec 未传 timeoutSec 时的默认超时秒数；
/// - `cancel`：本轮运行的取消令牌，exec 轮询它会提前终止进程；
/// - `envs`：每次 spawn 注入的环境变量（如日志目录）。
///
/// 返回 `Outcome`：`ok` 只对 success 语义为真（exec 要求未被终止且退出码 0）；
/// `content` 是给模型看的文本，大多数分支里也内含 JSON。
///
/// 副作用：建会话 / 起进程 / 写 stdin / emit `terminal-status`；
/// `exec` 会最长阻塞 `timeout` 秒（不超过 600）。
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
    // 兼容只传 command 不传 action 的调用：默认按 exec 处理
    let action = if action.is_empty() && args.get("command").is_some() {
        "exec".to_string()
    } else {
        action
    };
    let mgr = crate::hub::terminals();
    // 会话表的隔离维度：同一个任务的会话互不干扰，空 id 归到公共 "task" 组
    let silo = if session_id.is_empty() { "task" } else { session_id };

    match action.as_str() {
        // list：只列当前任务名下的会话快照，按创建时间排序
        "list" => {
            let list = mgr.list_for(silo);
            let summary = format!("{} 个会话", list.len());
            Outcome::new(true, summary, json!({ "sessions": list }).to_string())
        }
        // open：只建会话不启动进程；cwd 先校验必须落在工作区内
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
            // 快照里的 tail 只有末尾 6000 字符，要看完整输出得用 read
            let snap = arc.lock().unwrap().snapshot();
            Outcome::new(true, "会话状态", json!({ "session": snap }).to_string())
        }
        // kill：立即置 killed 并发起终止；真正退出由 watch 轮询确认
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
        // write：只对 run 启动且仍在运行的进程有效；写入不推进读游标
        "write" => {
            let arc = match resolve_session(mgr, args, silo, workspace) {
                Ok(a) => a,
                Err(e) => return Outcome::err("会话不存在", format!("错误：{}", e)),
            };
            // 解码 \n / \u0003 等转义，模型才能真正「敲回车 / 发 Ctrl-C」
            let payload = decode_input(&text(args, "text"));
            if payload.is_empty() {
                return Outcome::err("缺少内容", "错误：write 需要 text。");
            }
            // 先持同步锁取出 stdin 句柄就释放，否则锁 guard 跨不了 await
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
                    // flush 失败不单独报：多数管道的 write_all 已经落到内核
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
        // read：从绝对字符游标处增量读取；不传 cursor 则接着上次位置
        "read" => {
            let arc = match resolve_session(mgr, args, silo, workspace) {
                Ok(a) => a,
                Err(e) => return Outcome::err("会话不存在", format!("错误：{}", e)),
            };
            let from_arg = args.get("cursor").and_then(|v| v.as_u64());
            // 字符数下限 200（否则模型自己传个 0 就永远读不到东西）、上限 6 万
            let max_chars = args
                .get("maxChars")
                .and_then(|v| v.as_f64())
                .map(|v| v as usize)
                .unwrap_or(MAX_OUTPUT)
                .clamp(200, 60_000);
            // 行数默认 200，防止一条超长单行输出把上下文塞满
            let max_lines = args
                .get("limit")
                .and_then(|v| v.as_f64())
                .map(|v| v as usize)
                .unwrap_or(200)
                .clamp(1, 2000);
            let mut s = arc.lock().unwrap();
            // 游标会持久化在会话上：模型漏传 cursor 也能不重不漏地继续读
            let from = from_arg.unwrap_or(s.cursor);
            let (text, next, cursor_dropped) = s.slice_from(from, max_chars, max_lines);
            // 推进持久游标，并告知本次是否因环形缓冲淘汰而丢字
            s.cursor = next;
            // 淘汰记录是粘性的：cursor 被顶到 base 后也算丢字，读过一次即清零
            let evicted = s.take_dropped_chars();
            let dropped = cursor_dropped || evicted > 0;
            let dropped_chars = if !dropped {
                0
            } else if cursor_dropped {
                from.saturating_sub(s.base)
            } else {
                evicted
            };
            let snap = s.snapshot();
            let body = json!({
                "session": snap["id"],
                "status": snap["status"],
                "cursor": from,
                "nextCursor": next,
                "droppedChars": dropped_chars,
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
            // 拦交互式 / 危险形态命令（vim、ssh、npm init 等）：无 PTY，跑了只会挂死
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
                // cwd：显式传了先校验并切换；没传但会话 cwd 为空则补个工作区根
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
                // 记住启动前的输出末尾：exec 只回「本次新增」的输出，不重发历史日志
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
            // run：起完进程立即返回，后续用 read 拉输出（适合 dev server / watch）
            if action == "run" {
                let pid = arc.lock().unwrap().pid.unwrap_or(0);
                return Outcome::new(
                    true,
                    format!("后台运行 {}", sid),
                    json!({ "session": sid, "pid": pid, "status": "running", "note": "用 terminal read 拉取输出" }).to_string(),
                );
            }

            // 超时秒数夹在 5..=600：太小会误杀构建，太大可能把一轮运行拖死
            let timeout = args
                .get("timeoutSec")
                .and_then(|v| v.as_f64())
                .map(|v| v as u64)
                .unwrap_or(default_timeout)
                .clamp(5, 600);
            let deadline = Instant::now() + Duration::from_secs(timeout);
            let mut killed_by = "";
            // 轮询等待：先确认进程是否已自然退出，再决定要不要因取消/超时掐掉。
            // 顺序很关键：进程恰在 deadline 那一轮正常退出时，不应被误判成 timeout。
            loop {
                let done = {
                    let s = arc.lock().unwrap();
                    s.child.is_none()
                };
                if done {
                    break;
                }
                if cancel.is_cancelled() {
                    killed_by = "aborted";
                } else if Instant::now() >= deadline {
                    killed_by = "timeout";
                }
                if !killed_by.is_empty() {
                    let mut s = arc.lock().unwrap();
                    // 锁内再确认一次：若进程恰在这一瞬间已经退出，就不再掐它，
                    // 状态保留真实的 Exited(code)，避免把正常退出改写成 Killed
                    if s.child.is_some() {
                        kill_session(&mut s);
                    } else {
                        killed_by = "";
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
            // 等读线程把最后一块输出放进缓冲（进程已退，管道里可能还有余量）
            tokio::time::sleep(Duration::from_millis(60)).await;

            let (code, text) = {
                let mut s = arc.lock().unwrap();
                // 只取本次窗口的输出；行数上限 4000，字符上限 MAX_OUTPUT
                let (text, next, _) = s.slice_from(start_cursor, MAX_OUTPUT, 4000);
                s.cursor = next;
                (s.status.exit_code(), text)
            };
            let code_text = code.map(|c| c.to_string()).unwrap_or_else(|| "无（被终止）".into());
            // 只有确实被掐掉（拿不到退出码）才算终止；若进程在轮询间隙自然退出（如 0），
            // 按真实退出码判 ok，文案也不再声称「已终止」
            let terminated = !killed_by.is_empty() && code.is_none();
            let mut head = format!("$ {}\n会话：{}\n退出码：{}", command, sid, code_text);
            if terminated {
                head.push_str(&format!("\n已终止：{}", killed_by));
            }
            let content = if text.is_empty() {
                head
            } else {
                format!("{}\n\n--- 输出 ---\n{}", head, text)
            };
            let ok = !terminated && code == Some(0);
            Outcome {
                ok,
                summary: format!(
                    "退出码 {}{}",
                    code.map(|c| c.to_string()).unwrap_or_else(|| "—".into()),
                    if terminated { format!(" · {}", killed_by) } else { String::new() }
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

    /// 验证环形缓冲：正常区间读取不丢字；超过 CAP 后旧内容被淘汰且报告 dropped。
    /// 防的回归：base/cursor 游标算错导致重复读或永远读不到。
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
            pending_emit: String::new(),
            pending_stderr: false,
            flush_scheduled: false,
            dropped_pending: 0,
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

        // 游标被顶到 base 后 `from < base` 不再成立，但粘性计数仍要报一次丢字
        let (_, _, dropped_again) = s.slice_from(s.cursor, 10, 10);
        assert!(!dropped_again, "游标已推进到 base，不应再靠 from<base 报丢字");
        assert!(s.take_dropped_chars() > 0, "淘汰后应留下粘性丢字计数");
        assert_eq!(s.take_dropped_chars(), 0, "粘性计数读过一次即清零");
    }

    /// 验证 write 文本的转义解码：`\n` 变真换行，`\u0003` 变 Ctrl-C。
    /// 防的回归：模型用 write 确认提示符时实际写进了字面 `\n`。
    #[test]
    fn decodes_write_escapes() {
        assert_eq!(decode_input("y\\n"), "y\n");
        assert_eq!(decode_input("\\u0003"), "\u{3}");
        // 不足 4 位 / 非十六进制：原样保留，不能吞掉后面的正文
        assert_eq!(decode_input("\\u12"), "\\u12");
        assert_eq!(decode_input("\\uZZZZx"), "\\uZZZZx");
        assert_eq!(decode_input("\\u0041B"), "AB");
    }

    /// 端到端链路：exec 拿到输出与退出码 → run 后台启动 → status 仍 running → kill。
    /// 要真启动 cmd / ping，仅适合在 Windows 上跑；防的回归：会话复用/游标推进/状态机接错。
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

    /// 验证 exec 的 `shell` 参数：main 会话默认 cmd，传 powershell 能切过去，再切回也生效。
    /// 防的回归：忽略 shell 导致 Get-ChildItem 等命令报「不是内部或外部命令」。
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

    /// 验证工作区为空时不报「启动失败」：cwd 应退回进程当前目录。
    /// 防的回归：cwd 为空导致 CreateProcess 报 os error 123。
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
