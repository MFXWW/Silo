use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Map, Value};

use crate::cancel::Cancel;
use crate::config::Config;
use crate::provider::{self, PErr};
use crate::search;
use crate::store;
use crate::util::{chunks_of, now_ms};

use super::events::t;
use super::prompt::{
    answer_prompt, build_system_prompt, fetch_page_tool, helper_model, plan_queries, prepare_prompt,
    tool_title, web_search_tool,
};
use super::tools::{registry::Registry, Outcome};

const MAX_PREPARE_ROUNDS: usize = 5;
const MAX_IMAGES: usize = 6;
const MAX_IMAGE_CHARS: usize = 4 * 1024 * 1024;

pub type Emit<'a> = super::Emit<'a>;

/* ---------------- 消息与图片 ---------------- */

/// 只接受内嵌的 base64 图片，禁止 http(s) 外链
fn sanitize_image(value: &str) -> Option<String> {
    let v = value.trim();
    if v.chars().count() > MAX_IMAGE_CHARS {
        return None;
    }
    let lower = v.to_lowercase();
    for prefix in ["data:image/png;base64,", "data:image/jpeg;base64,", "data:image/jpg;base64,", "data:image/webp;base64,", "data:image/gif;base64,"] {
        if lower.starts_with(prefix) {
            return Some(v.to_string());
        }
    }
    None
}

/// 图片引用可以是内嵌 data URL，也可以是磁盘上的文件 id
fn resolve_image_ref(value: &str) -> String {
    if let Some(inline) = sanitize_image(value) {
        return inline;
    }
    store::read_image_data_url(value.trim())
}

/// 把带图片的消息转换成 OpenAI 兼容的多模态 content 数组
fn to_api_message(m: &Value) -> Value {
    let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("user");
    let content = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
    let images: Vec<&str> = m
        .get("images")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|i| i.as_str()).collect())
        .unwrap_or_default();
    if images.is_empty() {
        return json!({ "role": role, "content": content });
    }
    let mut parts: Vec<Value> = Vec::new();
    if !content.is_empty() {
        parts.push(json!({ "type": "text", "text": content }));
    }
    for url in images {
        parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
    }
    json!({ "role": role, "content": parts })
}

fn parse_tool_args(raw: &str) -> Value {
    if raw.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!({}))
}

pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
    pub raw: String,
}

pub struct RoundResult {
    pub content: String,
    #[allow(dead_code)]
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Value>,
}

/* ---------------- 单轮补全 ---------------- */

pub(crate) async fn run_round<F1, F2>(
    cfg: &Config,
    payload: &Value,
    cancel: &Cancel,
    on_reasoning: &mut F1,
    on_content: &mut F2,
) -> Result<RoundResult, PErr>
where
    F1: FnMut(&str),
    F2: FnMut(&str),
{
    let mut content_parts: Vec<String> = Vec::new();
    let mut reasoning_parts: Vec<String> = Vec::new();
    let mut slots: Vec<(String, String, String)> = Vec::new();
    let mut usage: Option<Value> = None;

    {
        let mut handler = |evt: &Value| {
            let delta = evt
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("delta"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            if let Some(r) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
                reasoning_parts.push(r.to_string());
                on_reasoning(r);
            }
            if let Some(c) = delta.get("content").and_then(|v| v.as_str()) {
                content_parts.push(c.to_string());
                on_content(c);
            }
            if let Some(calls) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                for part in calls {
                    let index = part
                        .get("index")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as usize)
                        .unwrap_or(slots.len());
                    while slots.len() <= index {
                        slots.push((String::new(), String::new(), String::new()));
                    }
                    let slot = &mut slots[index];
                    if let Some(id) = part.get("id").and_then(|v| v.as_str()) {
                        slot.0 = id.to_string();
                    }
                    if let Some(f) = part.get("function") {
                        if let Some(name) = f.get("name").and_then(|v| v.as_str()) {
                            slot.1 = name.to_string();
                        }
                        if let Some(a) = f.get("arguments").and_then(|v| v.as_str()) {
                            slot.2.push_str(a);
                        } else if let Some(a) = f.get("arguments") {
                            if a.is_object() {
                                slot.2 = a.to_string();
                            }
                        }
                    }
                }
            }
            if let Some(u) = evt.get("usage") {
                if !u.is_null() {
                    usage = Some(u.clone());
                }
            }
        };
        provider::stream_completion(cfg, payload, cancel, &mut handler).await?;
    }

    let tool_calls = slots
        .into_iter()
        .filter(|(_, name, _)| !name.is_empty())
        .enumerate()
        .map(|(i, (id, name, raw))| ToolCall {
            id: if id.is_empty() {
                format!("call_{}_{}", now_ms(), i)
            } else {
                id
            },
            name,
            args: parse_tool_args(&raw),
            raw,
        })
        .collect();

    Ok(RoundResult {
        content: content_parts.join(""),
        reasoning: reasoning_parts.join(""),
        tool_calls,
        usage,
    })
}

/* ---------------- 来源与检索上下文 ---------------- */

/// 合并来源并按全局顺序重新编号
fn merge_source_refs(all: &mut Vec<Value>, incoming: &[Value]) -> Vec<Value> {
    let mut added = Vec::new();
    for src in incoming {
        let url = match src.get("url").and_then(|v| v.as_str()) {
            Some(u) if !u.is_empty() => u.to_string(),
            _ => continue,
        };
        if let Some(exist) = all.iter_mut().find(|s| s.get("url").and_then(|v| v.as_str()) == Some(url.as_str())) {
            let has_text = exist.get("text").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false);
            if !has_text {
                if let Some(t) = src.get("text") {
                    exist["text"] = t.clone();
                }
            }
            continue;
        }
        let mut item = src.clone();
        item["id"] = json!(all.len() + 1);
        all.push(item.clone());
        added.push(item);
    }
    added
}

fn build_search_context(label: &str, added: &[Value]) -> String {
    if added.is_empty() {
        return format!("【联网搜索】关键词：{}\n没有新的结果（与已有资料重复）。", label);
    }
    let stamp = crate::util::stamp_zh();
    let mut budget: i64 = 12000;
    let mut blocks = vec![format!("【联网搜索结果】关键词：{}；检索时间：{}", label, stamp)];
    for s in added {
        if budget <= 0 {
            break;
        }
        let mut block = format!(
            "\n[{}] {}\n链接：{}\n",
            s.get("id").and_then(|v| v.as_u64()).unwrap_or(0),
            s.get("title").and_then(|v| v.as_str()).unwrap_or(""),
            s.get("url").and_then(|v| v.as_str()).unwrap_or("")
        );
        if let Some(snippet) = s.get("snippet").and_then(|v| v.as_str()) {
            if !snippet.is_empty() {
                block.push_str(&format!("摘要：{}\n", snippet));
            }
        }
        if let Some(text) = s.get("text").and_then(|v| v.as_str()) {
            let room = budget.clamp(0, 4000) as usize;
            let excerpt: String = text.chars().take(room).collect();
            block.push_str(&format!("正文摘录：{}\n", excerpt));
            budget -= excerpt.chars().count() as i64;
        }
        budget -= 150;
        blocks.push(block);
    }
    blocks.push("\n引用以上资料时请在句末标注对应编号，如 [1][2]。".into());
    blocks.join("")
}

/* ---------------- 工具执行 ---------------- */

async fn execute_tool(
    call: &ToolCall,
    cfg: &Config,
    cancel: &Cancel,
    all_sources: &mut Vec<Value>,
    emit: Emit<'_>,
    step_id: &str,
) -> Outcome {
    let registry = Registry::empty();
    if let Some(tool) = registry.get(&call.name) {
        if super::policy::requires_approval(&tool.risk) {
            emit(json!({
                "type": t::APPROVAL_REQUEST,
                "id": step_id,
                "name": tool.name,
                "risk": super::policy::risk_of(&tool.risk),
            }));
            return Outcome::err(
                "等待人工审批",
                "错误：该操作需要人工审批，本版本尚未提供审批界面。",
            );
        }
    }

    let args = &call.args;
    if call.name == "web_search" {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .or_else(|| args.get("q").and_then(|v| v.as_str()))
            .unwrap_or("")
            .trim()
            .to_string();
        if query.is_empty() {
            return Outcome::err("缺少搜索关键词", "错误：缺少 query 参数。");
        }
        let bundle = search::search_web(&[query.clone()], cfg.search_results, cfg.search_pages, cancel).await;
        if bundle.sources.is_empty() {
            return Outcome::err(
                "没有找到结果",
                format!("【联网搜索】关键词：{}\n没有找到结果。", query),
            );
        }
        let total = bundle.sources.len();
        let added = merge_source_refs(all_sources, &bundle.sources);
        let mut summary = format!("找到 {} 条来源", total);
        if added.len() < total {
            summary.push_str("（部分与已有资料重复）");
        }
        return Outcome {
            ok: true,
            summary,
            content: build_search_context(&query, &added),
            evidence: None,
            sources: Some(Value::Array(all_sources.clone())),
        };
    }

    if call.name == "fetch_page" {
        let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Outcome::err("URL 无效", "错误：需要 http/https 网页地址。");
        }
        let page = match search::page_text(&url, "https://cn.bing.com/", cancel, 12000).await {
            Ok(p) => p,
            Err(_) => return Outcome::err("没有可读取的正文", "错误：页面没有可读取的正文。"),
        };
        let text: String = page.text.chars().take(6000).collect();
        if text.is_empty() {
            return Outcome::err("没有可读取的正文", "错误：页面没有可读取的正文。");
        }
        let title = if page.title.is_empty() { search::host_of(&url) } else { page.title.clone() };
        return Outcome::new(
            true,
            format!("已读取 {} 字", text.chars().count()),
            format!("【网页内容】\n标题：{}\n链接：{}\n\n{}", title, url, text),
        );
    }

    Outcome::err("未知工具", format!("错误：未知工具 {}", call.name))
}

fn add_usage(usage: &mut Value, u: Option<&Value>) {
    let Some(u) = u else { return };
    for key in ["prompt_tokens", "completion_tokens", "total_tokens"] {
        let add = u.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0);
        let cur = usage.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0);
        usage[key] = json!(cur + add);
    }
}

fn estimate_tokens(messages: &[Value]) -> usize {
    let mut chars = 0usize;
    for m in messages {
        match m.get("content") {
            Some(Value::String(s)) => chars += s.chars().count(),
            Some(v) => chars += v.to_string().chars().count(),
            None => {}
        }
    }
    // 中文约 1.5 字/token，英文约 4 字符/token，取折中值
    (chars as f64 / 2.2).ceil() as usize
}

fn over_threshold(messages: &[Value], cfg: &Config) -> bool {
    let window = cfg.context_window.max(1) as f64;
    let percent = if cfg.compact_percent > 0.0 { cfg.compact_percent } else { 35.0 };
    estimate_tokens(messages) as f64 > window * percent / 100.0
}

/* ---------------- 上下文压缩（兜底，默认 35%） ---------------- */

async fn compact_extras(
    cfg: &Config,
    history: &[Value],
    extras: &[Value],
    cancel: &Cancel,
) -> Result<Vec<Value>, PErr> {
    let last_user = history
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let task: String = last_user.chars().take(2000).collect();

    let digest = extras
        .iter()
        .map(|m| {
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
            let content = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
            match role {
                "tool" => format!("工具结果：{}", content.chars().take(1500).collect::<String>()),
                "assistant" => format!("助手：{}", content.chars().take(800).collect::<String>()),
                _ => format!("说明：{}", content.chars().take(1200).collect::<String>()),
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    let payload = json!({
        "model": helper_model(cfg),
        "stream": false,
        "temperature": 0,
        "max_tokens": 900,
        "messages": [
            {
                "role": "system",
                "content": "把下面的执行记录压缩成给后续执行用的简报。只保留：已完成且已核实的事实、关键命令与输出摘要、产物路径、未验证的猜想、下一步。不要叙述过程，不要评价。"
            },
            {
                "role": "user",
                "content": format!("原始任务：\n{}\n\n执行记录：\n{}", task, digest.chars().take(24000).collect::<String>())
            }
        ]
    });

    let brief = match provider::request_json(cfg, &payload, cancel, 60000).await {
        Ok(j) => provider::message_content(&j).trim().to_string(),
        Err(e) if e.is_cancelled() => return Err(e),
        Err(_) => String::new(),
    };
    if brief.is_empty() {
        return Ok(extras.to_vec());
    }
    Ok(vec![json!({ "role": "system", "content": format!("【压缩后的执行简报】\n{}", brief) })])
}

/* ---------------- 主流程 ---------------- */

fn emit_step(emit: Emit<'_>, step: &Value) {
    emit(json!({ "type": t::STEP, "step": step }));
}

fn make_step(emit: Emit<'_>, seq: &AtomicUsize, kind: &str, extra: Map<String, Value>) -> Value {
    let n = seq.fetch_add(1, Ordering::Relaxed) + 1;
    let mut s = Map::new();
    s.insert("id".into(), json!(format!("st{}", n)));
    s.insert("kind".into(), json!(kind));
    s.insert("state".into(), json!("running"));
    for (k, v) in extra {
        s.insert(k, v);
    }
    let v = Value::Object(s);
    emit_step(emit, &v);
    v
}

fn update_step(emit: Emit<'_>, step: &mut Value, patch: Value) {
    if let (Value::Object(s), Value::Object(p)) = (&mut *step, patch) {
        for (k, v) in p {
            s.insert(k, v);
        }
    }
    emit_step(emit, step);
}

async fn flush_answer(emit: Emit<'_>, cancel: &Cancel, text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    emit(json!({ "type": t::PHASE, "phase": "answer" }));
    emit(json!({ "type": t::STATUS, "text": "" }));
    let total = text.chars().count();
    for chunk in chunks_of(text, 160) {
        if cancel.is_cancelled() {
            break;
        }
        emit(json!({ "type": t::DELTA, "text": chunk }));
        if total > 400 {
            tokio::time::sleep(std::time::Duration::from_millis(6)).await;
        }
    }
    true
}

pub async fn run_agent(
    cfg: &Config,
    history: &[Value],
    web_search: bool,
    cancel: &Cancel,
    emit: Emit<'_>,
) -> Result<(), PErr> {
    let has_images = history.iter().any(|m| {
        m.get("images")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false)
    });
    let model = if has_images && !cfg.vision_model.is_empty() {
        cfg.vision_model.clone()
    } else {
        cfg.model.clone()
    };
    let mut chat_cfg = cfg.clone();
    if has_images && !cfg.vision_base_url.is_empty() {
        chat_cfg.base_url = cfg.vision_base_url.clone();
    }

    let system = build_system_prompt(cfg);
    let mut base_messages: Vec<Value> = Vec::new();
    if !system.is_empty() {
        base_messages.push(json!({ "role": "system", "content": system }));
    }
    base_messages.extend(history.iter().map(to_api_message));

    let mut messages = base_messages.clone();
    let mut extras: Vec<Value> = Vec::new();
    let mut all_sources: Vec<Value> = Vec::new();
    let seq = AtomicUsize::new(0);

    let mut usage = json!({ "prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0 });

    emit(json!({ "type": t::MODEL, "model": model }));
    emit(json!({ "type": t::PHASE, "phase": "prepare" }));
    emit(json!({ "type": t::STATUS, "text": "准备中…" }));

    let supports_tools = !model.to_lowercase().contains("reasoner");
    let mut tools: Vec<Value> = if web_search && supports_tools {
        vec![web_search_tool(), fetch_page_tool()]
    } else {
        Vec::new()
    };
    let prep_at = if system.is_empty() { 0 } else { 1 };
    if !tools.is_empty() {
        messages.insert(prep_at, json!({ "role": "system", "content": prepare_prompt() }));
    }

    let mut answered = false;

    // 模型不支持工具调用时，用内置检索兜底
    macro_rules! builtin_search {
        () => {
            async {
                emit(json!({ "type": t::STATUS, "text": "分析搜索关键词…" }));
                let mut queries: Vec<String> = Vec::new();
                match plan_queries(cfg, history, cancel).await {
                    Ok(q) => queries = q,
                    Err(e) => {
                        if e.is_cancelled() {
                            return Err(e);
                        }
                    }
                }
                if queries.is_empty() {
                    return Ok(());
                }
                let label = queries.join(" · ");
                let step = make_step(
                    emit,
                    &seq,
                    "tool",
                    Map::from_iter([
                        ("name".to_string(), json!("web_search")),
                        ("title".to_string(), json!(format!("联网搜索：{}", label))),
                        ("args".to_string(), json!({ "query": label })),
                    ]),
                );
                match search::search_web(&queries, cfg.search_results, cfg.search_pages, cancel).await {
                    bundle => {
                        let added = merge_source_refs(&mut all_sources, &bundle.sources);
                        if !all_sources.is_empty() {
                            emit(json!({ "type": t::SOURCES, "sources": all_sources }));
                        }
                        let found = !bundle.sources.is_empty();
                        let mut step = step;
                        update_step(
                            emit,
                            &mut step,
                            json!({
                                "state": if found { "done" } else { "error" },
                                "ok": found,
                                "summary": if found { format!("找到 {} 条来源", bundle.sources.len()) } else { "没有找到结果".to_string() },
                            }),
                        );
                        let ctx = build_search_context(&label, &added);
                        let m = json!({ "role": "system", "content": ctx });
                        messages.push(m.clone());
                        extras.push(m);
                    }
                }
                Ok(())
            }
        };
    }

    if web_search && tools.is_empty() {
        let _: Result<(), PErr> = builtin_search!().await;
    }

    for _round in 1..=MAX_PREPARE_ROUNDS {
        let mut think = make_step(emit, &seq, "think", Map::from_iter([("text".to_string(), json!(""))]));
        let mut payload = json!({
            "model": model,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
            "temperature": cfg.temperature,
            "max_tokens": cfg.max_tokens,
        });
        if !tools.is_empty() {
            payload["tools"] = Value::Array(tools.clone());
            payload["tool_choice"] = json!("auto");
        }

        // 兜底压缩：只有估算上下文真的超过阈值才改写历史
        if !extras.is_empty() && over_threshold(&messages, cfg) {
            emit(json!({ "type": t::STATUS, "text": "上下文过长，压缩一次…" }));
            let next = compact_extras(cfg, history, &extras, cancel).await?;
            if next.len() != extras.len() || next.first() != extras.first() {
                messages = base_messages.clone();
                messages.extend(next.iter().cloned());
                extras = next;
                if !tools.is_empty() {
                    messages.insert(prep_at, json!({ "role": "system", "content": prepare_prompt() }));
                }
                emit(json!({ "type": t::STATUS, "text": "准备中…" }));
            }
        }

        let result = {
            let mut on_reasoning = |text: &str| {
                let cur = think.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let next = format!("{}{}", cur, text);
                think["text"] = json!(next);
                emit(json!({ "type": t::STEP_DELTA, "id": think.get("id").and_then(|v| v.as_str()).unwrap_or(""), "text": text }));
            };
            let mut on_content = |_text: &str| {};
            match run_round(&chat_cfg, &payload, cancel, &mut on_reasoning, &mut on_content).await {
                Ok(r) => r,
                Err(e) => {
                    let unsupported = !tools.is_empty()
                        && match &e {
                            PErr::Api(ae) => {
                                ae.status == 400
                                    || ae.message.to_lowercase().contains("tool")
                                    || ae.message.to_lowercase().contains("function")
                            }
                            _ => false,
                        };
                    if unsupported {
                        let cur = think.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let note = format!(
                            "{}{}（当前模型不支持工具调用，已切换为内置检索）",
                            cur,
                            if cur.is_empty() { "" } else { "\n\n" }
                        );
                        update_step(emit, &mut think, json!({ "state": "error", "text": note }));
                        tools.clear();
                        if let Some(pos) = messages.iter().position(|m| {
                            m.get("role").and_then(|v| v.as_str()) == Some("system")
                                && m.get("content").and_then(|v| v.as_str()) == Some(prepare_prompt())
                        }) {
                            messages.remove(pos);
                        }
                        if web_search {
                            builtin_search!().await?;
                        }
                        continue;
                    }
                    return Err(e);
                }
            }
        };

        add_usage(&mut usage, result.usage.as_ref());

        if !result.content.is_empty() && !result.tool_calls.is_empty() {
            // 与工具调用同一轮的正文属于过程性说明，归入思考段
            let cur = think.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let next = format!(
                "{}{}{}",
                cur,
                if cur.is_empty() { "" } else { "\n\n" },
                result.content
            );
            think["text"] = json!(next);
        }
        update_step(emit, &mut think, json!({ "state": "done" }));

        if result.tool_calls.is_empty() {
            if flush_answer(emit, cancel, &result.content).await {
                answered = true;
            }
            break;
        }

        let calls: Vec<Value> = result
            .tool_calls
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "type": "function",
                    "function": {
                        "name": c.name,
                        "arguments": if c.raw.is_empty() { c.args.to_string() } else { c.raw.clone() }
                    }
                })
            })
            .collect();
        let assistant = json!({
            "role": "assistant",
            "content": result.content,
            "tool_calls": calls,
        });
        messages.push(assistant.clone());
        extras.push(assistant);

        for call in &result.tool_calls {
            let step = make_step(
                emit,
                &seq,
                "tool",
                Map::from_iter([
                    ("name".to_string(), json!(call.name)),
                    ("title".to_string(), json!(tool_title(&call.name, &call.args))),
                    ("args".to_string(), call.args.clone()),
                ]),
            );
            let mut step = step;
            let out = execute_tool(
                call,
                cfg,
                cancel,
                &mut all_sources,
                emit,
                step.get("id").and_then(|v| v.as_str()).unwrap_or(""),
            )
            .await;
            if let Some(sources) = &out.sources {
                emit(json!({ "type": t::SOURCES, "sources": sources }));
            }
            update_step(
                emit,
                &mut step,
                json!({ "state": if out.ok { "done" } else { "error" }, "ok": out.ok, "summary": out.summary }),
            );
            let m = json!({ "role": "tool", "tool_call_id": call.id, "content": out.content });
            messages.push(m.clone());
            extras.push(m);
        }
    }

    if !answered {
        // 准备轮次用尽或最终轮没有正文：单独调用一次回答阶段
        let mut answer_messages = base_messages.clone();
        answer_messages.insert(prep_at, json!({ "role": "system", "content": answer_prompt() }));
        answer_messages.extend(extras.iter().cloned());

        let mut think = make_step(emit, &seq, "think", Map::from_iter([("text".to_string(), json!(""))]));
        emit(json!({ "type": t::STATUS, "text": "整理答案…" }));
        let mut switched = false;
        let payload = json!({
            "model": model,
            "messages": answer_messages,
            "stream": true,
            "stream_options": { "include_usage": true },
            "temperature": cfg.temperature,
            "max_tokens": cfg.max_tokens,
        });

        let result = {
            let mut on_reasoning = |text: &str| {
                let cur = think.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let next = format!("{}{}", cur, text);
                think["text"] = json!(next);
                emit(json!({ "type": t::STEP_DELTA, "id": think.get("id").and_then(|v| v.as_str()).unwrap_or(""), "text": text }));
            };
            let mut on_content = |text: &str| {
                if !switched {
                    switched = true;
                    emit(json!({ "type": t::PHASE, "phase": "answer" }));
                    emit(json!({ "type": t::STATUS, "text": "" }));
                }
                emit(json!({ "type": t::DELTA, "text": text }));
            };
            run_round(&chat_cfg, &payload, cancel, &mut on_reasoning, &mut on_content).await?
        };
        add_usage(&mut usage, result.usage.as_ref());
        if !switched {
            update_step(emit, &mut think, json!({ "state": "done" }));
            flush_answer(emit, cancel, &result.content).await;
        } else {
            update_step(emit, &mut think, json!({ "state": "done" }));
        }
    }

    emit(json!({ "type": t::USAGE, "usage": usage }));
    emit(json!({ "type": t::DONE }));
    Ok(())
}

/* ---------------- 对外入口 ---------------- */

/// 把界面传来的消息整理成引擎可用的历史
pub fn normalize_history(raw: &Value) -> Vec<Value> {
    let mut history = Vec::new();
    if let Some(list) = raw.as_array() {
        for m in list {
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role != "user" && role != "assistant" {
                continue;
            }
            let text = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let mut images: Vec<String> = Vec::new();
            if role == "user" {
                if let Some(arr) = m.get("images").and_then(|v| v.as_array()) {
                    for r in arr.iter().take(MAX_IMAGES) {
                        if let Some(s) = r.as_str() {
                            let resolved = resolve_image_ref(s);
                            if !resolved.is_empty() {
                                images.push(resolved);
                            }
                        }
                    }
                }
            }
            if text.trim().is_empty() && images.is_empty() {
                continue;
            }
            history.push(json!({ "role": role, "content": text, "images": images }));
        }
    }
    history
}

pub struct RunContext<'a> {
    pub cfg: Config,
    pub history: Value,
    pub web_search: bool,
    pub session_id: String,
    pub plan: Vec<Value>,
    pub progress: Value,
    pub mode: Option<String>,
    pub approve: Option<&'a crate::approval::Approver>,
}

/// 重任务的判据必须是可观测的（写入、多步、跨来源聚合、明确要求先规划）
fn is_heavy_task(text: &str, plan: &[Value]) -> bool {
    if !plan.is_empty() {
        return true;
    }
    if text.chars().count() > 60 {
        return true;
    }
    let lower = text.to_lowercase();
    const WORDS: [&str; 22] = [
        "修改", "创建", "新建", "写入", "删除", "重命名", "重构", "实现", "修复", "安装", "运行",
        "执行", "脚本", "文件", "目录", "代码", "测试", "部署", "build", "install", "run", "edit",
    ];
    const MORE: [&str; 6] = ["write", "create", "delete", "fix", "refactor", "test"];
    WORDS.iter().chain(MORE.iter()).any(|w| lower.contains(w))
}

pub async fn run(ctx: RunContext<'_>, cancel: &Cancel, emit: Emit<'_>) {
    emit(json!({ "type": t::RUN_START, "at": now_ms() }));

    if crate::util::is_mock() {
        mock_run(emit).await;
        return;
    }

    let cfg = ctx.cfg.clone();
    if cfg.api_key.is_empty() {
        emit(json!({ "type": t::ERROR, "code": "NO_KEY", "message": "未配置 API Key" }));
        return;
    }

    let list = normalize_history(&ctx.history);
    let last_role = list.last().and_then(|m| m.get("role")).and_then(|v| v.as_str()).unwrap_or("");
    if list.is_empty() || last_role != "user" {
        emit(json!({ "type": t::ERROR, "message": "请求格式有误" }));
        return;
    }

    let text = list
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // 可覆盖：用户说「直接做」降级为轻，「先规划」升级为重
    let forced_light = ["直接做", "别规划", "不用规划", "直接执行"].iter().any(|k| text.contains(k))
        && ctx.plan.is_empty();
    let forced_heavy = ctx.mode.as_deref() == Some("heavy")
        || ["先规划", "先列计划", "先做计划"].iter().any(|k| text.contains(k));

    if !forced_light && (forced_heavy || is_heavy_task(&text, &ctx.plan)) {
        let session_id = if ctx.session_id.is_empty() { "task".to_string() } else { ctx.session_id.clone() };
        let result = super::task::run_task(
            &cfg,
            &session_id,
            &text,
            ctx.plan,
            ctx.progress,
            cancel,
            emit,
            ctx.approve,
        )
        .await;
        if let Err(e) = result {
            if e.is_cancelled() {
                emit(json!({ "type": t::DONE, "aborted": true }));
                return;
            }
            crate::logger::log(&format!("[agent] {}", e.friendly()));
            emit(json!({ "type": t::ERROR, "message": e.friendly() }));
            emit(json!({ "type": t::DONE }));
        }
        return;
    }

    let session_id = if ctx.session_id.is_empty() { "task".to_string() } else { ctx.session_id.clone() };
    let result = run_agent(&cfg, &list, ctx.web_search, cancel, emit).await;
    match result {
        Ok(()) => {
            super::prompt::log_light_run(&session_id, &text, ctx.web_search);
        }
        Err(e) => {
            if e.is_cancelled() {
                emit(json!({ "type": t::DONE, "aborted": true }));
            } else {
                crate::logger::log(&format!("[agent] {}", e.friendly()));
                emit(json!({ "type": t::ERROR, "message": e.friendly() }));
                emit(json!({ "type": t::DONE }));
            }
        }
    }
}

/// 生成任务标题
pub async fn generate_title(messages: &Value, cancel: &Cancel) -> String {
    let cfg = crate::config::get();
    if cfg.api_key.is_empty() {
        return String::new();
    }
    let turns: Vec<Value> = messages
        .as_array()
        .map(|a| {
            let start = a.len().saturating_sub(2);
            a[start..]
                .iter()
                .map(|m| {
                    json!({
                        "role": m.get("role").and_then(|v| v.as_str()).unwrap_or("user"),
                        "content": m.get("content").and_then(|v| v.as_str()).unwrap_or("").chars().take(800).collect::<String>(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let mut api_messages = vec![json!({
        "role": "system",
        "content": "用不超过 14 个汉字给这段任务起一个标题，直接输出标题，不要引号、标点和解释。"
    })];
    api_messages.extend(turns);

    let payload = json!({
        "model": helper_model(&cfg),
        "stream": false,
        "temperature": 0.3,
        "max_tokens": 40,
        "messages": api_messages,
    });
    match provider::request_json(&cfg, &payload, cancel, 25000).await {
        Ok(j) => {
            let raw = provider::message_content(&j);
            let trimmed = raw
                .trim()
                .trim_start_matches(['"', '\'', '「', '『'])
                .trim_end_matches(['"', '\'', '」', '』']);
            trimmed.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(20).collect()
        }
        Err(_) => String::new(),
    }
}

/// 设置里的搜索自测
pub async fn test_search(query: &str, cancel: &Cancel) -> Value {
    let cfg = crate::config::get();
    let q = query.trim();
    if q.is_empty() {
        return json!({ "error": "缺少 query" });
    }
    let bundle = search::search_web(&[q.to_string()], cfg.search_results, cfg.search_pages.min(1), cancel).await;
    let sources: Vec<Value> = bundle
        .sources
        .iter()
        .map(|s| {
            json!({
                "id": s.get("id"),
                "title": s.get("title"),
                "url": s.get("url"),
                "host": s.get("host"),
            })
        })
        .collect();
    json!({ "queries": bundle.queries, "sources": sources })
}

/* ---------------- Mock（SILO_MOCK=1） ---------------- */

async fn mock_run(emit: Emit<'_>) {
    let sleep = |ms: u64| tokio::time::sleep(std::time::Duration::from_millis(ms));
    emit(json!({ "type": t::MODEL, "model": "mock-model" }));
    emit(json!({ "type": t::PHASE, "phase": "prepare" }));
    emit(json!({ "type": t::STATUS, "text": "准备中…" }));

    let mut think1 = json!({ "id": "mock-1", "kind": "think", "state": "running", "text": "" });
    emit_step(emit, &think1);
    for chunk in ["先判断问题类型，", "这是一个演示请求，", "需要一次联网检索来说明工具调用。"] {
        think1["text"] = json!(format!("{}{}", think1["text"].as_str().unwrap_or(""), chunk));
        emit(json!({ "type": t::STEP_DELTA, "id": "mock-1", "text": chunk }));
        sleep(140).await;
    }
    think1["state"] = json!("done");
    emit_step(emit, &think1);

    let mut tool = json!({
        "id": "mock-2",
        "kind": "tool",
        "name": "web_search",
        "title": "联网搜索：Silo 演示",
        "state": "running",
        "args": { "query": "Silo 演示" },
    });
    emit_step(emit, &tool);
    sleep(500).await;
    emit(json!({
        "type": t::SOURCES,
        "sources": [{
            "id": 1,
            "title": "Silo 示例资料",
            "url": "https://example.com/silo",
            "host": "example.com",
            "snippet": "这是模拟模式返回的示例来源。",
        }],
    }));
    tool["state"] = json!("done");
    tool["ok"] = json!(true);
    tool["summary"] = json!("找到 1 条来源");
    emit_step(emit, &tool);

    let mut think2 = json!({ "id": "mock-3", "kind": "think", "state": "running", "text": "" });
    emit_step(emit, &think2);
    for chunk in ["资料已经足够，", "接下来组织最终回答。"] {
        think2["text"] = json!(format!("{}{}", think2["text"].as_str().unwrap_or(""), chunk));
        emit(json!({ "type": t::STEP_DELTA, "id": "mock-3", "text": chunk }));
        sleep(120).await;
    }
    think2["state"] = json!("done");
    emit_step(emit, &think2);

    emit(json!({ "type": t::PHASE, "phase": "answer" }));
    emit(json!({ "type": t::STATUS, "text": "" }));
    let parts = [
        "（模拟模式：未调用真实 API）\n\n你好，我是 **Silo**。\n\n",
        "- 准备阶段的思考与检索会折叠在「处理过程」里\n",
        "- 正文只在回答阶段流式输出\n\n",
        "```python\ndef greet(name: str) -> str:\n    return f\"你好，{name}！\"\n\nprint(greet(\"Silo\"))\n```\n\n",
        "| 能力 | 状态 |\n| --- | --- |\n| 多轮思考 | ✓ |\n| 联网检索 | ✓ |\n| 电脑操作 | 未接入 |\n",
    ];
    for p in parts {
        emit(json!({ "type": t::DELTA, "text": p }));
        sleep(70).await;
    }
    emit(json!({ "type": t::USAGE, "usage": { "prompt_tokens": 120, "completion_tokens": 88, "total_tokens": 208 } }));
    emit(json!({ "type": t::DONE }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test]
    async fn mock_run_emits_full_protocol() {
        std::env::set_var("SILO_MOCK", "1");
        let events: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let emit = |v: Value| {
            events
                .lock()
                .unwrap()
                .push(v.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string());
        };
        let cancel = Cancel::new();
        let ctx = RunContext {
            cfg: crate::config::Config::default(),
            history: serde_json::json!([{ "role": "user", "content": "演示一下" }]),
            web_search: false,
            session_id: "test".into(),
            plan: Vec::new(),
            progress: serde_json::json!({}),
            mode: None,
            approve: None,
        };
        run(ctx, &cancel, &emit).await;

        let list = events.lock().unwrap().clone();
        assert_eq!(list.first().map(|s| s.as_str()), Some("run-start"));
        for kind in [
            "model", "phase", "status", "step", "step-delta", "sources", "delta", "usage", "done",
        ] {
            assert!(list.iter().any(|s| s == kind), "缺少事件 {}", kind);
        }
        assert_eq!(list.last().map(|s| s.as_str()), Some("done"));
    }
}
