//! 系统提示词与开工前的工具规划。
//!
//! 两部分职责：
//! - 提示词：`build_system_prompt` 把用户自定义 system 提示与当前日期拼起来；
//!   `PREPARE_PROMPT` / `ANSWER_PROMPT` 是旧版两阶段路径的固定片段；
//! - 工具规划：`plan_tools` 在任务开工前做一次低温 JSON 调用，决定本次开放哪些
//!   能力工具（canvas / terminal）、是否需要 todo；结果存进 `ToolPlan` 随会话
//!   保存，续跑时复用，不重复问模型。
//!
//! 辅助调用（工具规划、检索词生成）统一用 `helper_model`：reasoner 换成快的
//! flash 模型，避免拖慢主流程或输出非 JSON。所有解析失败都有兜底——规划失败
//! 按全量可用工具执行，不让一次辅助调用阻断任务。

use serde_json::{json, Value};

use crate::cancel::Cancel;
use crate::config::Config;
use crate::provider::{request_json, PErr};
use crate::util::extract_json_object;

use super::state::append_log;

/// 辅助任务的快速模型；仅主模型是 reasoner 时替换，其余模型原样沿用。
pub const FAST_MODEL: &str = "deepseek-flash";

/// 辅助任务（工具规划 / 澄清 / 检索词 / 标题）用快速模型，
/// 避免 reasoner 拖慢流程或输出非 JSON。
pub fn helper_model(cfg: &Config) -> String {
    if cfg.model == "deepseek-reasoner" {
        FAST_MODEL.to_string()
    } else {
        cfg.model.clone()
    }
}

/// 旧版两阶段路径的「准备阶段」提示：允许调用 web_search / fetch_page，
/// 并明确告知模型当前不支持原生工具调用，避免它谎称操作了本机。
pub const PREPARE_PROMPT: &str = "【准备阶段】
你在正式回答前先做准备工作，最终答复会在下一阶段展示给用户。
需要最新信息、事实核验或外部资料时，调用 web_search；需要深入阅读某个页面时，调用 fetch_page。
可以多轮检索和思考，并自行判断资料是否足够；资料足够后直接给出最终答复，不要在答复里复述工具调用细节。
当前模型不支持原生工具调用，本机操作工具未开放；不要声称已经点击、输入、打开或修改了本机任何东西。";

/// 「回答阶段」提示：基于准备阶段的思考与工具结果直接给出最终答复，
/// 不提及内部过程，引用联网资料时在句末标注来源编号。
pub const ANSWER_PROMPT: &str = "【回答阶段】
准备结束。请基于以上思考与工具结果，直接给用户最终答复。
不要提及准备阶段、内部思考或工具调用；引用联网资料时在句末标注 [编号]。";

/// 返回准备阶段提示词的静态引用，供 `engine` 拼消息时使用。
pub fn prepare_prompt() -> &'static str {
    PREPARE_PROMPT
}

/// 返回回答阶段提示词的静态引用。
pub fn answer_prompt() -> &'static str {
    ANSWER_PROMPT
}

/// `web_search` 的 function-calling schema（旧版检索路径与浏览器画布共用）。
/// 只声明必填 `query`；结果格式（编号/摘要/正文摘录）由执行端负责。
pub fn web_search_tool() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "web_search",
            "description": "联网搜索。返回带编号的来源、摘要与正文摘录；需要最新信息、事实核验或外部资料时使用。",
            "parameters": {
                "type": "object",
                "properties": { "query": { "type": "string", "description": "搜索引擎查询词，尽量具体" } },
                "required": ["query"]
            }
        }
    })
}

/* ---------------- 开工前的工具规划 ---------------- */

/// 开工前由模型挑选本次任务需要的工具；结果随 session 保存，续跑时复用。
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolPlan {
    /// 能力工具：canvas / terminal
    pub tools: Vec<String>,
    /// 是否需要 todo 计划
    pub todo: bool,
    /// 选择理由（展示给用户，最长 200 字符）
    pub reason: String,
    /// 规划时间，毫秒时间戳；0 表示未记录，调用方会补
    pub at: u64,
}

impl ToolPlan {
    /// 本次规划是否包含某个能力工具（只看 `tools`，不含 todo）。
    pub fn has(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t == name)
    }
}

/// 旧会话里的工具名映射到新目录（web_search/fetch_page/log_read → canvas）。
/// 旧版检索工具已并入 canvas 的 browser 画布，未知名字返回 None 后被丢弃。
fn map_legacy_tool(name: &str) -> Option<&'static str> {
    match name {
        "canvas" => Some("canvas"),
        "terminal" => Some("terminal"),
        "web_search" | "fetch_page" | "log_read" => Some("canvas"),
        _ => None,
    }
}

/// 配置允许开放的完整工具集合（不含 todo，它由 `todo` 开关决定）。
/// canvas 始终在列，所以返回值至少有一项。
pub fn allowed_capability_tools(terminal_enabled: bool) -> Vec<&'static str> {
    let mut v = vec!["canvas"];
    if terminal_enabled {
        v.push("terminal");
    }
    v
}

/// 把可用工具列表渲染成给规划模型看的目录文本（一行一个工具）。
fn tool_catalog_text(allowed: &[&str]) -> String {
    let describe = |name: &str| match name {
        "canvas" => "canvas：打开/操作可见画布（files/browser/progress/terminal/diff/doc/form），让用户看到文件、网页、进度或问题",
        "terminal" => "terminal：终端会话，读写文件、跑命令、跑测试、后台服务与交互输入（写操作需人工审批）",
        _ => "",
    };
    allowed
        .iter()
        .map(|n| format!("- {}", describe(n)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 只保留配置允许、且去重后的工具名；旧名按映射表转换，未知工具一律丢弃。
///
/// `raw` 不是对象时返回默认空规划（不报错）；`todo` 缺省为 false，`reason`
/// 截到 200 字符，`at` 缺省 0。结果顺序跟随模型输出，便于审计模型的选择。
pub fn normalize_tool_plan(
    raw: Option<&Value>,
    terminal_enabled: bool,
) -> ToolPlan {
    let allowed = allowed_capability_tools(terminal_enabled);
    let mut plan = ToolPlan::default();
    if let Some(Value::Object(o)) = raw {
        if let Some(arr) = o.get("tools").and_then(|v| v.as_array()) {
            for t in arr {
                if let Some(s) = t.as_str() {
                    if let Some(mapped) = map_legacy_tool(s) {
                        if allowed.contains(&mapped) && !plan.tools.iter().any(|x| x == mapped) {
                            plan.tools.push(mapped.to_string());
                        }
                    }
                }
            }
        }
        plan.todo = o.get("todo").and_then(|v| v.as_bool()).unwrap_or(false);
        plan.reason = o
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .chars()
            .take(200)
            .collect();
        plan.at = o.get("at").and_then(|v| v.as_u64()).unwrap_or(0);
    }
    plan
}

/// 规划失败时的兜底：开放当前可用的全部工具，并默认开启 todo。
/// `at` 取当前时间，`reason` 写成可读的中文说明，前端会显示在状态行。
pub fn fallback_tool_plan(terminal_enabled: bool) -> ToolPlan {
    ToolPlan {
        tools: allowed_capability_tools(terminal_enabled)
            .iter()
            .map(|s| s.to_string())
            .collect(),
        todo: true,
        reason: "工具规划失败，按全量可用工具执行".to_string(),
        at: crate::util::now_ms(),
    }
}

/// 开工前的一次低温调用：返回本次要开放的工具与是否需要 todo。
///
/// 输入：配置、最近最多 6 条历史（各截 600 字符）；输出 `ToolPlan`。
/// 只有网络错误/取消才返回 Err；模型输出不是合法 JSON 时用
/// `fallback_tool_plan` 全量开放，不让一次辅助调用阻断主任务。
/// 副作用：一次 HTTP 请求，不写盘（调用方负责持久化）。
pub async fn plan_tools(
    cfg: &Config,
    history: &[Value],
    cancel: &Cancel,
) -> Result<ToolPlan, PErr> {
    let allowed = allowed_capability_tools(cfg.terminal_enabled);
    let start = history.len().saturating_sub(6);
    let recent = history[start..]
        .iter()
        .map(|m| {
            let role = if m.get("role").and_then(|v| v.as_str()) == Some("user") { "用户" } else { "助手" };
            let content: String = m.get("content").and_then(|v| v.as_str()).unwrap_or("").chars().take(600).collect();
            format!("{}：{}", role, content)
        })
        .collect::<Vec<_>>()
        .join("\n");

    let system = format!(
        "你是工具规划器。用户马上要开始一次任务，你只负责判断这次需要开放哪些工具、是否需要 todo 计划。\n\
可用工具：\n{}\n\n\
 todo=true 时附带 todo 工具（建立多步计划、维护状态文档）。\n\
只输出一个 JSON 对象，不要 Markdown、不要解释：{{\"tools\":[\"...\"],\"todo\":true,\"reason\":\"不超过 40 字\"}}\n\
规则：\n\
- 只选这次任务真正需要的工具；纯闲聊、知识问答可以不选任何工具。\n\
- 需要让用户看到结果、对比文件、展示进度、收集选择时选 canvas。\n\
- 需要查看或修改本机文件、运行命令、跑测试时选 terminal。\n\
- 预计 3 步以上、或需要跟踪多个子任务时 todo=true；一步就能答完的 todo=false。\n\
- tools 只能从上面列出的名字里选。",
        tool_catalog_text(&allowed)
    );

    let mut payload = json!({
        "model": helper_model(cfg),
        "stream": false,
        "temperature": 0,
        "max_tokens": 300,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": recent },
        ],
    });
    cfg.apply_thinking(&mut payload);

    let res = request_json(cfg, &payload, cancel, 30_000).await?;
    let text = crate::provider::message_content(&res);
    let mut plan = match extract_json_object(&text) {
        Some(obj) => normalize_tool_plan(Some(&obj), cfg.terminal_enabled),
        None => fallback_tool_plan(cfg.terminal_enabled),
    };
    if plan.at == 0 {
        plan.at = crate::util::now_ms();
    }
    if plan.reason.is_empty() {
        plan.reason = if plan.tools.is_empty() && !plan.todo {
            "直接作答，不需要工具".to_string()
        } else {
            "由模型按任务选择".to_string()
        };
    }
    Ok(plan)
}

/// `fetch_page` 的 function-calling schema（旧版检索路径）：读取指定网页正文。
pub fn fetch_page_tool() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "fetch_page",
            "description": "读取指定网页的正文，用于深入阅读 web_search 返回的来源。",
            "parameters": {
                "type": "object",
                "properties": { "url": { "type": "string", "description": "要读取的网页地址（http/https）" } },
                "required": ["url"]
            }
        }
    })
}

/// 拼系统提示词：用户自定义 system 提示（去首尾空白）+「当前日期：…」。
/// 任一段为空则跳过；两段都空时返回空串，由调用方决定是否接受。
pub fn build_system_prompt(cfg: &Config) -> String {
    let today = crate::util::today_zh();
    vec![cfg.system_prompt.trim().to_string(), format!("当前日期：{}。", today)]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 给工具调用生成界面上的标题：搜索显示关键词（截 80 字符），读页显示域名，
/// 其余用工具名。只读 `args`，不校验参数合法性。
pub fn tool_title(name: &str, args: &Value) -> String {
    if name == "web_search" {
        let q: String = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .chars()
            .take(80)
            .collect();
        return format!("联网搜索：{}", if q.is_empty() { "…".into() } else { q });
    }
    if name == "fetch_page" {
        let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let host = crate::search::host_of(url);
        let shown = if host.is_empty() { url } else { host.as_str() };
        return format!("读取网页：{}", if shown.is_empty() { "…".into() } else { shown.to_string() });
    }
    format!("工具：{}", if name.is_empty() { "未知" } else { name })
}

/// 让模型把问题改写成 1–3 条检索词；失败时退回原问题前 60 字。
///
/// 输入最近 4 条历史（各截 300 字符），低温、只输出 JSON。
/// 模型给的查询词会 trim、丢弃空串并最多取 3 条；解析失败或取消以外的请求
/// 错误都不报错，直接走兜底。取消错误原样上抛，让上层结束整个任务。
pub async fn plan_queries(cfg: &Config, history: &[Value], cancel: &Cancel) -> Result<Vec<String>, PErr> {
    let start = history.len().saturating_sub(4);
    let recent = history[start..]
        .iter()
        .map(|m| {
            let role = if m.get("role").and_then(|v| v.as_str()) == Some("user") { "用户" } else { "助手" };
            let content: String = m.get("content").and_then(|v| v.as_str()).unwrap_or("").chars().take(300).collect();
            format!("{}：{}", role, content)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let last_user = history
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let mut payload = json!({
        "model": helper_model(cfg),
        "stream": false,
        "temperature": 0,
        "max_tokens": 220,
        "messages": [
            {
                "role": "system",
                "content": "你是搜索关键词生成器。根据对话最后一条用户消息，生成 1-3 条最适合搜索引擎的查询词：中文优先，关键词具体（含主体、时间、限定词），不要整句复制，不要解释。只输出 JSON，格式：{\"queries\":[\"...\",\"...\"]}"
            },
            { "role": "user", "content": format!("对话上下文：\n{}\n\n请为最后一条用户消息生成查询词。", recent) }
        ]
    });
    cfg.apply_thinking(&mut payload);

    match request_json(cfg, &payload, cancel, 30000).await {
        Ok(json) => {
            let text = crate::provider::message_content(&json);
            if let Some(obj) = extract_json_object(&text) {
                let mut qs: Vec<String> = obj
                    .get("queries")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|q| q.as_str())
                            .map(|q| q.trim().to_string())
                            .filter(|q| !q.is_empty())
                            .take(3)
                            .collect()
                    })
                    .unwrap_or_default();
                if !qs.is_empty() {
                    qs.truncate(3);
                    return Ok(qs);
                }
            }
        }
        Err(e) => {
            if e.is_cancelled() {
                return Err(e);
            }
        }
    }

    let fallback = crate::util::squeeze_trunc(&last_user, 60);
    if fallback.trim().is_empty() {
        Ok(Vec::new())
    } else {
        Ok(vec![fallback])
    }
}

/// 不支持原生工具调用的模型跑完后记一笔审计：任务正文（最多 4000 字）与
/// 是否联网。写入失败返回 ()，不影响调用方。
pub fn log_direct_run(session_id: &str, task: &str, web_search: bool) {
    append_log(
        session_id,
        &json!({
            "kind": "direct-run",
            "task": task.chars().take(4000).collect::<String>(),
            "webSearch": web_search,
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 防回归：未知名丢弃、旧名映射到新目录、重复项去重；
    /// terminal 关闭时只能留下 canvas，否则会把没配置的工具暴露给模型。
    #[test]
    fn tool_plan_filters_unknown_and_maps_legacy_names() {
        let raw = json!({
            "tools": ["terminal", "magic", "web_search", "terminal", "log_read"],
            "todo": true,
            "reason": "要跑命令",
        });
        let plan = normalize_tool_plan(Some(&raw), true);
        assert_eq!(plan.tools, vec!["terminal", "canvas"], "log_read 应映射到 canvas");
        assert!(plan.todo);

        let plan = normalize_tool_plan(Some(&raw), false);
        assert_eq!(plan.tools, vec!["canvas"], "terminal 关闭时只保留 canvas");
    }

    /// 非对象输入不得 panic，应产出空规划（后续由调用方走兜底）。
    #[test]
    fn tool_plan_from_garbage_is_empty() {
        let plan = normalize_tool_plan(Some(&json!("not an object")), true);
        assert!(plan.tools.is_empty());
        assert!(!plan.todo);
    }

    /// 兜底规划必须开放全部可用工具且 todo 默认开，确保规划失败不降低能力。
    #[test]
    fn fallback_plan_opens_available_tools() {
        let plan = fallback_tool_plan(true);
        assert!(plan.has("terminal"));
        assert!(plan.has("canvas"));
        assert!(plan.todo);
        let none = fallback_tool_plan(false);
        assert_eq!(none.tools, vec!["canvas"]);
        assert!(none.todo);
    }
}
