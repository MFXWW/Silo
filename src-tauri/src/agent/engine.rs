//! 旧版直连引擎：给不支持原生工具调用的模型（reasoner 等）提供「纯文本回答 + 内置检索兜底」，
//! 同时承载 Agent 的统一调度入口 `run`、标题生成 `generate_title` 与搜索自测 `test_search`。
//!
//! 调用方：`commands::spawn_agent_run` 在后台任务里调用 `run`；`title_generate` / `search_test`
//! 两个 Tauri 命令直接调用对应函数。所有进度通过 `emit` 以 JSON 事件推给前端
//! （事件协议见 `agent::events::t`）。
//! 与 provider 的交互：`run_round` 用 `provider::stream_completion` 消费 SSE 增量；
//! `generate_title` 走非流式 `request_json`；检索类操作走 `search` 模块。

use std::sync::atomic::AtomicUsize;

use serde_json::{json, Map, Value};

use crate::cancel::Cancel;
use crate::config::Config;
use crate::provider::{self, PErr};
use crate::search;
use crate::store;
use crate::util::{chunks_of, now_ms};

use super::events::{add_usage, emit_step, make_step, update_step, t};
// 仅导入非测试路径实际用到的转换函数；带 reasoning 的版本只在单测里使用
use super::messages::to_api_message;
use super::prompt::{
    answer_prompt, build_system_prompt, fetch_page_tool, helper_model, normalize_tool_plan,
    plan_queries, plan_tools, prepare_prompt, tool_title, web_search_tool, ToolPlan,
};
use super::tools::Outcome;
use super::{has_tool_markup, parse_tool_markup, strip_tool_markup};

/// 准备阶段（检索 / 工具轮次）最多循环几次，防止模型无限调用工具
const MAX_PREPARE_ROUNDS: usize = 5;
/// 单条用户消息最多保留的图片数
const MAX_IMAGES: usize = 6;
/// 内嵌图片 data URL 的字节数上限（约等于 3MB 原图），超限直接丢弃
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// 历史 assistant reasoning 的保留上限（字符数），超出截断以控制上下文体积
const MAX_REASONING_CHARS: usize = 30_000;
/// 工具参数不是合法 JSON 时，原始片段的回显上限（字符数），供模型自我纠正
const MAX_ARGS_ECHO: usize = 300;
/// 参数解析失败时的标记键：值为原始参数字符串，由 `execute_tool` 识别并回灌给模型
const INVALID_ARGS_KEY: &str = "__invalid_arguments__";

/// 前端事件发射器的简写；实际类型是 `&dyn Fn(Value) + Sync`
pub type Emit<'a> = super::Emit<'a>;

/* ---------------- 消息与图片 ---------------- */

/// 校验并返回内嵌图片 data URL；不合法返回 None。
///
/// 只放行 png/jpeg/jpg/webp/gif 的 base64 内嵌数据，禁止 http(s) 外链——
/// 外链既绕过本地图片存储，也会把用户隐私地址发给第三方模型。
/// 前缀比较用转小写的副本（MIME 大小写不敏感），返回的仍是原始文本。
/// 超长（> `MAX_IMAGE_BYTES` 字节）直接丢弃，避免撑爆请求体。
/// 注意按字节而非字符计数：多字节字符的 UTF-8 长度最多是字符数的 4 倍，
/// 按字符算会让实际请求体远超上限。
fn sanitize_image(value: &str) -> Option<String> {
    let v = value.trim();
    if v.len() > MAX_IMAGE_BYTES {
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

/// 图片引用归一化为 data URL：先按内嵌 data URL 校验，失败再当磁盘图片 id 读取。
///
/// 返回空串表示无法解析（格式不支持 / 文件不存在），调用方应跳过该图片。
/// 副作用：走磁盘 id 路径时会读文件并做 base64 编码。
fn resolve_image_ref(value: &str) -> String {
    if let Some(inline) = sanitize_image(value) {
        return inline;
    }
    store::read_image_data_url(value.trim())
}

/// 解析工具调用参数字符串；空串退化为空对象 `{}`，非法 JSON 返回带原始片段的标记对象。
///
/// 为什么不直接返回 Err：流式拼接出的 arguments 可能被截断，若这里返回 Err，
/// 整轮工具调用都会丢；于是用一个标记对象承载原始片段（截断到 `MAX_ARGS_ECHO`），
/// 由 `execute_tool` 在回灌内容里原样带上，让模型知道「参数不完整」而不是「缺少参数」。
fn parse_tool_args(raw: &str) -> Value {
    if raw.trim().is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(v) => v,
        Err(_) => {
            let snippet: String = raw.trim().chars().take(MAX_ARGS_ECHO).collect();
            let mut m = Map::new();
            m.insert(INVALID_ARGS_KEY.to_string(), json!(snippet));
            Value::Object(m)
        }
    }
}

/// 一次合并后的工具调用（来自 `tool_calls` 分片，或 DSML 文本回退解析）
pub struct ToolCall {
    /// 调用 id；缺失时补 `call_{时间戳}_{序号}`，用于与 tool 消息的 tool_call_id 对应
    pub id: String,
    /// 函数名，如 `canvas` / `terminal`
    pub name: String,
    /// 解析后的参数对象；非法 JSON 时改为只含原始片段的标记对象
    pub args: Value,
    /// 原始参数字符串：回传给模型时优先用它，保留模型原文
    pub raw: String,
}

/// 单轮补全的聚合结果：各增量流已按顺序拼接完成
pub struct RoundResult {
    /// 拼接后的正文
    pub content: String,
    /// 拼接后的 reasoning_content（思考模型才有）
    pub reasoning: String,
    /// 合并后的工具调用；为空表示这一轮是最终回答
    pub tool_calls: Vec<ToolCall>,
    /// 最后一次非 null 的 usage 帧（流式最后一帧才带）
    pub usage: Option<Value>,
}

/* ---------------- 单轮补全 ---------------- */

/// 发起一次流式补全，把 SSE 增量拼成完整结果。
///
/// 输入：`payload` 是完整请求体（model/messages/tools 已由调用方拼好）；
/// `cancel` 用于中途中断（返回 `PErr::Cancelled`）；两个回调用于实时消费增量
/// ——`on_reasoning` 收 reasoning_content，`on_content` 收正文。
/// 输出：拼接后的正文 / reasoning、按 index 合并后的工具调用、最后一次 usage 帧。
///
/// 工具调用分片合并规则：
/// - `index` 定位槽位，缺省时追加到末尾（兼容不守 index 的端点）；
/// - `id` / `name` 后到的覆盖先到的，`arguments` 字符串按序累加；
/// - 少数端点直接给对象而非字符串，此时整段覆盖写入；
/// - 最后丢弃 `name` 为空的残片（参数被截断或只发了一半）。
///
/// 副作用：一次 HTTP 流式请求；回调内部通常同步 emit 前端事件。
/// Err：透传 provider 的 `PErr`（Api/Cancelled/Timeout/Net），调用方决定是否降级。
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
            // 每帧只取 choices[0].delta；usage 帧没有 delta，用空对象兜底
            let delta = evt
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("delta"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            // reasoning_content 与 content 是两条独立增量流，分别拼接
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
                    // 同一调用会拆成多帧，按 index 合并进同一个槽位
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
                        // 参数通常按 JSON 片段逐帧累加；少数端点直接给对象，整段覆盖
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
            // usage 只在最后一帧出现且可能为 null；保留最后一个非空值，
            // 多轮累加交给调用方的 `add_usage` 统一做
            if let Some(u) = evt.get("usage") {
                if !u.is_null() {
                    usage = Some(u.clone());
                }
            }
        };
        provider::stream_completion(cfg, payload, cancel, &mut handler).await?;
    }

    // 丢弃 name 为空的残片；id 缺失时补本地 id，保证后续 tool 消息能对应上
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

/// 把新一批来源并入全局列表 `all`，返回本次真正新增的条目（已带全局 id）。
///
/// - 按 `url` 去重；`url` 为空的条目直接丢弃；
/// - 已存在但缺 `text` 的条目用本次的 `text` 补齐（后补抓正文的情况）；
/// - 新条目分配 `all.len() + 1` 作为 id（1 起始，与前端引用编号一致）。
///
/// 副作用：原地修改 `all`；不改 `incoming`。返回的每条都已带 id，可直接拼上下文。
pub(crate) fn merge_source_refs(all: &mut Vec<Value>, incoming: &[Value]) -> Vec<Value> {
    let mut added = Vec::new();
    for src in incoming {
        let url = match src.get("url").and_then(|v| v.as_str()) {
            Some(u) if !u.is_empty() => u.to_string(),
            _ => continue,
        };
        // 同一 URL 已存在：不重复编号，只补缺失的正文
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

/// 把新增来源拼成给模型看的系统消息正文。
///
/// 结构：标题行（关键词 + 检索时间）→ 每条来源（编号 / 标题 / 链接 / 摘要 / 正文摘录）
/// → 末尾提醒模型用 `[编号]` 标注引用。
/// 预算约 12000 字符：单条正文摘录最多 4000 字，另为标题/链接/摘要预留 150 字；
/// 预算耗尽后停止追加，已加条目仍完整输出。
/// `added` 为空时返回「与已有资料重复」的提示，避免模型误以为搜索失败。
pub(crate) fn build_search_context(label: &str, added: &[Value]) -> String {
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
            // 按剩余预算截取正文，单条最多 4000 字，避免一条吞光额度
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

/// 执行一次工具调用，返回给模型的结果（`Outcome`）。
///
/// 支持 `web_search`（query，兼容旧字段 q）与 `fetch_page`（url，必须 http/https）。
/// 错误不走 Err，而是包成 `Outcome { ok: false }`，正文以「错误：…」开头写进 tool 消息，
/// 让模型下一轮能自己纠正；未知工具同样返回错误。
///
/// 副作用：网络搜索 / 抓取网页；`all_sources` 会被合并去重，新来源带全局编号，
/// 成功搜索时把完整来源数组塞回 `Outcome.sources` 供前端渲染。
pub(crate) async fn execute_tool(
    name: &str,
    args: &Value,
    cfg: &Config,
    cancel: &Cancel,
    all_sources: &mut Vec<Value>,
) -> Outcome {
    // 参数不是合法 JSON（常见于流式片段被截断）：把原始片段回给模型，
    // 让它重发完整参数，而不是误报成「缺少参数」
    if let Some(raw) = args.get(INVALID_ARGS_KEY).and_then(|v| v.as_str()) {
        return Outcome::err(
            "参数解析失败",
            format!(
                "错误：工具参数不是合法 JSON（可能被截断），原始参数片段：{}。请重新给出完整参数。",
                raw
            ),
        );
    }
    if name == "web_search" {
        // query 优先，兼容旧版 q 字段；都缺失视为缺参，直接回错让模型重试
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
        // total 是原始命中数，added 才是去重后真正新增的条数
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

    if name == "fetch_page" {
        let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        // 只收 http/https，避免 file:// 或本地路径被发到外部服务
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Outcome::err("URL 无效", "错误：需要 http/https 网页地址。");
        }
        let page = match search::page_text(&url, "https://cn.bing.com/", cancel, 12000).await {
            Ok(p) => p,
            Err(_) => return Outcome::err("没有可读取的正文", "错误：页面没有可读取的正文。"),
        };
        // 正文截取 6000 字：够模型理解，又不会撑爆上下文
        let text: String = page.text.chars().take(6000).collect();
        if text.is_empty() {
            return Outcome::err("没有可读取的正文", "错误：页面没有可读取的正文。");
        }
        // 标题为空时用主机名顶上，避免给模型一个无标题的块
        let title = if page.title.is_empty() { search::host_of(&url) } else { page.title.clone() };
        return Outcome::new(
            true,
            format!("已读取 {} 字", text.chars().count()),
            format!("【网页内容】\n标题：{}\n链接：{}\n\n{}", title, url, text),
        );
    }

    Outcome::err("未知工具", format!("错误：未知工具 {}", name))
}

/* ---------------- 主流程 ---------------- */

/// 把最终答案按 160 字分块通过 DELTA 事件推给前端，返回是否真的发送了内容。
///
/// 长文本（>400 字）每块之间 sleep 6ms，模拟打字节奏并避免前端一次性重排；
/// 每块前检查取消信号，取消后保留已发送部分。空文本返回 false（调用方据此判定未作答）。
/// 副作用：emit PHASE/STATUS/DELTA 事件，可能短暂阻塞（sleep）。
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

/// 纯文本直连路径：不支持原生工具协议的模型（如 reasoner）走这里。
///
/// 流程：选模型（有图片时切视觉模型）→ 拼 system + 历史 →（必要时）内置检索 →
/// 最多 `MAX_PREPARE_ROUNDS` 轮准备（模型若仍吐出工具调用就执行并回灌）→
/// 未得到正文时单独跑一次「回答阶段」→ emit USAGE / DONE。
/// 模型拒绝 tools 参数（400 或错误信息提到 tool/function）时自动降级为内置检索；
/// 模型把工具调用写成 DSML 文本时，能解析就还原成真实 ToolCall。
///
/// 输入：`web_search` 控制是否允许联网；`emit` 负责所有前端事件。
/// Err：仅中断或不可恢复的 API 错误会返回，其余错误在内部转成状态文案后继续。
/// 副作用：多次 HTTP 流式请求、emit 事件、网络搜索。
pub async fn run_agent(
    cfg: &Config,
    history: &[Value],
    web_search: bool,
    cancel: &Cancel,
    emit: Emit<'_>,
) -> Result<(), PErr> {
    // 只要历史里有任意一条带图片，就按视觉请求处理
    let has_images = history.iter().any(|m| {
        m.get("images")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false)
    });
    // 配了视觉模型就切过去；没配则由调用方（`run`）提前拦截并报错，
    // 避免把图片发给不支持多模态的普通模型（直接调用本函数时仍会沿用主模型）
    let model = if has_images && !cfg.vision_model.is_empty() {
        cfg.vision_model.clone()
    } else {
        cfg.model.clone()
    };
    let mut chat_cfg = cfg.clone();
    // 视觉模型常常挂在不同的 base_url 上（如多模态专用端点）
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

    // 只需把原有 3 个 token 键补上 0 默认值，并补齐 task 路径也在用的 cached_tokens，
    // 保证前端能按固定 schema 解析（不依赖字段是否存在）
    let mut usage = json!({
        "prompt_tokens": 0,
        "completion_tokens": 0,
        "total_tokens": 0,
        "cached_tokens": 0
    });

    emit(json!({ "type": t::MODEL, "model": model }));
    emit(json!({ "type": t::PHASE, "phase": "prepare" }));
    emit(json!({ "type": t::STATUS, "text": "准备中…" }));

    // reasoner 类模型不支持原生工具调用：不传 tools，改用内置检索兜底
    let supports_tools = !model.to_lowercase().contains("reasoner");
    let mut tools: Vec<Value> = if web_search && supports_tools {
        vec![web_search_tool(), fetch_page_tool()]
    } else {
        Vec::new()
    };
    // 准备提示固定插在 system 之后，保证它在对话最前面生效
    let prep_at = if system.is_empty() { 0 } else { 1 };
    if !tools.is_empty() {
        messages.insert(prep_at, json!({ "role": "system", "content": prepare_prompt() }));
    }

    let mut answered = false;
    let mut answer_reasoning = String::new();

    // 模型不支持工具调用时，用内置检索兜底：先让模型改写检索词，再检索，
    // 然后把结果作为 system 消息追加进对话（做成宏是为了同时借用
    // messages / all_sources / seq 等多个外层变量）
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
        builtin_search!().await?;
    }

    for _round in 1..=MAX_PREPARE_ROUNDS {
        let mut think = make_step(emit, &seq, "think", Map::from_iter([("text".to_string(), json!(""))]));
        // 每轮都重建 payload：上一轮的工具结果已追加进 messages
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
        // 只有官方 DeepSeek 端点认 thinking / reasoning_effort，内部会自行判断
        chat_cfg.apply_thinking(&mut payload);

        let mut result = {
            // 思考增量同步拼进 think 步骤并推送，前端实时展示
            let mut on_reasoning = |text: &str| {
                let cur = think.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let next = format!("{}{}", cur, text);
                think["text"] = json!(next);
                emit(json!({ "type": t::STEP_DELTA, "id": think.get("id").and_then(|v| v.as_str()).unwrap_or(""), "text": text }));
            };
            // 准备轮正文不直接展示：若同时有工具调用会并入思考段，否则作为最终答案
            let mut on_content = |_text: &str| {};
            match run_round(&chat_cfg, &payload, cancel, &mut on_reasoning, &mut on_content).await {
                Ok(r) => r,
                Err(e) => {
                    // 400 或错误信息提到 tool/function ≈ 端点不支持 tools：降级为内置检索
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
                        // 降级后永久关闭原生工具，并移除准备提示，
                        // 避免模型继续被“可以调用工具”的暗示误导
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

        // 有些模型会把工具调用写成 DSML 标记文本而不是 tool_calls：
        // 无原生 tool_calls 时尝试解析并还原成真实调用，同时从正文里剥掉标记
        if has_tool_markup(&result.content) {
            let parsed = parse_tool_markup(&result.content);
            result.content = strip_tool_markup(&result.content);
            if result.tool_calls.is_empty() && !parsed.is_empty() {
                let base = now_ms();
                result.tool_calls = parsed
                    .into_iter()
                    .enumerate()
                    .map(|(i, (name, args))| ToolCall {
                        id: format!("dsml_{}_{}", base, i),
                        raw: args.to_string(),
                        name,
                        args,
                    })
                    .collect();
            }
            if result.content.trim().is_empty() && result.tool_calls.is_empty() {
                result.content =
                    "模型没有给出文字结论（只返回了工具标记）；请重试或把要求说得更具体。".to_string();
            }
        }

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
            answer_reasoning = result.reasoning.clone();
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
        let mut assistant = json!({
            "role": "assistant",
            "content": result.content,
            "tool_calls": calls,
        });
        // 回传 reasoning_content，满足 thinking + tools 的历史校验
        if !result.reasoning.trim().is_empty() {
            assistant["reasoning_content"] = json!(result.reasoning);
        }
        messages.push(assistant.clone());
        extras.push(assistant);

        // 每个调用单独一条 tool 步骤；有来源先推给前端，再把结果回灌给模型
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
                &call.name,
                &call.args,
                cfg,
                cancel,
                &mut all_sources,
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
        // 准备轮次用尽或最终轮没有正文：单独调用一次回答阶段。
        // 这里不带 tools，只把本轮产生的工具结果 / 检索上下文（extras）接在原始历史后面
        let mut answer_messages = base_messages.clone();
        answer_messages.insert(prep_at, json!({ "role": "system", "content": answer_prompt() }));
        answer_messages.extend(extras.iter().cloned());

        let mut think = make_step(emit, &seq, "think", Map::from_iter([("text".to_string(), json!(""))]));
        emit(json!({ "type": t::STATUS, "text": "整理答案…" }));
        let mut payload = json!({
            "model": model,
            "messages": answer_messages,
            "stream": true,
            "stream_options": { "include_usage": true },
            "temperature": cfg.temperature,
            "max_tokens": cfg.max_tokens,
        });
        chat_cfg.apply_thinking(&mut payload);

        let result = {
            let mut on_reasoning = |text: &str| {
                let cur = think.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let next = format!("{}{}", cur, text);
                think["text"] = json!(next);
                emit(json!({ "type": t::STEP_DELTA, "id": think.get("id").and_then(|v| v.as_str()).unwrap_or(""), "text": text }));
            };
            // 先缓冲正文：若模型把 DSML 工具标记写进正文，可在展示前清掉
            let mut on_content = |_: &str| {};
            run_round(&chat_cfg, &payload, cancel, &mut on_reasoning, &mut on_content).await?
        };
        add_usage(&mut usage, result.usage.as_ref());
        update_step(emit, &mut think, json!({ "state": "done" }));
        answer_reasoning = result.reasoning.clone();
        let answer = if has_tool_markup(&result.content) {
            let cleaned = strip_tool_markup(&result.content);
            if cleaned.trim().is_empty() {
                "模型没有给出文字结论（只返回了工具标记）；请重试或把要求说得更具体。".to_string()
            } else {
                cleaned
            }
        } else {
            result.content
        };
        flush_answer(emit, cancel, &answer).await;
    }

    emit(json!({ "type": t::USAGE, "usage": usage }));
    emit(json!({ "type": t::DONE, "reasoning": answer_reasoning }));
    Ok(())
}

/* ---------------- 对外入口 ---------------- */

/// 把界面传来的消息整理成引擎可用的历史。
///
/// 规则：只保留 user / assistant（system、tool 全部丢弃）；user 消息解析图片引用
/// （内嵌 data URL 或磁盘图片 id），最多 `MAX_IMAGES` 张；assistant 保留 reasoning
/// （截断到 `MAX_REASONING_CHARS`）；正文为空且无图片的消息整条丢弃。
/// 输出是新建数组，不改动入参；每条都带 `images` 字段（可能为空数组）。
/// 注意：工具轨迹不进历史——往后再问时模型看不到上一轮的工具结果。
pub fn normalize_history(raw: &Value) -> Vec<Value> {
    let mut history = Vec::new();
    if let Some(list) = raw.as_array() {
        for m in list {
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
            // 非对话角色直接跳过（system / tool 不进入下一轮上下文）
            if role != "user" && role != "assistant" {
                continue;
            }
            let text = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let mut images: Vec<String> = Vec::new();
            // 只有用户消息带图；最多保留 MAX_IMAGES 张，解析失败的跳过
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
            // 无正文也无图片的空消息没有意义，跳过
            if text.trim().is_empty() && images.is_empty() {
                continue;
            }
            let mut item = json!({ "role": role, "content": text, "images": images });
            // assistant 的 CoT 要留着：下一轮带 tools 的请求需要回放
            if role == "assistant" {
                let reasoning: String = m
                    .get("reasoning")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .chars()
                    .take(MAX_REASONING_CHARS)
                    .collect();
                if !reasoning.trim().is_empty() {
                    item["reasoning"] = json!(reasoning);
                }
            }
            history.push(item);
        }
    }
    history
}

/// 一次 Agent 运行所需的全部上下文，由 `commands::spawn_agent_run` 组装。
pub struct RunContext<'a> {
    /// 已加载的配置快照（模型、Key、检索数量、终端开关等）
    pub cfg: Config,
    /// 前端传来的原始消息数组，交给 `normalize_history` 清洗
    pub history: Value,
    /// 是否允许联网检索
    pub web_search: bool,
    /// 会话 id；为空时统一记为 `"task"`
    pub session_id: String,
    /// 已有的 todo 计划（续跑时传入；replan 时归档后清空）
    pub plan: Vec<Value>,
    /// 进度文档，目前仅原样透传给任务循环
    pub progress: Value,
    /// 前端回传的已有工具规划；续跑时直接复用，不重复问模型
    pub tool_plan: Option<Value>,
    /// Some("continue") 从当前项继续；Some("replan") 归档旧计划后重新规划
    pub resume: Option<String>,
    /// 审批回调；终端写操作会在这里等待用户确认
    pub approve: Option<&'a crate::approval::Approver>,
}

/// 模型是否支持原生工具调用；统一任务循环只发给这类模型。
///
/// 判定标准是模型名不含 `reasoner`（保守策略，新增不支持 tools 的模型需手动扩展），
/// reasoner 类模型退回纯文本 + 内置检索。
fn supports_native_tools(model: &str) -> bool {
    !model.to_lowercase().contains("reasoner")
}

/// 按历史是否带图生成任务循环用的配置副本。
///
/// 有图且配置了视觉模型 / 视觉 base_url 时才覆盖这两项，其余字段（Key、温度、
/// 检索数量等）原样沿用；无图时等价于 `cfg.clone()`。
fn chat_config(cfg: &Config, history: &[Value]) -> Config {
    // 任意一条消息带图就视为整次请求是视觉请求（与 run_agent 的判定一致）
    let has_images = history.iter().any(|m| {
        m.get("images")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false)
    });
    let mut chat = cfg.clone();
    if has_images && !cfg.vision_model.is_empty() {
        chat.model = cfg.vision_model.clone();
    }
    if has_images && !cfg.vision_base_url.is_empty() {
        chat.base_url = cfg.vision_base_url.clone();
    }
    chat
}

/// Agent 统一入口：校验 → 工具规划 → 按模型能力分流到任务循环或直连引擎。
///
/// 无返回值：错误全部通过 emit 的 ERROR / DONE 事件上报；被取消时只发 `DONE{aborted:true}`。
/// 分流规则：按「实际发请求的模型」（可能已换成视觉模型）是否含 reasoner，
/// 决定走 `task::run_task`（原生工具调用）还是 `run_agent`（纯文本 + 内置检索）。
/// 工具规划只在开工前调用一次模型，结果随 session 保存：`resume=continue` 且有缓存时直接复用；
/// `replan` 会把旧计划归档到 JSONL 后重新规划。
/// 副作用：读配置、写会话日志、发起 HTTP 请求、emit 事件。
pub async fn run(ctx: RunContext<'_>, cancel: &Cancel, emit: Emit<'_>) {
    emit(json!({ "type": t::RUN_START, "at": now_ms() }));

    // SILO_MOCK=1：走固定演示事件流，不访问网络，便于前端联调
    if crate::util::is_mock() {
        mock_run(emit).await;
        return;
    }

    let cfg = ctx.cfg.clone();
    // 没有 Key 时后续请求必然 401，直接报错不浪费一次网络往返
    if cfg.api_key.is_empty() {
        emit(json!({ "type": t::ERROR, "code": "NO_KEY", "message": "未配置 API Key" }));
        return;
    }

    // 清洗历史并校验：最后一条必须是 user，否则视为前端请求格式错误
    let list = normalize_history(&ctx.history);
    let last_role = list.last().and_then(|m| m.get("role")).and_then(|v| v.as_str()).unwrap_or("");
    if list.is_empty() || last_role != "user" {
        emit(json!({ "type": t::ERROR, "message": "请求格式有误" }));
        return;
    }

    // 有图片却没配视觉模型：图片只能发往视觉端点，继续请求必然 400，
    // 这里提前拦截，用与「请求被拒」一致的友好文案提示用户补配置
    let has_images = list.iter().any(|m| {
        m.get("images")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false)
    });
    if has_images && cfg.vision_model.is_empty() {
        let err = PErr::Api(provider::ApiError {
            status: 400,
            message: "已附带图片，但未配置视觉模型（vision_model）；请在设置中填写视觉模型，或先移除图片再发送"
                .to_string(),
        });
        crate::logger::log(&format!("[agent] {}", err.friendly()));
        emit(json!({ "type": t::ERROR, "message": err.friendly() }));
        emit(json!({ "type": t::DONE }));
        return;
    }

    // 取最后一条用户消息作为任务文本，任务循环里会再拼完整历史
    let text = list
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // 会话 id 为空时统一落到 "task"，保证日志文件路径永远可用
    let session_id = if ctx.session_id.is_empty() { "task".to_string() } else { ctx.session_id.clone() };
    let mut ctx = ctx;
    let resume_continue = ctx.resume.as_deref() == Some("continue");
    let resume_replan = ctx.resume.as_deref() == Some("replan");
    if resume_replan {
        if !ctx.plan.is_empty() {
            // 归档旧计划到 JSONL，便于事后对照
            super::state::append_log(&session_id, &json!({ "kind": "plan-archived", "plan": &ctx.plan }));
        }
        ctx.plan.clear();
    }

    // 开工前只调用一次模型：判断需要哪些工具、是否需要 todo；结果随 session 保存
    let decision: ToolPlan = if resume_continue && ctx.tool_plan.is_some() {
        // 续跑且前端回传了规划：按当前配置重新清洗一遍后直接用，不再打扰模型
        normalize_tool_plan(ctx.tool_plan.as_ref(), cfg.terminal_enabled)
    } else {
        emit(json!({ "type": t::STATUS, "text": "判断所需工具…" }));
        match plan_tools(&cfg, &list, cancel).await {
            Ok(p) => p,
            Err(e) if e.is_cancelled() => {
                emit(json!({ "type": t::DONE, "aborted": true }));
                return;
            }
            Err(e) => {
                crate::logger::log(&format!("[agent] 工具规划失败：{}", e.friendly()));
                // 规划失败不阻塞主流程：按全量可用工具执行
                super::prompt::fallback_tool_plan(cfg.terminal_enabled)
            }
        }
    };
    if resume_continue {
        emit(json!({ "type": t::STATUS, "text": "从当前项继续…" }));
    } else if resume_replan {
        emit(json!({ "type": t::STATUS, "text": "重新规划…" }));
    }
    emit(json!({
        "type": t::TOOLS,
        "tools": decision.tools,
        "todo": decision.todo,
        "reason": decision.reason,
        "at": decision.at,
    }));
    super::state::append_log(
        &session_id,
        &json!({
            "kind": "tools",
            "tools": &decision.tools,
            "todo": decision.todo,
            "reason": &decision.reason,
        }),
    );

    // 分流：原生工具循环 vs 直连引擎（reasoner），两者都把错误收敛成 PErr。
    // 判断依据用「实际发请求的那份配置」：图片消息会被 chat_config 换成视觉模型，
    // 若视觉模型是 reasoner，就不能把 tools 发给它
    let chat = chat_config(&cfg, &list);
    let result = if supports_native_tools(&chat.model) {
        super::task::run_task(
            &cfg,
            &chat,
            &session_id,
            &text,
            &list,
            ctx.plan,
            ctx.progress,
            &decision,
            ctx.web_search,
            cancel,
            emit,
            ctx.approve,
        )
        .await
    } else {
        // 直连路径也尊重工具规划：只有规划里包含 canvas/web_search 才联网检索
        let want_search = ctx.web_search && (decision.has("canvas") || decision.has("web_search"));
        super::prompt::log_direct_run(&session_id, &text, want_search);
        run_agent(&cfg, &list, want_search, cancel, emit).await
    };

    if let Err(e) = result {
        // 中断只发 aborted 的 DONE；其余错误统一用 PErr::friendly 文案上报
        if e.is_cancelled() {
            emit(json!({ "type": t::DONE, "aborted": true }));
        } else {
            crate::logger::log(&format!("[agent] {}", e.friendly()));
            emit(json!({ "type": t::ERROR, "message": e.friendly() }));
            emit(json!({ "type": t::DONE }));
        }
    }
}

/// 为一段对话生成短标题：提示词要求 ≤14 个汉字，最终硬截 20 字，失败返回空串由调用方回退。
///
/// 输入取最后两条消息、每条截 800 字，用 `helper_model`（reasoner 时换快速模型）
/// 非流式调用，temperature 0.3、max_tokens 40、超时 25s；输出去掉引号/空白后再截断。
/// 未配置 API Key 或请求失败一律返回空串——标题只是装饰，不能影响主流程。
/// 副作用：一次非流式 HTTP 请求。
pub async fn generate_title(messages: &Value, cancel: &Cancel) -> String {
    let cfg = crate::config::get();
    // 没配置 Key 时静默返回空串，由前端回退默认标题
    if cfg.api_key.is_empty() {
        return String::new();
    }
    // 只取最后两条消息，每条截 800 字：够判断主题，又不浪费 token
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
            // 清洗模型可能多加的引号 / 书名号，并压缩空白，避免标题带装饰字符
            let trimmed = raw
                .trim()
                .trim_start_matches(['"', '\'', '「', '『'])
                .trim_end_matches(['"', '\'', '」', '』']);
            trimmed.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(20).collect()
        }
        Err(_) => String::new(),
    }
}

/// 设置页的搜索自测：跑一次真实检索并返回精简来源列表。
///
/// query 为空返回 `{ "error": "缺少 query" }`；只抓 1 页正文（`search_pages.min(1)`）
/// 以缩短等待。返回 `{ queries, sources:[{id,title,url,host}] }`，不含正文，避免设置页卡顿。
/// 副作用：一次网络搜索；搜不到时 sources 为空数组，不返回 error。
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

/// `SILO_MOCK=1` 时的假流程：按真实顺序播放 think → tool → sources → answer → usage → done。
///
/// 仅供前端联调，不访问网络；每步用 sleep 模拟耗时，保证事件节奏接近真实请求。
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
    emit(json!({ "type": t::USAGE, "usage": { "prompt_tokens": 120, "completion_tokens": 88, "total_tokens": 208, "cached_tokens": 0 } }));
    emit(json!({ "type": t::DONE }));
}

#[cfg(test)]
mod tests {
    use super::*;
    // 带 reasoning 的转换只在单测里用到，故在测试模块局部导入
    use super::super::messages::{to_api_message_with_reasoning, REASONING_PLACEHOLDER};
    use std::sync::Mutex;

    /// 临时环境变量的 RAII 守卫：Drop 时恢复原值（没有原值则删除），
    /// 避免 `SILO_MOCK` 等变量污染同进程其它测试。
    struct EnvGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let prev = std::env::var(key).ok();
            std::env::set_var(key, value);
            Self { key, prev }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }

    /// 防止 mock 流程漏发事件：首帧必须是 run-start，事件类型齐全，末帧必须是 done。
    #[tokio::test]
    async fn mock_run_emits_full_protocol() {
        // 守卫离开作用域时自动恢复环境变量
        let _mock = EnvGuard::set("SILO_MOCK", "1");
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
            tool_plan: None,
            resume: None,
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

    /// 回归：带 tools 的回放必须给 assistant 补 reasoning_content（缺失时用占位符），
    /// 无 tools 的请求与 user 消息不得携带该字段。
    #[test]
    fn reasoning_content_is_replayed_for_assistant_turns() {
        let with = json!({ "role": "assistant", "content": "答案", "reasoning": "先算一遍" });
        let msg = to_api_message_with_reasoning(&with);
        assert_eq!(msg.get("reasoning_content").and_then(|v| v.as_str()), Some("先算一遍"));

        // 旧数据没有 CoT 时必须给非空占位符，空字符串会被 API 拒绝
        let without = json!({ "role": "assistant", "content": "旧答案" });
        let msg = to_api_message_with_reasoning(&without);
        assert_eq!(
            msg.get("reasoning_content").and_then(|v| v.as_str()),
            Some(REASONING_PLACEHOLDER)
        );

        // 无 tools 的请求不需要回传
        let msg = to_api_message(&with);
        assert!(msg.get("reasoning_content").is_none());
        // 用户消息永远不加
        let user = json!({ "role": "user", "content": "问题" });
        let msg = to_api_message_with_reasoning(&user);
        assert!(msg.get("reasoning_content").is_none());
    }

    /// 回归：历史清洗不能丢掉 assistant 的 reasoning，也不能给 user 消息凭空加 reasoning。
    #[test]
    fn normalize_history_keeps_assistant_reasoning() {
        let raw = json!([
            { "role": "user", "content": "第一问" },
            { "role": "assistant", "content": "第一答", "reasoning": "思考 1" },
        ]);
        let history = normalize_history(&raw);
        assert_eq!(history.len(), 2);
        assert_eq!(
            history[1].get("reasoning").and_then(|v| v.as_str()),
            Some("思考 1")
        );
        assert!(history[0].get("reasoning").is_none());
    }
}
