use serde_json::{json, Value};

use crate::cancel::Cancel;
use crate::config::Config;
use crate::provider::{request_json, PErr};

use super::state::append_log;

pub const FAST_MODEL: &str = "deepseek-flash";

/// 辅助任务（检索规划 / 标题）用快速模型，避免 reasoner 拖慢或输出非 JSON
pub fn helper_model(cfg: &Config) -> String {
    if cfg.model == "deepseek-reasoner" {
        FAST_MODEL.to_string()
    } else {
        cfg.model.clone()
    }
}

pub const PREPARE_PROMPT: &str = "【准备阶段】
你在正式回答前先做准备工作，最终答复会在下一阶段展示给用户。
需要最新信息、事实核验或外部资料时，调用 web_search；需要深入阅读某个页面时，调用 fetch_page。
可以多轮检索和思考，并自行判断资料是否足够；资料足够后直接给出最终答复，不要在答复里复述工具调用细节。
当前是轻任务流程：没有终端与文件工具。不要声称已经点击、输入、打开或修改了本机任何东西；需要改动本机时告知用户先提出具体任务。";

pub const ANSWER_PROMPT: &str = "【回答阶段】
准备结束。请基于以上思考与工具结果，直接给用户最终答复。
不要提及准备阶段、内部思考或工具调用；引用联网资料时在句末标注 [编号]。";

pub fn prepare_prompt() -> &'static str {
    PREPARE_PROMPT
}

pub fn answer_prompt() -> &'static str {
    ANSWER_PROMPT
}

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

pub fn build_system_prompt(cfg: &Config) -> String {
    let today = crate::util::today_zh();
    vec![cfg.system_prompt.trim().to_string(), format!("当前日期：{}。", today)]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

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

/// 让模型把问题改写成 1–3 条检索词；失败时退回原问题前 60 字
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

    let payload = json!({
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

    let fallback: String = last_user
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect();
    if fallback.trim().is_empty() {
        Ok(Vec::new())
    } else {
        Ok(vec![fallback])
    }
}

fn extract_json_object(text: &str) -> Option<Value> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Value>(&text[start..=end]).ok()
}

/// 轻任务跑完后记一笔审计
pub fn log_light_run(session_id: &str, task: &str, web_search: bool) {
    append_log(
        session_id,
        &json!({
            "kind": "light-run",
            "task": task.chars().take(4000).collect::<String>(),
            "webSearch": web_search,
        }),
    );
}
