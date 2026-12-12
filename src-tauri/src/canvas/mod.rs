//! Canvas：可见工作区页面 + agent 可调用句柄。
//!
//! 一个画布实例 = 一份持久化视图状态（`state`）+ 一组句柄（`ops`）。
//! 数据类句柄在 Rust 直接执行；视图类句柄经前端 RPC（`canvas-op` /
//! `canvas-op-result`）；自定义画布转发到沙箱 iframe。

pub mod ops;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cancel::Cancel;
use crate::util::now_ms;

use crate::agent::tools::Outcome;

const MAX_INSTANCES: usize = 6;
const STATE_LIMIT: usize = 64 * 1024;
const MAX_TYPE_FILES: usize = 512 * 1024;
const MAX_TYPE_FILE: usize = 128 * 1024;
const FRONTEND_TIMEOUT: Duration = Duration::from_secs(5);
const CUSTOM_TIMEOUT: Duration = Duration::from_secs(10);

/* ---------------- 数据模型 ---------------- */

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutMode {
    Single,
    SplitRight,
    SplitBottom,
    Max,
    Float,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Slot {
    Right,
    Bottom,
    Float,
    Max,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Layout {
    pub mode: LayoutMode,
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
            self.active = self.right.first().or_else(|| self.bottom.first()).cloned();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasInstance {
    pub id: String,
    pub type_id: String,
    pub title: String,
    pub slot: Slot,
    pub order: u32,
    pub state: Value,
    pub rev: u64,
    pub created_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionCanvases {
    pub layout: Layout,
    pub instances: Vec<CanvasInstance>,
}

impl SessionCanvases {
    fn find(&self, id: &str) -> Option<&CanvasInstance> {
        self.instances.iter().find(|c| c.id == id)
    }

    fn find_mut(&mut self, id: &str) -> Option<&mut CanvasInstance> {
        self.instances.iter_mut().find(|c| c.id == id)
    }

    fn public(&self) -> Value {
        json!({
            "layout": self.layout,
            "instances": self.instances.iter().map(|c| json!({
                "id": c.id,
                "type": c.type_id,
                "title": c.title,
                "slot": c.slot,
                "order": c.order,
                "rev": c.rev,
                "state": c.state,
            })).collect::<Vec<_>>(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Executor {
    Backend,
    Frontend,
    Custom,
}

#[derive(Clone, Debug)]
pub struct OpDef {
    pub name: &'static str,
    pub description: &'static str,
    pub risk: &'static str,
    pub executor: Executor,
}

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

fn op(name: &'static str, description: &'static str, risk: &'static str, executor: Executor) -> OpDef {
    OpDef { name, description, risk, executor }
}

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

struct ManagerState {
    sessions: HashMap<String, SessionCanvases>,
    pending: HashMap<String, tokio::sync::oneshot::Sender<Value>>,
    events: HashMap<String, Vec<String>>,
}

pub struct CanvasManager {
    home: PathBuf,
    inner: Mutex<ManagerState>,
}

impl CanvasManager {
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

    fn types_dir(&self) -> PathBuf {
        self.home.join("canvas-types")
    }

    fn canvases_dir(&self) -> PathBuf {
        self.home.join("canvases")
    }

    fn session_file(&self, session: &str) -> PathBuf {
        let safe: String = session
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        self.canvases_dir().join(format!("{}.json", safe))
    }
}

impl Default for CanvasManager {
    fn default() -> Self {
        CanvasManager::with_home(home())
    }
}

fn home() -> PathBuf {
    match std::env::var("SILO_CANVAS_HOME") {
        Ok(v) if !v.trim().is_empty() => PathBuf::from(v),
        _ => crate::paths::data_dir(),
    }
}

impl CanvasManager {
    /* ---------- 类型注册表 ---------- */

    pub fn types(&self) -> Vec<CanvasType> {
        let mut list = preset_types();
        list.extend(self.custom_types());
        list
    }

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
                                name: leak(name),
                                description: leak(o.get("description").and_then(|v| v.as_str()).unwrap_or("")),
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

    fn type_def(&self, id: &str) -> Option<CanvasType> {
        self.types().into_iter().find(|t| t.id == id)
    }

    /* ---------- 会话状态 ---------- */

    fn load(&self, session: &str) -> SessionCanvases {
        if let Some(st) = self.inner.lock().unwrap().sessions.get(session) {
            return st.clone();
        }
        let mut st = std::fs::read_to_string(self.session_file(session))
            .ok()
            .and_then(|t| serde_json::from_str::<SessionCanvases>(&t).ok())
            .unwrap_or_default();
        st.layout.normalize();
        self.inner.lock().unwrap().sessions.insert(session.to_string(), st.clone());
        st
    }

    fn store(&self, session: &str, mut st: SessionCanvases) {
        st.layout.normalize();
        let _ = std::fs::create_dir_all(self.canvases_dir());
        if let Ok(text) = serde_json::to_string_pretty(&st) {
            let _ = std::fs::write(self.session_file(session), text);
        }
        self.inner.lock().unwrap().sessions.insert(session.to_string(), st);
    }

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

    pub fn instance(&self, session: &str, id: &str) -> Option<(SessionCanvases, CanvasInstance)> {
        let st = self.load(session);
        st.find(id).cloned().map(|c| (st, c))
    }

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
        let slot = params
            .get("placement")
            .and_then(|p| p.get("slot"))
            .and_then(|v| v.as_str())
            .map(|s| match s {
                "bottom" => Slot::Bottom,
                "float" => Slot::Float,
                "max" => Slot::Max,
                _ => Slot::Right,
            })
            .unwrap_or_else(|| match type_id {
                "terminal" => Slot::Bottom,
                "form" => Slot::Float,
                _ => Slot::Right,
            });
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
        let id = format!("cv_{}", crate::util::hex_id(3));
        let order = st.instances.len() as u32;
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
            Slot::Right | Slot::Float | Slot::Max => st.layout.right.push(id.clone()),
        }
        if st.layout.mode == LayoutMode::Single {
            st.layout.mode = LayoutMode::SplitRight;
        }
        st.layout.active = Some(id.clone());
        self.store(session, st.clone());
        crate::hub::emit(
            "canvas-event",
            json!({
                "type": "canvas-open",
                "sessionId": session,
                "canvas": public_instance(&inst),
                "layout": st.layout,
            }),
        );
        Ok(json!({
            "canvasId": id,
            "canvas": public_instance(&inst),
            "layout": st.layout,
            "ops": t.ops.iter().map(|o| json!({
                "name": o.name,
                "description": o.description,
                "risk": o.risk,
            })).collect::<Vec<_>>(),
        }))
    }

    fn type_names(&self) -> String {
        self.types().iter().map(|t| t.id.clone()).collect::<Vec<_>>().join(" / ")
    }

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

    pub fn drain_events(&self, session: &str) -> Vec<String> {
        let mut m = self.inner.lock().unwrap();
        m.events.remove(session).unwrap_or_default()
    }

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

    pub fn settle(&self, req_id: &str, result: Value) -> bool {
        let tx = self.inner.lock().unwrap().pending.remove(req_id);
        match tx {
            Some(tx) => tx.send(result).is_ok(),
            None => false,
        }
    }

    /* ---------- 句柄路由 ---------- */

    pub async fn operate(
        &self,
        session: &str,
        canvas_id: &str,
        op_name: &str,
        args: &Value,
        ctx: &OpCtx<'_>,
    ) -> Result<Value, String> {
        let (st, inst) = self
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
                ty.ops.iter().map(|o| o.name).collect::<Vec<_>>().join(" / ")
            ));
        }
        let def = ty.ops.iter().find(|o| o.name == op_name);

        let mut state = inst.state.clone();
        if !state.is_object() {
            state = json!({});
        }

        let (data, ui) = match def.map(|d| d.executor).unwrap_or(Executor::Backend) {
            Executor::Backend => self
                .run_backend(session, &inst, op_name, args, &mut state, ctx)
                .await?,
            Executor::Frontend => {
                let res = self
                    .request_frontend(session, canvas_id, op_name, args, FRONTEND_TIMEOUT)
                    .await?;
                if let Some(s) = res.get("state") {
                    state = s.clone();
                }
                (res.get("data").cloned().unwrap_or(Value::Null), res.get("ui").cloned())
            }
            Executor::Custom => {
                let res = self
                    .request_frontend(session, canvas_id, op_name, args, CUSTOM_TIMEOUT)
                    .await?;
                if let Some(s) = res.get("state") {
                    state = s.clone();
                }
                (res.get("data").cloned().unwrap_or(Value::Null), res.get("ui").cloned())
            }
        };

        let _ = st;
        let updated = self.set_state(session, canvas_id, state)?;
        Ok(json!({
            "ok": true,
            "canvasId": canvas_id,
            "op": op_name,
            "risk": def.map(|d| d.risk).unwrap_or(crate::agent::policy::RISK_READ),
            "rev": updated["rev"],
            "data": data,
            "state": updated["state"],
            "ui": ui.unwrap_or_else(|| json!({})),
        }))
    }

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
                if !ctx.web_search {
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
            _ => Err(format!("{} 的 {}", inst.type_id, op_name)),
        }
    }

    /* ---------- 自定义类型 ---------- */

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

    pub fn remove_type(&self, type_id: &str) -> Result<Value, String> {
        if preset_types().iter().any(|t| t.id == type_id) {
            return Err(format!("{} 是内置类型，不能删除", type_id));
        }
        let dir = self.types_dir().join(type_id);
        if !dir.is_dir() {
            return Err(format!("找不到自定义类型 {}", type_id));
        }
        // 先关闭所有会话里该类型的实例
        let sessions: Vec<String> = self.inner.lock().unwrap().sessions.keys().cloned().collect();
        for s in sessions {
            let mut st = self.load(&s);
            let ids: Vec<String> = st
                .instances
                .iter()
                .filter(|c| c.type_id == type_id)
                .map(|c| c.id.clone())
                .collect();
            for id in ids {
                let _ = self.close(&s, &id);
            }
            st = self.load(&s);
            let _ = self.store(&s, st);
        }
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        crate::hub::emit("canvas-event", json!({ "type": "canvas-types", "types": self.type_names() }));
        Ok(json!({ "removed": type_id }))
    }
}

fn public_instance(c: &CanvasInstance) -> Value {
    json!({
        "id": c.id,
        "type": c.type_id,
        "title": c.title,
        "slot": c.slot,
        "order": c.order,
        "rev": c.rev,
        "state": c.state,
    })
}

fn valid_type_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars().next().map(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).unwrap_or(false)
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn valid_file_name(s: &str) -> bool {
    !s.is_empty()
        && !s.contains("..")
        && !s.contains('/')
        && !s.contains('\\')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn valid_op_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars().next().map(|c| c.is_ascii_alphabetic() || c == '_').unwrap_or(false)
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 让自定义类型 op 名以 `&'static str` 形式存活（类型定义只在进程内使用）
fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

/* ---------------- 工具 ---------------- */

pub struct OpCtx<'a> {
    pub workspace: &'a str,
    pub web_search: bool,
    pub results: u32,
    pub pages: u32,
    pub cancel: &'a Cancel,
}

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
                    "properties": {
                        "slot": { "type": "string", "enum": ["right", "bottom", "float", "max"] },
                        "mode": { "type": "string", "enum": ["tab", "stack"] }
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

fn text(args: &Value, key: &str) -> String {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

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

    fn fresh() -> (CanvasManager, String) {
        let home = std::env::temp_dir().join(format!("silo-canvas-home-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&home).unwrap();
        (CanvasManager::with_home(home), format!("sess-{}", crate::util::hex_id(6)))
    }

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

    #[test]
    fn layout_ratio_is_clamped() {
        let (m, sess) = fresh();
        m.open(&sess, "doc", "", &json!({})).unwrap();
        let v = m.set_layout(&sess, &json!({ "ratio": 9.0, "mode": "split-bottom" })).unwrap();
        let ratio = v["layout"]["ratio"].as_f64().unwrap();
        assert!((ratio - 0.8).abs() < 1e-6, "比例应夹到 0.8，实际 {}", ratio);
        assert_eq!(v["layout"]["mode"], json!("split-bottom"));
    }

    #[test]
    fn tool_execute_roundtrip() {
        let _ = fresh();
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
        let _ = std::fs::remove_file(
            crate::paths::data_dir()
                .join("canvases")
                .join(format!("{}.json", sess)),
        );
    }
}
