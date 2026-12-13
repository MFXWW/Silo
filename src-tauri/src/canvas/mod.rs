//! Canvas：可见工作区页面 + agent 可调用句柄。
//!
//! [`CanvasManager`] 是进程级单例（由 `hub::canvases()` 持有），职责有三块：
//! - 维护每个会话的画布集合：布局 [`Layout`] + 实例列表 [`CanvasInstance`]；
//! - 维护类型注册表：内置类型见 `preset_types()`，自定义类型从
//!   `<data>/canvas-types/<typeId>/manifest.json` 扫描；
//! - 把实例状态持久化到 `<data>/canvases/<session>.json`，内存里另有缓存。
//!
//! 一次句柄调用按 [`Executor`] 分流：后端直接执行（文件/网页/终端等数据类操作），
//! 或经前端 RPC 执行（滚动、聚焦、选中以及自定义画布的沙箱 iframe）。
//! 前端通道是 `canvas-op` 事件 → 前端执行 → `canvas_op_result` 命令回到
//! [`CanvasManager::settle`]，Rust 侧用 oneshot 挂起等待，并带超时。
//!
//! 与外部的关系：
//! - `hub::emit("canvas-event", ...)`：把 `canvas-open` / `canvas-update` /
//!   `canvas-close` / `canvas-layout` / `canvas-types` / `canvas-op` 推给渲染层；
//! - `commands.rs`：`canvas_list/open/close/layout/set_state/...` 都是对本模块方法的薄包装；
//! - agent 工具面：本模块导出 [`tool_spec`] / [`risk`] / [`execute`] 供 `agent::tools` 调用。
//!
//! 约定：数据类句柄在 Rust 直接执行并把摘要返回给模型；前端只负责展示。

pub mod ops;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cancel::Cancel;
use crate::util::now_ms;

use crate::agent::tools::Outcome;

/// 单会话最多同时打开的实例数；防止 agent 无限开画布把界面挤爆。
const MAX_INSTANCES: usize = 6;
/// 单个实例状态序列化后的字节上限（64KB）；超出时 [`CanvasManager::set_state`] 拒绝。
const STATE_LIMIT: usize = 64 * 1024;
/// 自定义类型全部文件的总字节上限（512KB）。
const MAX_TYPE_FILES: usize = 512 * 1024;
/// 自定义类型单个文件的字节上限（128KB）。
const MAX_TYPE_FILE: usize = 128 * 1024;
/// 内置视图句柄等待前端回结果的超时（5s）。
const FRONTEND_TIMEOUT: Duration = Duration::from_secs(5);
/// 自定义画布句柄的超时（10s）：iframe 里可能要做较重的渲染。
const CUSTOM_TIMEOUT: Duration = Duration::from_secs(10);

/* ---------------- 数据模型 ---------------- */

/// 工作区布局模式，序列化为 kebab-case。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutMode {
    /// 只显示聊天区，画布坞隐藏（实例仍保留在磁盘上）。
    Single,
    /// 画布右侧分栏，聊天区在左（默认）。
    SplitRight,
    /// 画布下方分栏，聊天区在上。
    SplitBottom,
    /// 画布最大化覆盖聊天区。
    Max,
    /// 浮动画布窗口。
    Float,
}

/// 实例所在的槽位，持久化时序列化为小写。
/// 新实例只产生 `Right` / `Bottom` 两个真实槽位；`Float` / `Max` 仅为兼容旧数据保留，
/// 读取到它们时 id 仍记在 `Layout.right` 里，区别只体现在布局模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Slot {
    Right,
    Bottom,
    Float,
    Max,
}

/// 一个会话的布局状态：模式、分栏比例、聊天区可见性，以及两个槽位的实例 id 顺序。
/// `active` 是当前聚焦的实例 id。序列化为 camelCase，缺字段时用 `Default` 补。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Layout {
    pub mode: LayoutMode,
    /// 画布占比，正常范围 `[0.2, 0.8]`，由 `normalize()` 夹取。
    pub ratio: f32,
    pub chat_visible: bool,
    pub active: Option<String>,
    pub right: Vec<String>,
    pub bottom: Vec<String>,
}

impl Default for Layout {
    fn default() -> Self {
        Layout {
            mode: LayoutMode::SplitRight,
            ratio: 0.42,
            chat_visible: true,
            active: None,
            right: Vec::new(),
            bottom: Vec::new(),
        }
    }
}

impl Layout {
    /// 修正布局不变量，在读盘、写盘和每次修改后都会调用：
    /// - `ratio` 非有限值回落到 0.42，否则夹到 `[0.2, 0.8]`；
    /// - 丢掉空 id；
    /// - `active` 不在任一槽位时清空，再回落到第一个可用实例。
    fn normalize(&mut self) {
        self.ratio = if self.ratio.is_finite() { self.ratio.clamp(0.2, 0.8) } else { 0.42 };
        self.right.retain(|id| !id.is_empty());
        self.bottom.retain(|id| !id.is_empty());
        if let Some(a) = &self.active {
            if !self.right.contains(a) && !self.bottom.contains(a) {
                self.active = None;
            }
        }
        if self.active.is_none() {
            // 按布局模式挑一个可见槽位：split-bottom 下底栏可见，优先 bottom；其余情况优先 right。
            let preferred = match self.mode {
                LayoutMode::SplitBottom => self.bottom.first().or_else(|| self.right.first()),
                _ => self.right.first().or_else(|| self.bottom.first()),
            };
            self.active = preferred.cloned();
        }
    }
}

/// 一个画布实例：类型、标题、槽位、顺序、视图状态与版本号。
/// `state` 是任意 JSON 对象（由类型定义决定结构），上限 64KB；
/// `rev` 从 1 起，每次 `state` 真正变化时 +1，前端据此判断有无新状态。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasInstance {
    pub id: String,
    pub type_id: String,
    pub title: String,
    pub slot: Slot,
    /// 同一槽位内的排列序号，由 `open` 时「当前最大 order + 1」决定，关闭后再开不会撞号。
    pub order: u32,
    pub state: Value,
    pub rev: u64,
    pub created_at: u64,
}

impl CanvasInstance {
    /// 前端可见的实例字段：只暴露 id/type/title/slot/order/rev/state，
    /// 隐藏 `created_at` 等内部字段，避免前端依赖不稳定的细节。
    fn public(&self) -> Value {
        json!({
            "id": self.id,
            "type": self.type_id,
            "title": self.title,
            "slot": self.slot,
            "order": self.order,
            "rev": self.rev,
            "state": self.state,
        })
    }
}

/// 单个会话的完整画布数据，也就是 `<data>/canvases/<session>.json` 的结构。
/// 反序列化带 `default`：缺字段或旧文件都能读成合理默认值，而不是报错。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionCanvases {
    pub layout: Layout,
    pub instances: Vec<CanvasInstance>,
}

impl SessionCanvases {
    /// 按 id 查实例（只读），线性扫描；实例数上限只有 6，不需要索引。
    fn find(&self, id: &str) -> Option<&CanvasInstance> {
        self.instances.iter().find(|c| c.id == id)
    }

    /// 按 id 查实例（可变），供 `set_state` 原地修改 state/rev。
    fn find_mut(&mut self, id: &str) -> Option<&mut CanvasInstance> {
        self.instances.iter_mut().find(|c| c.id == id)
    }

    /// 转成前端快照：布局 + 每个实例裁剪后的字段。
    fn public(&self) -> Value {
        json!({
            "layout": self.layout,
            "instances": self.instances.iter().map(|c| c.public()).collect::<Vec<_>>(),
        })
    }
}

/// 句柄执行位置。`Frontend` 与 `Custom` 都走同一条 `canvas-op` → `canvas-op-result`
/// 通道，只是 `Custom` 由前端再转发进沙箱 iframe，因此超时更长。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Executor {
    Backend,
    Frontend,
    Custom,
}

/// 一个句柄的元数据：名字、给模型看的描述、风险等级、执行器。
/// `risk` 是 `policy` 里的静态字符串（`read` / `write` / `control`）。
#[derive(Clone, Debug)]
pub struct OpDef {
    pub name: String,
    pub description: String,
    pub risk: &'static str,
    pub executor: Executor,
}

/// 画布类型定义；内置与自定义类型统一成这一结构。
/// `preset` 区分内置（不可覆盖/删除）与磁盘上的自定义类型；
/// `initial_state` 在 `open` 时深拷贝给新实例；自定义类型的 `ops` 执行器恒为 `Custom`。
#[derive(Clone, Debug)]
pub struct CanvasType {
    pub id: String,
    pub title: String,
    pub description: String,
    pub preset: bool,
    pub ops: Vec<OpDef>,
    pub permissions: Vec<String>,
    pub initial_state: Value,
}

/// 构造 [`OpDef`] 的简写，减少内置类型表里的重复样板。
fn op(name: &'static str, description: &'static str, risk: &'static str, executor: Executor) -> OpDef {
    OpDef { name: name.into(), description: description.into(), risk, executor }
}

/// 内置画布类型表（files / browser / progress / terminal / diff / doc / form）。
/// 每次调用都重新构造。类型 id 与句柄名是 agent 侧契约，改动需同步前端 `types.js`。
fn preset_types() -> Vec<CanvasType> {
    let read = crate::agent::policy::RISK_READ;
    let write = crate::agent::policy::RISK_WRITE;
    use Executor::*;
    vec![
        CanvasType {
            id: "files".into(),
            title: "文件".into(),
            description: "目录树 + 标签页 + 只读预览".into(),
            preset: true,
            ops: vec![
                op("list", "列出目录", read, Backend),
                op("read", "读取文件内容", read, Backend),
                op("open", "在标签页中打开文件", read, Backend),
                op("search", "按文件名或内容检索", read, Backend),
                op("closeTab", "关闭标签页", read, Backend),
                op("reveal", "在目录中定位文件", read, Frontend),
                op("state", "当前视图状态", read, Backend),
            ],
            permissions: vec![],
            initial_state: json!({ "tabs": [], "active": null }),
        },
        CanvasType {
            id: "browser".into(),
            title: "网页".into(),
            description: "搜索、打开与阅读网页".into(),
            preset: true,
            ops: vec![
                op("search", "联网搜索", read, Backend),
                op("open", "打开网页", read, Backend),
                op("read", "读取网页正文", read, Backend),
                op("links", "列出当前结果链接", read, Backend),
                op("back", "后退", read, Frontend),
                op("forward", "前进", read, Frontend),
                op("reload", "刷新", read, Frontend),
                op("state", "当前视图状态", read, Backend),
            ],
            permissions: vec![],
            initial_state: json!({ "url": null, "results": [] }),
        },
        CanvasType {
            id: "progress".into(),
            title: "进度".into(),
            description: "计划、状态文档与证据".into(),
            preset: true,
            ops: vec![
                op("refresh", "刷新视图", read, Frontend),
                op("focusItem", "聚焦计划项", read, Frontend),
                op("expandItem", "展开/收起计划项", read, Frontend),
                op("showSection", "显示状态文档某节", read, Frontend),
                op("state", "当前视图状态", read, Backend),
            ],
            permissions: vec![],
            initial_state: json!({ "section": "status" }),
        },
        CanvasType {
            id: "terminal".into(),
            title: "终端".into(),
            description: "会话标签 + 输出 + 输入".into(),
            preset: true,
            ops: vec![
                op("select", "选择会话", read, Frontend),
                op("clear", "清空显示", read, Frontend),
                op("scroll", "滚动到位置", read, Frontend),
                op("send", "向会话输入文本", write, Backend),
                op("state", "当前视图状态", read, Backend),
            ],
            permissions: vec![],
            initial_state: json!({ "sessionId": null }),
        },
        CanvasType {
            id: "diff".into(),
            title: "差异".into(),
            description: "文件差异 / patch 视图".into(),
            preset: true,
            ops: vec![
                op("openPath", "按路径打开文件", read, Backend),
                op("openPatch", "展示 patch 文本", read, Backend),
                op("nextHunk", "下一个差异块", read, Frontend),
                op("prevHunk", "上一个差异块", read, Frontend),
                op("state", "当前视图状态", read, Backend),
            ],
            permissions: vec![],
            initial_state: json!({ "path": null }),
        },
        CanvasType {
            id: "doc".into(),
            title: "文档".into(),
            description: "Markdown 报告 / 产物".into(),
            preset: true,
            ops: vec![
                op("render", "渲染 Markdown", read, Backend),
                op("append", "追加 Markdown", read, Backend),
                op("setTitle", "修改标题", read, Backend),
                op("state", "当前视图状态", read, Backend),
            ],
            permissions: vec![],
            initial_state: json!({ "markdown": "", "title": "文档" }),
        },
        CanvasType {
            id: "form".into(),
            title: "表单".into(),
            description: "问题卡片，收集用户输入".into(),
            preset: true,
            ops: vec![
                op("ask", "提问", read, Backend),
                op("state", "当前视图状态", read, Backend),
            ],
            permissions: vec![],
            initial_state: json!({ "questions": [], "answers": null }),
        },
    ]
}

/* ---------------- 前端 RPC 挂起表 ---------------- */

/// 受 `CanvasManager.inner` 互斥锁保护的内存状态。
/// - `sessions`：会话 → 画布数据（惰性从磁盘加载，写入后同步更新）；
/// - `pending`：前端 RPC 请求 id → oneshot 发送端，等待前端回 `canvas-op-result`；
/// - `events`：会话 → 最近 20 条用户交互事件，由 agent 循环取走。
struct ManagerState {
    sessions: HashMap<String, SessionCanvases>,
    pending: HashMap<String, tokio::sync::oneshot::Sender<Value>>,
    events: HashMap<String, Vec<String>>,
}

/// 画布管理器：进程内单例，所有会话共享。
/// 锁只保护内存表，绝不跨 `.await` 持有；磁盘读写都在锁外完成
/// （代价是并发写同一会话时后写覆盖先写，但不会交错损坏文件）。
pub struct CanvasManager {
    home: PathBuf,
    inner: Mutex<ManagerState>,
}

impl CanvasManager {
    /// 用指定数据根目录构造管理器（测试用临时目录，或自定义部署路径）。
    pub fn with_home(home: PathBuf) -> Self {
        CanvasManager {
            home,
            inner: Mutex::new(ManagerState {
                sessions: HashMap::new(),
                pending: HashMap::new(),
                events: HashMap::new(),
            }),
        }
    }

    /// 自定义类型目录：`<home>/canvas-types/`。
    fn types_dir(&self) -> PathBuf {
        self.home.join("canvas-types")
    }

    /// 会话画布数据目录：`<home>/canvases/`。
    fn canvases_dir(&self) -> PathBuf {
        self.home.join("canvases")
    }

    /// 会话状态文件路径。会话 id 可能来自前端/agent，含任意字符，
    /// 因此把非 `[A-Za-z0-9_-]` 字符替换为 `_` 防路径穿越；
    /// 替换后会追加原 id 的稳定短哈希，避免 `a/b` 与 `a?b` 这类名字撞到同一文件。
    fn session_file(&self, session: &str) -> PathBuf {
        self.canvases_dir()
            .join(format!("{}-{}.json", safe_session(session), short_hash(session)))
    }

    /// 旧版（无哈希后缀）的会话文件名，仅用于读取与迁移历史数据。
    fn legacy_session_file(&self, session: &str) -> PathBuf {
        self.canvases_dir().join(format!("{}.json", safe_session(session)))
    }
}

/// 把会话 id 归一化成安全的文件名片段：非 `[A-Za-z0-9_-]` 一律替换为 `_`。
/// 单独成函数是因为新文件名（`<safe>-<hash>.json`）与旧文件名（`<safe>.json`）共用它。
fn safe_session(session: &str) -> String {
    session
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

/// FNV-1a 64 位哈希的低 32 位十六进制（8 位）：稳定、无外部依赖，仅用于文件名去重。
fn short_hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:08x}", h as u32)
}

impl Default for CanvasManager {
    /// 生产默认实例：数据根由 `home()` 决定。
    fn default() -> Self {
        CanvasManager::with_home(home())
    }
}

/// 数据根：优先环境变量 `SILO_CANVAS_HOME`（测试用于隔离），否则 `paths::data_dir()`。
fn home() -> PathBuf {
    match std::env::var("SILO_CANVAS_HOME") {
        Ok(v) if !v.trim().is_empty() => PathBuf::from(v),
        _ => crate::paths::data_dir(),
    }
}

impl CanvasManager {
    /* ---------- 类型注册表 ---------- */

    /// 返回全部类型：内置类型在前，自定义类型在后。
    /// 每次调用都会重扫 `<data>/canvas-types/`，manifest 损坏的目录被静默跳过。
    pub fn types(&self) -> Vec<CanvasType> {
        let mut list = preset_types();
        list.extend(self.custom_types());
        list
    }

    /// 扫描 `<data>/canvas-types/*/manifest.json` 得到自定义类型。
    /// 只接受目录名与 `typeId` 完全一致的清单（防止清单指向别的目录）；
    /// 非目录、读失败、JSON 非法等情况一律跳过而不报错。
    /// `risk` 经 `policy::risk_of` 归一化（未知值按 read）；执行器固定为 Custom。
    fn custom_types(&self) -> Vec<CanvasType> {
        let dir = self.types_dir();
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(&dir) else { return out };
        for entry in rd.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let manifest = entry.path().join("manifest.json");
            let Ok(text) = std::fs::read_to_string(&manifest) else { continue };
            let Ok(m) = serde_json::from_str::<Value>(&text) else { continue };
            let type_id = m.get("typeId").and_then(|v| v.as_str()).unwrap_or("");
            if type_id.is_empty() || type_id != entry.file_name().to_string_lossy() {
                continue;
            }
            let ops = m
                .get("ops")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|o| {
                            let name = o.get("name").and_then(|v| v.as_str())?;
                            Some(OpDef {
                                name: name.to_string(),
                                description: o.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                                risk: crate::agent::policy::risk_of(
                                    o.get("risk").and_then(|v| v.as_str()).unwrap_or("read"),
                                ),
                                executor: Executor::Custom,
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            out.push(CanvasType {
                id: type_id.to_string(),
                title: m.get("title").and_then(|v| v.as_str()).unwrap_or(type_id).to_string(),
                description: m.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                preset: false,
                ops,
                permissions: m
                    .get("permissions")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
                    .unwrap_or_default(),
                initial_state: m.get("initialState").cloned().unwrap_or_else(|| json!({})),
            });
        }
        out
    }

    /// 按 id 查类型定义，找不到返回 None。会重扫磁盘，不比缓存的 `types()` 便宜多少。
    fn type_def(&self, id: &str) -> Option<CanvasType> {
        self.types().into_iter().find(|t| t.id == id)
    }

    /* ---------- 会话状态 ---------- */

    /// 读某会话的画布数据：先查内存缓存，未命中再读 `<data>/canvases/<session>.json`。
    /// 文件缺失、读失败时回落到默认值（空实例 + 默认布局）；
    /// JSON 损坏时先把原文件改名备份为 `.corrupt-<时间戳>.json` 再回落默认值，
    /// 避免下一次 `store` 直接覆盖掉可能还能人工抢救的内容。
    /// 随后 normalize 并放入缓存。返回克隆，调用方可随意修改；
    /// 改完必须经 [`store`](Self::store) 才会落盘。
    fn load(&self, session: &str) -> SessionCanvases {
        if let Some(st) = self.inner.lock().unwrap().sessions.get(session) {
            return st.clone();
        }
        // 新文件名带哈希后缀；若不存在则回退到旧版 `<safe>.json`，读到有效数据后
        // 顺手复制到新路径，保证升级后历史画布不会“凭空消失”。
        let mut path = self.session_file(session);
        let mut legacy = false;
        if !path.exists() {
            let old = self.legacy_session_file(session);
            if old.exists() {
                path = old;
                legacy = true;
            }
        }
        let mut st = SessionCanvases::default();
        if let Ok(text) = std::fs::read_to_string(&path) {
            match serde_json::from_str::<SessionCanvases>(&text) {
                Ok(v) => {
                    st = v;
                    // 从旧文件读到的内容迁移到新文件名，失败也不影响本次加载
                    if legacy {
                        let _ = std::fs::write(self.session_file(session), &text);
                    }
                }
                Err(_) => {
                    // 解析失败：备份原文件，避免后续 store 把损坏内容直接覆盖
                    let stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "canvas".to_string());
                    let backup = path.with_file_name(format!("{}.corrupt-{}.json", stem, now_ms()));
                    let _ = std::fs::rename(&path, &backup);
                }
            }
        }
        st.layout.normalize();
        self.inner.lock().unwrap().sessions.insert(session.to_string(), st.clone());
        st
    }

    /// 持久化会话数据：normalize → 确保目录存在 → pretty JSON 写盘 → 更新内存缓存。
    /// 序列化或写盘失败被忽略（不报错），只保证内存里是新值。
    fn store(&self, session: &str, mut st: SessionCanvases) {
        st.layout.normalize();
        let _ = std::fs::create_dir_all(self.canvases_dir());
        if let Ok(text) = serde_json::to_string_pretty(&st) {
            let _ = std::fs::write(self.session_file(session), text);
        }
        self.inner.lock().unwrap().sessions.insert(session.to_string(), st);
    }

    /// 前端首屏快照：布局 + 裁剪后的实例列表 + 全部类型（含 ops 摘要）。
    /// 供 `canvas_list` 命令与工具的 `list` / `state` 动作使用。
    pub fn snapshot(&self, session: &str) -> Value {
        let st = self.load(session);
        let mut v = st.public();
        v["types"] = json!(self
            .types()
            .iter()
            .map(|t| json!({
                "id": t.id,
                "title": t.title,
                "description": t.description,
                "preset": t.preset,
                "permissions": t.permissions,
                "ops": t.ops.iter().map(|o| json!({ "name": o.name, "description": o.description, "risk": o.risk })).collect::<Vec<_>>(),
            }))
            .collect::<Vec<_>>());
        v
    }

    /// 查单个实例，返回（会话全量数据, 实例克隆）；找不到返回 None。
    /// 连会话数据一起返回，方便调用方（如工具）同时拿到布局。
    pub fn instance(&self, session: &str, id: &str) -> Option<(SessionCanvases, CanvasInstance)> {
        let st = self.load(session);
        st.find(id).cloned().map(|c| (st, c))
    }

    /// 新建画布实例，落盘并广播 `canvas-open`。
    /// - `type_id` 未知 → Err；
    /// - 实例数达到 6（`MAX_INSTANCES`）→ Err（提示先 close 或复用）；
    /// - 槽位取 `params.placement.slot`（只认 `right` / `bottom`，非法值报错），
    ///   缺省时按类型默认（terminal→bottom，其余→right）；
    /// - `params.params` 合并进类型的 `initial_state`（合并后同样受 64KB 限制）；
    ///   `files` 类型另支持 `path` 直接开一个标签页；
    /// - `rev` 从 1 开始，`order` 取当前最大 order + 1（close 后再 open 不会撞号）。
    /// 副作用：写盘、emit 事件。返回 `{canvasId, canvas, layout, ops}`。
    pub fn open(
        &self,
        session: &str,
        type_id: &str,
        title: &str,
        params: &Value,
    ) -> Result<Value, String> {
        let Some(t) = self.type_def(type_id) else {
            return Err(format!("未知画布类型 {}（可用：{}）", type_id, self.type_names()));
        };
        let mut st = self.load(session);
        if st.instances.len() >= MAX_INSTANCES {
            return Err(format!(
                "本会话已打开 {} 个画布，请先 close 或复用现有画布",
                MAX_INSTANCES
            ));
        }
        let slot = match params
            .get("placement")
            .and_then(|p| p.get("slot"))
            .and_then(|v| v.as_str())
        {
            Some("right") => Slot::Right,
            Some("bottom") => Slot::Bottom,
            Some(other) => {
                return Err(format!("placement.slot 只支持 right / bottom，收到 {}", other))
            }
            None => match type_id {
                "terminal" => Slot::Bottom,
                _ => Slot::Right,
            },
        };
        let mut state = t.initial_state.clone();
        if let Some(p) = params.get("params") {
            if let (Value::Object(map), Value::Object(obj)) = (p, &mut state) {
                for (k, v) in map {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
        if type_id == "files" {
            if let Some(path) = params
                .get("params")
                .and_then(|v| v.get("path"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                state["tabs"] = json!([path]);
                state["active"] = json!(path);
            }
        }
        // 初始 state 与 set_state 同口径：超过 64KB 直接拒绝，避免绕过限额写盘
        if serde_json::to_string(&state).map(|s| s.len()).unwrap_or(0) > STATE_LIMIT {
            return Err("视图状态超过 64KB".into());
        }
        let id = format!("cv_{}", crate::util::hex_id(3));
        // 顺序号取「当前最大 order + 1」：close 后再 open 不会与已有实例撞号。
        let order = st.instances.iter().map(|c| c.order).max().map(|m| m + 1).unwrap_or(0);
        let inst = CanvasInstance {
            id: id.clone(),
            type_id: type_id.to_string(),
            title: if title.trim().is_empty() { t.title.clone() } else { title.trim().to_string() },
            slot,
            order,
            state,
            rev: 1,
            created_at: now_ms(),
        };
        st.instances.push(inst.clone());
        match slot {
            Slot::Bottom => st.layout.bottom.push(id.clone()),
            // Float / Max 只为兼容旧数据；新实例只会是 Right / Bottom
            Slot::Right | Slot::Float | Slot::Max => st.layout.right.push(id.clone()),
        }
        if st.layout.mode == LayoutMode::Single {
            // single 下画布坞是隐藏的，新开实例必须切到分栏才能真正看到。
            st.layout.mode = LayoutMode::SplitRight;
        }
        st.layout.active = Some(id.clone());
        self.store(session, st.clone());
        crate::hub::emit(
            "canvas-event",
            json!({
                "type": "canvas-open",
                "sessionId": session,
                "canvas": inst.public(),
                "layout": st.layout,
            }),
        );
        Ok(json!({
            "canvasId": id,
            "canvas": inst.public(),
            "layout": st.layout,
            "ops": t.ops.iter().map(|o| json!({
                "name": o.name,
                "description": o.description,
                "risk": o.risk,
            })).collect::<Vec<_>>(),
        }))
    }

    /// 全部类型 id 用 `" / "` 连接，用于错误提示。
    fn type_names(&self) -> String {
        self.types().iter().map(|t| t.id.clone()).collect::<Vec<_>>().join(" / ")
    }

    /// 关闭实例：从实例表与两个布局槽位中移除，必要时重选 `active`；
    /// 关到空时把布局模式复位为 `single`。找不到 id → Err。
    /// 副作用：写盘、emit `canvas-close`。返回 `{closed, layout}`。
    pub fn close(&self, session: &str, id: &str) -> Result<Value, String> {
        let mut st = self.load(session);
        let before = st.instances.len();
        st.instances.retain(|c| c.id != id);
        if st.instances.len() == before {
            return Err(format!("找不到画布 {}", id));
        }
        st.layout.right.retain(|x| x != id);
        st.layout.bottom.retain(|x| x != id);
        if st.layout.active.as_deref() == Some(id) {
            st.layout.active = st.layout.right.first().or_else(|| st.layout.bottom.first()).cloned();
        }
        if st.instances.is_empty() {
            st.layout.mode = LayoutMode::Single;
        }
        self.store(session, st.clone());
        crate::hub::emit(
            "canvas-event",
            json!({ "type": "canvas-close", "sessionId": session, "canvasId": id, "layout": st.layout }),
        );
        Ok(json!({ "closed": id, "layout": st.layout }))
    }

    /// 聚焦实例：设置 `active`；若处于 `single` 模式则顺带切到 `split-right`，
    /// 否则用户根本看不到另一个画布。找不到 id → Err。写盘并 emit `canvas-layout`。
    pub fn focus(&self, session: &str, id: &str) -> Result<Value, String> {
        let mut st = self.load(session);
        if st.find(id).is_none() {
            return Err(format!("找不到画布 {}", id));
        }
        st.layout.active = Some(id.to_string());
        if st.layout.mode == LayoutMode::Single {
            st.layout.mode = LayoutMode::SplitRight;
        }
        self.store(session, st.clone());
        crate::hub::emit(
            "canvas-event",
            json!({ "type": "canvas-layout", "sessionId": session, "layout": st.layout }),
        );
        Ok(json!({ "layout": st.layout }))
    }

    /// 局部更新布局：只处理 patch 里出现的 `mode` / `ratio` / `chatVisible` / `active`，
    /// 未知 mode 字符串按 `split-right` 处理；最后 normalize（夹比例、校验 active）。
    /// 写盘并 emit `canvas-layout`。返回 `{layout}`。
    pub fn set_layout(&self, session: &str, patch: &Value) -> Result<Value, String> {
        let mut st = self.load(session);
        if let Some(mode) = patch.get("mode").and_then(|v| v.as_str()) {
            st.layout.mode = match mode {
                "single" => LayoutMode::Single,
                "split-bottom" => LayoutMode::SplitBottom,
                "max" => LayoutMode::Max,
                "float" => LayoutMode::Float,
                _ => LayoutMode::SplitRight,
            };
        }
        if let Some(ratio) = patch.get("ratio").and_then(|v| v.as_f64()) {
            st.layout.ratio = ratio as f32;
        }
        if let Some(chat) = patch.get("chatVisible").and_then(|v| v.as_bool()) {
            st.layout.chat_visible = chat;
        }
        if let Some(active) = patch.get("active").and_then(|v| v.as_str()) {
            st.layout.active = Some(active.to_string());
        }
        st.layout.normalize();
        self.store(session, st.clone());
        crate::hub::emit(
            "canvas-event",
            json!({ "type": "canvas-layout", "sessionId": session, "layout": st.layout }),
        );
        Ok(json!({ "layout": st.layout }))
    }

    /// 覆盖实例状态（前端 `canvas_set_state` 命令 / 自定义画布回写用）：
    /// - 序列化后超过 64KB（`STATE_LIMIT`）→ Err；
    /// - 成功则 `rev += 1`，写盘并 emit `canvas-update`。
    /// 注意它不比较旧值，调用前应自行判断是否真变化（`operate` 就是这么做的）。
    /// 返回 `{state, rev}`。
    pub fn set_state(&self, session: &str, id: &str, state: Value) -> Result<Value, String> {
        let mut st = self.load(session);
        let Some(inst) = st.find_mut(id) else {
            return Err(format!("找不到画布 {}", id));
        };
        if serde_json::to_string(&state).map(|s| s.len()).unwrap_or(0) > STATE_LIMIT {
            return Err("视图状态超过 64KB".into());
        }
        inst.state = state;
        inst.rev += 1;
        let rev = inst.rev;
        let inst = inst.clone();
        self.store(session, st);
        crate::hub::emit(
            "canvas-event",
            json!({
                "type": "canvas-update",
                "sessionId": session,
                "canvasId": id,
                "state": inst.state,
                "rev": rev,
            }),
        );
        Ok(json!({ "state": inst.state, "rev": rev }))
    }

    /* ---------- 用户事件 ---------- */

    /// 记录一条用户在前端的交互（点击/输入等），供 agent 下一轮知道用户做了什么。
    /// 内存环形缓冲，每会话最多 20 条，超出丢最旧的；`detail` 截断到 200 字符。
    /// 不落盘。
    pub fn push_user_event(&self, session: &str, canvas_id: &str, action: &str, detail: &str) {
        let mut m = self.inner.lock().unwrap();
        let list = m.events.entry(session.to_string()).or_default();
        let line = if detail.is_empty() {
            format!("{})：{}", canvas_id, action)
        } else {
            format!("{}：{}（{}）", canvas_id, action, detail.chars().take(200).collect::<String>())
        };
        if list.len() >= 20 {
            list.remove(0);
        }
        list.push(line);
    }

    /// 取走并清空某会话的用户事件（agent 循环每轮调用一次）。
    pub fn drain_events(&self, session: &str) -> Vec<String> {
        let mut m = self.inner.lock().unwrap();
        m.events.remove(session).unwrap_or_default()
    }

    /// 生成给模型看的单行工作区摘要（布局模式、画布占比、实例列表与活动标记）。
    /// 没有实例返回 None，避免每轮都往提示词里注入空状态。
    pub fn workspace_status(&self, session: &str) -> Option<String> {
        let st = self.load(session);
        if st.instances.is_empty() {
            return None;
        }
        let mode = match st.layout.mode {
            LayoutMode::Single => "single",
            LayoutMode::SplitRight => "split-right",
            LayoutMode::SplitBottom => "split-bottom",
            LayoutMode::Max => "max",
            LayoutMode::Float => "float",
        };
        let list = st
            .instances
            .iter()
            .map(|c| {
                let mark = if st.layout.active.as_deref() == Some(c.id.as_str()) { "[活动]" } else { "" };
                format!("{}{} {} {}", c.id, mark, c.type_id, c.title)
            })
            .collect::<Vec<_>>()
            .join(" · ");
        Some(format!("布局：{}（画布占比 {:.2}）\n画布：{}", mode, st.layout.ratio, list))
    }

    /* ---------- 前端 RPC ---------- */

    /// 下发 `canvas-op` 事件并等待前端 `canvas-op-result` 回填。
    /// 流程：检查前端在线 → 生成 reqId 并登记 oneshot → emit → `timeout` 等待。
    /// 返回前端回传的 `{state?, data?, ui?}`。
    /// Err：没有前端、前端丢弃发送端、超时（超时会移除挂起项避免泄漏）。
    /// 自定义画布与内置视图共用此通道，只有超时不同。
    async fn request_frontend(
        &self,
        session: &str,
        canvas_id: &str,
        op_name: &str,
        args: &Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        if !crate::hub::has_frontend() {
            return Err("没有连接到界面，无法执行视图操作".into());
        }
        let req_id = format!("op_{}", crate::util::hex_id(4));
        let (tx, rx) = tokio::sync::oneshot::channel::<Value>();
        self.inner.lock().unwrap().pending.insert(req_id.clone(), tx);
        crate::hub::emit(
            "canvas-op",
            json!({
                "type": "canvas-op",
                "sessionId": session,
                "reqId": req_id,
                "canvasId": canvas_id,
                "op": op_name,
                "args": args,
            }),
        );
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(_)) => Err("界面没有返回结果".into()),
            Err(_) => {
                self.inner.lock().unwrap().pending.remove(&req_id);
                Err("界面操作超时".into())
            }
        }
    }

    /// 前端回传结果时调用（`canvas_op_result` 命令）：取出并移除挂起项，
    /// 通过 oneshot 唤醒等待方。reqId 不存在或接收端已丢弃返回 false。
    pub fn settle(&self, req_id: &str, result: Value) -> bool {
        let tx = self.inner.lock().unwrap().pending.remove(req_id);
        match tx {
            Some(tx) => tx.send(result).is_ok(),
            None => false,
        }
    }

    /* ---------- 句柄路由 ---------- */

    /// 执行一个句柄，是 `canvas_operate` 命令与工具 `operate` 动作的共同入口。
    /// 顺序：找实例 → 找类型（类型可能已被删除）→ 校验 op 名（`state` 始终允许）
    /// → 按执行器分流（后端直接执行 / 前端与自定义 RPC）→ 合并 state。
    /// 「只在状态真变化时写回」：与旧 state 比较，相等则不动 rev、不写盘、不广播，
    /// 这样只读句柄不会反复 bump 版本、刷屏前端。
    /// 返回统一结果 `{ok, canvasId, op, risk, rev, data, state, ui}`。
    pub async fn operate(
        &self,
        session: &str,
        canvas_id: &str,
        op_name: &str,
        args: &Value,
        ctx: &OpCtx<'_>,
    ) -> Result<Value, String> {
        let (_, inst) = self
            .instance(session, canvas_id)
            .ok_or_else(|| format!("找不到画布 {}", canvas_id))?;
        let Some(ty) = self.type_def(&inst.type_id) else {
            return Err(format!("画布类型 {} 已不存在", inst.type_id));
        };
        if op_name != "state" && !ty.ops.iter().any(|o| o.name == op_name) {
            return Err(format!(
                "画布 {} 不支持 {}（可用：{}）",
                inst.type_id,
                op_name,
                ty.ops.iter().map(|o| o.name.as_str()).collect::<Vec<_>>().join(" / ")
            ));
        }
        let def = ty.ops.iter().find(|o| o.name == op_name);

        let mut state = inst.state.clone();
        if !state.is_object() {
            state = json!({});
        }

        let executor = def.map(|d| d.executor).unwrap_or(Executor::Backend);
        let (data, ui) = match executor {
            Executor::Backend => self
                .run_backend(session, &inst, op_name, args, &mut state, ctx)
                .await?,
            Executor::Frontend | Executor::Custom => {
                let timeout = if executor == Executor::Custom { CUSTOM_TIMEOUT } else { FRONTEND_TIMEOUT };
                let res = self
                    .request_frontend(session, canvas_id, op_name, args, timeout)
                    .await?;
                if let Some(s) = res.get("state") {
                    state = s.clone();
                }
                (res.get("data").cloned().unwrap_or(Value::Null), res.get("ui").cloned())
            }
        };

        // 只读句柄不改 state：只有真的变了才递增 rev、写盘并广播
        let (state_out, rev) = if state == inst.state {
            (inst.state.clone(), inst.rev)
        } else {
            let updated = self.set_state(session, canvas_id, state)?;
            (updated["state"].clone(), updated["rev"].as_u64().unwrap_or(inst.rev))
        };
        Ok(json!({
            "ok": true,
            "canvasId": canvas_id,
            "op": op_name,
            "risk": def.map(|d| d.risk).unwrap_or(crate::agent::policy::RISK_READ),
            "rev": rev,
            "data": data,
            "state": state_out,
            "ui": ui.unwrap_or_else(|| json!({})),
        }))
    }

    /// 在 Rust 侧执行内置类型的句柄，直接读写 `state`（由调用方统一比较/落盘）。
    /// 输入：工作区根（`ctx.workspace` 经 `ops::root_of` 解析）、args、cancel、检索配置。
    /// 返回 `(data, ui)`；内置类型目前都不产生 ui。
    /// 副作用：`files/browser/terminal` 会读写工作区文件、联网检索或向终端写文本。
    /// Err：参数缺失、路径越界、检索被关闭、终端写入失败、类型不支持该句柄。
    async fn run_backend(
        &self,
        session: &str,
        inst: &CanvasInstance,
        op_name: &str,
        args: &Value,
        state: &mut Value,
        ctx: &OpCtx<'_>,
    ) -> Result<(Value, Option<Value>), String> {
        if op_name == "state" {
            return Ok((inst.state.clone(), None));
        }
        match inst.type_id.as_str() {
            // 文件类：路径均相对工作区根，ops::root_of / ops::read 负责越界检查；
            // 标签页最多 8 个，超出时丢最旧的。
            "files" => {
                let root = ops::root_of(ctx.workspace)?;
                match op_name {
                    "list" => {
                        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                        let v = ops::list(&root, path)?;
                        state["lastDir"] = json!(v["path"]);
                        Ok((v, None))
                    }
                    "read" | "open" => {
                        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                        if path.trim().is_empty() {
                            return Err("缺少 path".into());
                        }
                        let v = ops::read(&root, path)?;
                        if op_name == "open" {
                            let shown = v["path"].as_str().unwrap_or(path).to_string();
                            let mut tabs: Vec<String> = state
                                .get("tabs")
                                .and_then(|t| t.as_array())
                                .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
                                .unwrap_or_default();
                            if !tabs.contains(&shown) {
                                tabs.push(shown.clone());
                            }
                            if tabs.len() > 8 {
                                tabs.remove(0);
                            }
                            state["tabs"] = json!(tabs);
                            state["active"] = json!(shown);
                        }
                        Ok((v, None))
                    }
                    "closeTab" => {
                        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                        let mut tabs: Vec<String> = state
                            .get("tabs")
                            .and_then(|t| t.as_array())
                            .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
                            .unwrap_or_default();
                        tabs.retain(|t| t != path);
                        if state.get("active").and_then(|v| v.as_str()) == Some(path) {
                            state["active"] = tabs.last().cloned().map(Value::String).unwrap_or(Value::Null);
                        }
                        state["tabs"] = json!(tabs);
                        Ok((json!({ "closed": path }), None))
                    }
                    "search" => {
                        let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                        let glob = args.get("glob").and_then(|v| v.as_str()).unwrap_or("");
                        let v = ops::search(&root, q, glob, 50);
                        state["query"] = json!(q);
                        state["hits"] = v["hits"].clone();
                        Ok((v, None))
                    }
                    other => Err(format!("files 不支持 {}", other)),
                }
            }
            "browser" => {
                // 联网开关只拦真正联网的句柄（search/open/read）；`links` 读本地缓存，不受限制。
                if !ctx.web_search && matches!(op_name, "search" | "open" | "read") {
                    return Err("联网检索已在本次任务中关闭".into());
                }
                match op_name {
                    "search" => {
                        let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                        if q.trim().is_empty() {
                            return Err("缺少 query".into());
                        }
                        let v = ops::web_search(q, ctx.results, ctx.pages, ctx.cancel).await?;
                        state["query"] = json!(q);
                        state["results"] = v["results"].clone();
                        state["active"] = Value::Null;
                        Ok((v, None))
                    }
                    "open" | "read" => {
                        let url = args
                            .get("url")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .or_else(|| state.get("active").and_then(|v| v.as_str()).map(|s| s.to_string()))
                            .unwrap_or_default();
                        if url.is_empty() {
                            return Err("缺少 url".into());
                        }
                        let max = args
                            .get("maxChars")
                            .and_then(|v| v.as_f64())
                            .map(|v| v as usize)
                            .unwrap_or(8_000);
                        let v = ops::web_read(&url, max, ctx.cancel).await?;
                        state["active"] = json!(url);
                        state["url"] = json!(url);
                        state["title"] = v["title"].clone();
                        state["text"] = json!(v["text"].as_str().unwrap_or("").chars().take(8_000).collect::<String>());
                        Ok((v, None))
                    }
                    "links" => {
                        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(30) as usize;
                        let links: Vec<Value> = state
                            .get("results")
                            .and_then(|r| r.as_array())
                            .map(|a| a.iter().take(limit).cloned().collect())
                            .unwrap_or_default();
                        Ok((json!({ "links": links }), None))
                    }
                    other => Err(format!("browser 不支持 {}", other)),
                }
            }
            "terminal" => match op_name {
                // 只发送文本，不等待命令输出；输出回到终端会话，由前端展示。
                "send" => {
                    let sid = args
                        .get("sessionId")
                        .and_then(|v| v.as_str())
                        .or_else(|| state.get("sessionId").and_then(|v| v.as_str()))
                        .unwrap_or("");
                    let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    let out = crate::terminal::execute(
                        &json!({ "action": "write", "session": sid, "text": text }),
                        ctx.workspace,
                        session,
                        120,
                        ctx.cancel,
                        &[],
                    )
                    .await;
                    if !out.ok {
                        return Err(out.content);
                    }
                    Ok((json!({ "sent": text }), None))
                }
                other => Err(format!("terminal 不支持 {}", other)),
            },
            "doc" => match op_name {
                // markdown 统一截断到 48k 字符，避免突破 STATE_LIMIT。
                "render" => {
                    let md = args.get("markdown").and_then(|v| v.as_str()).unwrap_or("");
                    state["markdown"] = json!(md.chars().take(48_000).collect::<String>());
                    if let Some(t) = args.get("title").and_then(|v| v.as_str()) {
                        state["title"] = json!(t);
                    }
                    Ok((json!({ "bytes": md.len() }), None))
                }
                "append" => {
                    let md = args.get("markdown").and_then(|v| v.as_str()).unwrap_or("");
                    let mut cur = state.get("markdown").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if !cur.is_empty() {
                        cur.push_str("\n\n");
                    }
                    cur.push_str(md);
                    state["markdown"] = json!(cur.chars().take(48_000).collect::<String>());
                    Ok((json!({ "bytes": md.len() }), None))
                }
                "setTitle" => {
                    let t = args.get("title").and_then(|v| v.as_str()).unwrap_or("文档");
                    state["title"] = json!(t);
                    Ok((json!({ "title": t }), None))
                }
                other => Err(format!("doc 不支持 {}", other)),
            },
            "diff" => match op_name {
                // openPath 复用文件读取，仅加一个 kind 标记；openPatch 只存文本。
                "openPath" => {
                    let root = ops::root_of(ctx.workspace)?;
                    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                    let mut v = ops::read(&root, path)?;
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert("kind".into(), json!("diff"));
                    }
                    state["path"] = json!(path);
                    Ok((v, None))
                }
                "openPatch" => {
                    let patch = args.get("patch").and_then(|v| v.as_str()).unwrap_or("");
                    state["patch"] = json!(patch.chars().take(48_000).collect::<String>());
                    state["path"] = Value::Null;
                    if let Some(t) = args.get("title").and_then(|v| v.as_str()) {
                        state["title"] = json!(t);
                    }
                    Ok((json!({ "title": state["title"], "hunks": patch.matches("@@").count() }), None))
                }
                other => Err(format!("diff 不支持 {}", other)),
            },
            "form" => match op_name {
                // 只把问题写入 state 并把 answers 置空；真正的填答由前端回写。
                "ask" => {
                    let questions = args.get("questions").cloned().unwrap_or_else(|| json!([]));
                    if !questions.is_array() {
                        return Err("questions 必须是数组".into());
                    }
                    state["questions"] = questions.clone();
                    state["answers"] = Value::Null;
                    let ids: Vec<Value> = questions
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .enumerate()
                                .map(|(i, _)| json!(format!("q{}", i + 1)))
                                .collect()
                        })
                        .unwrap_or_default();
                    Ok((json!({ "pending": true, "questionIds": ids }), None))
                }
                other => Err(format!("form 不支持 {}", other)),
            },
            "progress" => Err("progress 的视图操作请走前端".into()),
            // 自定义类型不应进到这里（执行器是 Custom）；报错信息沿用旧格式。
            _ => Err(format!("{} 的 {}", inst.type_id, op_name)),
        }
    }

    /* ---------- 自定义类型 ---------- */

    /// 注册/覆盖自定义画布类型。
    /// - `from_dir` 非空时：解析工作区内的目录，读取 `manifest.json` 与其中所有文件，
    ///   组成 `files`（此时忽略调用方传入的 definition 内容）；
    /// - 校验 typeId（小写字母/数字/-/_，1–40 位）、不得与内置类型同名、必须含 index.html；
    /// - `files` 不得含 `manifest.json`（清单由本方法生成，否则会覆盖清单）；
    /// - 单文件 ≤ 128KB（`MAX_TYPE_FILE`）、总字节 ≤ 512KB（`MAX_TYPE_FILES`）；
    /// - 写盘前先清空 `<data>/canvas-types/<typeId>/`，避免重定义时被删掉的 js/css 残留；
    ///   随后逐个写入文件，最后写 manifest.json。
    /// 副作用：写盘、emit `canvas-types`。
    /// Err：路径越界、manifest 读写/解析失败、校验失败、写盘失败。
    pub fn define(&self, definition: &Value, from_dir: &str, workspace: &str) -> Result<Value, String> {
        let mut def = definition.clone();
        if !from_dir.trim().is_empty() {
            let root = ops::root_of(workspace)?;
            let dir = ops::resolve(&root, from_dir)?;
            if !dir.is_dir() {
                return Err("fromDir 不是目录".into());
            }
            let manifest_path = dir.join("manifest.json");
            let text = std::fs::read_to_string(&manifest_path).map_err(|e| format!("读取 manifest 失败：{}", e))?;
            let m: Value = serde_json::from_str(&text).map_err(|e| format!("manifest 不是合法 JSON：{}", e))?;
            let mut files = serde_json::Map::new();
            let rd = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
            for entry in rd.flatten() {
                if !entry.path().is_file() || entry.file_name().to_string_lossy() == "manifest.json" {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                let text = std::fs::read_to_string(entry.path()).map_err(|e| e.to_string())?;
                files.insert(name, json!(text));
            }
            def = m;
            if let Value::Object(ref mut o) = def {
                o.insert("files".into(), Value::Object(files));
            }
        }

        let type_id = def.get("typeId").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if !valid_type_id(&type_id) {
            return Err("typeId 只能是小写字母、数字、- 或 _（1–40 位）".into());
        }
        if preset_types().iter().any(|t| t.id == type_id) {
            return Err(format!("{} 是内置类型，不能覆盖", type_id));
        }
        let files = def
            .get("files")
            .and_then(|v| v.as_object())
            .ok_or_else(|| "definition 需要 files 对象".to_string())?;
        if !files.contains_key("index.html") {
            return Err("files 必须包含 index.html".into());
        }
        let mut total = 0usize;
        for (name, content) in files {
            // manifest.json 由本方法生成；允许调用方覆盖会破坏类型清单
            if name == "manifest.json" {
                return Err("files 不能包含 manifest.json".into());
            }
            if !valid_file_name(name) {
                return Err(format!("非法文件名 {}", name));
            }
            let s = content.as_str().unwrap_or("");
            if s.len() > MAX_TYPE_FILE {
                return Err(format!("{} 超过 128KB", name));
            }
            total += s.len();
        }
        if total > MAX_TYPE_FILES {
            return Err("自定义类型总大小超过 512KB".into());
        }
        let ops = def.get("ops").cloned().unwrap_or_else(|| json!([]));
        if let Some(list) = ops.as_array() {
            for o in list {
                let name = o.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if !valid_op_name(name) {
                    return Err(format!("非法 op 名 {}", name));
                }
            }
        }
        let dir = self.types_dir().join(&type_id);
        // 重定义时先清空旧目录，避免已删除的 js/css 仍留在磁盘并被前端加载
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| format!("清理旧类型目录失败：{}", e))?;
        }
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for (name, content) in files {
            std::fs::write(dir.join(name), content.as_str().unwrap_or("")).map_err(|e| e.to_string())?;
        }
        let manifest = json!({
            "typeId": type_id,
            "title": def.get("title").cloned().unwrap_or_else(|| json!(type_id)),
            "description": def.get("description").cloned().unwrap_or_else(|| json!("")),
            "version": 1,
            "entry": "index.html",
            "permissions": def.get("permissions").cloned().unwrap_or_else(|| json!([])),
            "ops": ops,
            "initialState": def.get("initialState").cloned().unwrap_or_else(|| json!({})),
        });
        std::fs::write(dir.join("manifest.json"), serde_json::to_string_pretty(&manifest).unwrap())
            .map_err(|e| e.to_string())?;
        crate::hub::emit("canvas-event", json!({ "type": "canvas-types", "types": self.type_names() }));
        Ok(json!({
            "type": type_id,
            "dir": dir.to_string_lossy(),
            "bytes": total,
            "ops": manifest["ops"],
            "permissions": manifest["permissions"],
        }))
    }

    /// 删除自定义类型；内置类型 → Err。
    /// 先关闭**内存中已加载**的所有会话里该类型的实例（各自触发 `canvas-close`），
    /// 再扫描 `<data>/canvases/*.json` 清理未加载会话里的同类型实例（解析失败的文件跳过），
    /// 最后删除整个 `<data>/canvas-types/<typeId>/` 目录，并 emit `canvas-types`。
    pub fn remove_type(&self, type_id: &str) -> Result<Value, String> {
        if preset_types().iter().any(|t| t.id == type_id) {
            return Err(format!("{} 是内置类型，不能删除", type_id));
        }
        let dir = self.types_dir().join(type_id);
        if !dir.is_dir() {
            return Err(format!("找不到自定义类型 {}", type_id));
        }
        // 先关闭所有已加载会话里该类型的实例
        let sessions: Vec<String> = self.inner.lock().unwrap().sessions.keys().cloned().collect();
        // 内存流程写过盘的文件由 close/store 自己处理，磁盘扫描时跳过，避免重复写
        let mut loaded_files: HashSet<PathBuf> = HashSet::new();
        for s in &sessions {
            loaded_files.insert(self.session_file(s));
            let st = self.load(s);
            let ids: Vec<String> = st
                .instances
                .iter()
                .filter(|c| c.type_id == type_id)
                .map(|c| c.id.clone())
                .collect();
            for id in ids {
                let _ = self.close(s, &id);
            }
        }
        // 再清理磁盘上其它（未加载进内存的）会话文件
        self.purge_type_from_disk(type_id, &loaded_files);
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        crate::hub::emit("canvas-event", json!({ "type": "canvas-types", "types": self.type_names() }));
        Ok(json!({ "removed": type_id }))
    }

    /// 扫描 `<home>/canvases/*.json`，删掉其中 `type_id` 的实例并修正布局。
    /// `skip` 里的文件（已由内存流程处理）不重复写；解析失败的文件跳过。
    /// 清理后已无实例的会话把布局模式复位为 `single`，与 `close` 一致。
    fn purge_type_from_disk(&self, type_id: &str, skip: &HashSet<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(self.canvases_dir()) else { return };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") || skip.contains(&path) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let Ok(mut st) = serde_json::from_str::<SessionCanvases>(&text) else { continue };
            let before = st.instances.len();
            st.instances.retain(|c| c.type_id != type_id);
            if st.instances.len() == before {
                continue;
            }
            let alive: HashSet<&str> = st.instances.iter().map(|c| c.id.as_str()).collect();
            st.layout.right.retain(|id| alive.contains(id.as_str()));
            st.layout.bottom.retain(|id| alive.contains(id.as_str()));
            if st.instances.is_empty() {
                st.layout.mode = LayoutMode::Single;
            }
            st.layout.normalize();
            if let Ok(out) = serde_json::to_string_pretty(&st) {
                let _ = std::fs::write(&path, out);
            }
        }
    }
}

/// typeId 规则：非空、≤40 字符、首字符小写字母或数字，其余为小写字母/数字/-/_。
/// 保证能直接当目录名，也挡掉路径穿越。
fn valid_type_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars().next().map(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).unwrap_or(false)
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// 文件名规则：非空、不含 `..` 与路径分隔符，只允许字母数字和 `. _ -`。
/// 只做最小约束，不拦 Windows 保留名（CON/NUL 等）。
fn valid_file_name(s: &str) -> bool {
    !s.is_empty()
        && !s.contains("..")
        && !s.contains('/')
        && !s.contains('\\')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// op 名规则：非空、首字符字母或下划线，其余字母/数字/下划线（保证能当 JS 方法名）。
fn valid_op_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars().next().map(|c| c.is_ascii_alphabetic() || c == '_').unwrap_or(false)
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/* ---------------- 工具 ---------------- */

/// 句柄执行上下文：工作区根、检索开关与规模、取消令牌。
/// 由调用方（命令或 agent 工具）构造，生命周期不超过一次 `operate`。
pub struct OpCtx<'a> {
    pub workspace: &'a str,
    pub web_search: bool,
    pub results: u32,
    pub pages: u32,
    pub cancel: &'a Cancel,
}

/// 生成 agent 工具描述（`canvas`）：动作枚举、参数 schema 与使用提示。
/// 具体 action → 方法的映射在 [`execute`] 里。
pub fn tool_spec() -> Value {
    crate::agent::tools::spec(
        "canvas",
        "控制工作区页面：打开/关闭/聚焦画布、调整布局、定义自定义画布类型，以及用 canvasId + op + args 调用画布的句柄（等价 Canvas.operate(canvasId, op, args)）。需要让用户看到结果、对比文件、展示进度或收集选择时使用。",
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "open", "close", "focus", "layout", "operate", "define", "remove", "state"] },
                "canvasId": { "type": "string", "description": "目标画布实例 id（cv_xxx）" },
                "type": { "type": "string", "description": "open/define 的画布类型 id：files/browser/progress/terminal/diff/doc/form/自定义" },
                "title": { "type": "string" },
                "params": { "type": "object", "description": "open 的初始参数（如 path/url）" },
                "placement": {
                    "type": "object",
                    "description": "初始槽位：right（画布区）/ bottom（底栏）",
                    "properties": {
                        "slot": { "type": "string", "enum": ["right", "bottom"], "description": "缺省时 terminal→bottom，其余→right" }
                    }
                },
                "layout": {
                    "type": "object",
                    "properties": {
                        "mode": { "type": "string", "enum": ["single", "split-right", "split-bottom", "max", "float"] },
                        "ratio": { "type": "number", "description": "0.2–0.8，画布占比" },
                        "chatVisible": { "type": "boolean" }
                    }
                },
                "op": { "type": "string", "description": "operate 的句柄名" },
                "args": { "type": "object", "description": "operate 的参数" },
                "definition": { "type": "object", "description": "define 的定义：typeId/title/files/ops/permissions/initialState" },
                "fromDir": { "type": "string", "description": "define 时从工作区目录读取 manifest 与资源" }
            }
        }),
    )
}

/// 根据工具参数给出风险等级，供审批/策略层决定是否需用户确认：
/// `define` / `remove` 为 control，`operate` 里的 `send` 为 write，其余 read。
/// 注意：缺 action 时这里按 `operate` 算，而 `execute` 缺 action 会报未知 action。
pub fn risk(args: &Value) -> &'static str {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("operate");
    match action {
        "define" | "remove" => crate::agent::policy::RISK_CONTROL,
        "operate" => match args.get("op").and_then(|v| v.as_str()).unwrap_or("") {
            "send" => crate::agent::policy::RISK_WRITE,
            _ => crate::agent::policy::RISK_READ,
        },
        _ => crate::agent::policy::RISK_READ,
    }
}

/// 从 args 里取字符串字段，缺失或非字符串时返回空串。
fn text(args: &Value, key: &str) -> String {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

/// `canvas` 工具的入口：把 action 映射到管理器方法并包装成 [`Outcome`]。
/// 支持 list/state/open/close/focus/layout/operate/define/remove；
/// 未给 action 但给了 canvasId 时按 operate 处理。
/// 管理器取自 `hub::canvases()` 单例，所以与前端命令共享同一份状态。
/// 所有 Err 都转成 `Outcome::err`，不向上抛。
pub async fn execute(
    args: &Value,
    session: &str,
    workspace: &str,
    web_search: bool,
    results: u32,
    pages: u32,
    cancel: &Cancel,
) -> Outcome {
    let mgr = crate::hub::canvases();
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let action = if action.is_empty() && args.get("canvasId").is_some() { "operate" } else { action };

    match action {
        "list" | "state" => {
            let snap = mgr.snapshot(session);
            if action == "state" {
                if let Some(id) = args.get("canvasId").and_then(|v| v.as_str()) {
                    return match mgr.instance(session, id) {
                        Some((_, c)) => Outcome::new(
                            true,
                            format!("{} rev {}", c.id, c.rev),
                            json!({ "canvasId": c.id, "type": c.type_id, "state": c.state, "rev": c.rev }).to_string(),
                        ),
                        None => Outcome::err("找不到画布", format!("错误：找不到画布 {}", id)),
                    };
                }
            }
            let n = snap.get("instances").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
            Outcome::new(true, format!("{} 个画布", n), snap.to_string())
        }
        "open" => {
            let type_id = text(args, "type");
            if type_id.is_empty() {
                return Outcome::err("缺少类型", "错误：open 需要 type。");
            }
            let params = json!({
                "params": args.get("params").cloned().unwrap_or_else(|| json!({})),
                "placement": args.get("placement").cloned().unwrap_or_else(|| json!({})),
            });
            match mgr.open(session, &type_id, &text(args, "title"), &params) {
                Ok(v) => {
                    let id = v["canvasId"].as_str().unwrap_or("").to_string();
                    Outcome::new(true, format!("已打开 {} {}", type_id, id), v.to_string())
                }
                Err(e) => Outcome::err("打开失败", format!("错误：{}", e)),
            }
        }
        "close" => match mgr.close(session, &text(args, "canvasId")) {
            Ok(v) => Outcome::new(true, "已关闭", v.to_string()),
            Err(e) => Outcome::err("关闭失败", format!("错误：{}", e)),
        },
        "focus" => match mgr.focus(session, &text(args, "canvasId")) {
            Ok(v) => Outcome::new(true, "已聚焦", v.to_string()),
            Err(e) => Outcome::err("聚焦失败", format!("错误：{}", e)),
        },
        "layout" => {
            let patch = args.get("layout").cloned().unwrap_or_else(|| json!({}));
            match mgr.set_layout(session, &patch) {
                Ok(v) => Outcome::new(true, "布局已更新", v.to_string()),
                Err(e) => Outcome::err("布局失败", format!("错误：{}", e)),
            }
        }
        "operate" => {
            let id = text(args, "canvasId");
            let op_name = text(args, "op");
            if id.is_empty() || op_name.is_empty() {
                return Outcome::err("参数不全", "错误：operate 需要 canvasId 与 op。");
            }
            let op_args = args.get("args").cloned().unwrap_or_else(|| json!({}));
            let ctx = OpCtx { workspace, web_search, results, pages, cancel };
            match mgr.operate(session, &id, &op_name, &op_args, &ctx).await {
                Ok(v) => {
                    let data = v.get("data").cloned().unwrap_or(Value::Null);
                    let text = if data.is_null() {
                        v.to_string()
                    } else {
                        data.to_string()
                    };
                    Outcome::new(true, format!("{} · rev {}", op_name, v["rev"]), text)
                }
                Err(e) => Outcome::err("画布操作失败", format!("错误：{}", e)),
            }
        }
        "define" => {
            let def = args.get("definition").cloned().unwrap_or_else(|| json!({}));
            match mgr.define(&def, &text(args, "fromDir"), workspace) {
                Ok(v) => Outcome::new(true, "已注册自定义画布", v.to_string()),
                Err(e) => Outcome::err("定义失败", format!("错误：{}", e)),
            }
        }
        "remove" => {
            let type_id = text(args, "type");
            match mgr.remove_type(&type_id) {
                Ok(v) => Outcome::new(true, "已删除类型", v.to_string()),
                Err(e) => Outcome::err("删除失败", format!("错误：{}", e)),
            }
        }
        other => Outcome::err("未知 action", format!("错误：未知 action {}", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建一个用临时目录隔离的 CanvasManager 与会话名，避免测试互相污染。
    /// 注意：只影响直接调用该管理器的用例；走 `execute()` 的用例仍用全局单例。
    fn fresh() -> (CanvasManager, String) {
        let home = std::env::temp_dir().join(format!("silo-canvas-home-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&home).unwrap();
        (CanvasManager::with_home(home), format!("sess-{}", crate::util::hex_id(6)))
    }

    /// 回归：open → operate(setTitle) 后 rev 升到 2 且状态可见，close 后实例清空。
    #[test]
    fn open_operate_close_and_limits() {
        let (m, sess) = fresh();
        let v = m
            .open(&sess, "doc", "", &json!({ "params": { "markdown": "# hi" } }))
            .unwrap();
        let id = v["canvasId"].as_str().unwrap().to_string();
        let cancel = Cancel::new();
        let ctx = OpCtx { workspace: "", web_search: false, results: 5, pages: 0, cancel: &cancel };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt
            .block_on(m.operate(&sess, &id, "setTitle", &json!({ "title": "报告" }), &ctx))
            .unwrap();
        assert_eq!(res["state"]["title"], json!("报告"));
        assert_eq!(res["rev"], json!(2));
        let snap = m.snapshot(&sess);
        assert_eq!(snap["instances"].as_array().unwrap().len(), 1);
        m.close(&sess, &id).unwrap();
        assert!(m.snapshot(&sess)["instances"].as_array().unwrap().is_empty());
    }

    /// 回归：未知类型必须报错；文件名带 `../` 的定义必须被拒；
    /// 合法自定义类型可以注册、出现于类型表，并能在删除后消失。
    #[test]
    fn rejects_unknown_type_and_escaped_definition() {
        let (m, sess) = fresh();
        assert!(m.open(&sess, "nope", "", &json!({})).is_err());
        let bad = json!({
            "typeId": "evil",
            "files": { "index.html": "x", "../evil.js": "x" }
        });
        assert!(m.define(&bad, "", "").is_err());
        let ok = json!({
            "typeId": "deck2",
            "title": "演示",
            "files": { "index.html": "<html></html>", "app.js": "console.log(1)" },
            "ops": [{ "name": "setDeck", "description": "载入", "risk": "read", "params": { "type": "object" } }],
            "initialState": { "slide": 0 }
        });
        let v = m.define(&ok, "", "").unwrap();
        assert_eq!(v["type"], json!("deck2"));
        assert!(m.types().iter().any(|t| t.id == "deck2"));
        m.remove_type("deck2").unwrap();
        assert!(!m.types().iter().any(|t| t.id == "deck2"));
    }

    /// 回归：ratio 超出 `[0.2, 0.8]` 时被夹到 0.8，同时 mode 正常写入。
    #[test]
    fn layout_ratio_is_clamped() {
        let (m, sess) = fresh();
        m.open(&sess, "doc", "", &json!({})).unwrap();
        let v = m.set_layout(&sess, &json!({ "ratio": 9.0, "mode": "split-bottom" })).unwrap();
        let ratio = v["layout"]["ratio"].as_f64().unwrap();
        assert!((ratio - 0.8).abs() < 1e-6, "比例应夹到 0.8，实际 {}", ratio);
        assert_eq!(v["layout"]["mode"], json!("split-bottom"));
    }

    /// 回归：通过 `execute` 走 open → operate(render) → state → close 全链路可用。
    /// `execute` 走 `hub::canvases()` 全局单例，因此测试内把 `SILO_CANVAS_HOME` 临时指向
    /// 独立目录，结束后恢复原环境变量并删除目录，避免落到真实 `data/canvases`。
    /// 注意环境变量是进程级的：同一进程内其它依赖它的用例需自行串行或另设 data home。
    #[test]
    fn tool_execute_roundtrip() {
        let prev_home = std::env::var("SILO_CANVAS_HOME").ok();
        let home = std::env::temp_dir().join(format!("silo-canvas-exec-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&home).unwrap();
        std::env::set_var("SILO_CANVAS_HOME", &home);
        let cancel = Cancel::new();
        let sess = format!("sess-tool-{}", crate::util::hex_id(4));
        let rt = tokio::runtime::Runtime::new().unwrap();
        let open = rt
            .block_on(execute(
                &json!({ "action": "open", "type": "doc", "params": { "markdown": "# 初稿" } }),
                &sess,
                "",
                false,
                5,
                0,
                &cancel,
            ));
        let v: Value = serde_json::from_str(&open.content).unwrap();
        let id = v["canvasId"].as_str().unwrap().to_string();

        let render = rt
            .block_on(execute(
                &json!({
                    "action": "operate",
                    "canvasId": id,
                    "op": "render",
                    "args": { "markdown": "# 报告", "title": "结果" }
                }),
                &sess,
                "",
                false,
                5,
                0,
                &cancel,
            ));
        assert!(render.ok, "{}", render.content);

        let state = rt
            .block_on(execute(
                &json!({ "action": "state", "canvasId": id }),
                &sess,
                "",
                false,
                5,
                0,
                &cancel,
            ));
        assert!(state.content.contains("报告"), "{}", state.content);
        assert!(state.content.contains("结果"), "{}", state.content);

        let close = rt
            .block_on(execute(
                &json!({ "action": "close", "canvasId": id }),
                &sess,
                "",
                false,
                5,
                0,
                &cancel,
            ));
        assert!(close.ok);
        // 恢复环境变量并清掉临时数据目录（含这次测试写的画布 JSON）
        match prev_home {
            Some(v) => std::env::set_var("SILO_CANVAS_HOME", v),
            None => std::env::remove_var("SILO_CANVAS_HOME"),
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
