//! 消息构造：把界面历史转换成 OpenAI 兼容的 `messages` 数组。
//!
//! 职责：纯数据转换——拼角色、正文、多模态图片、assistant 的 reasoning_content；
//! 不发 HTTP、不读写状态，便于单测和复用。
//! 调用方：`agent::engine`（无工具直连路径）与 `agent::task`（统一任务循环每轮构造请求体），
//! 转换结果最终交给 `provider::stream_completion` 写进请求体的 `messages` 字段。
//! 关键前提：DeepSeek thinking 模式 + tools 时，历史 assistant 消息必须带非空
//! `reasoning_content`，否则 API 直接 400；旧数据没存 CoT 时用占位符兜底。

use serde_json::{json, Value};

/// DeepSeek thinking 模式 + tools 时，历史 assistant 消息必须带非空 reasoning_content；
/// 旧数据没有存 CoT 时用占位符，空字符串会被 API 拒绝。
pub(crate) const REASONING_PLACEHOLDER: &str = "(prior reasoning unavailable)";

/// 单条消息 → OpenAI 兼容格式，`to_api_message*` 的共同实现（纯函数，无副作用）。
///
/// - 无图片：输出 `{ role, content }` 纯文本形式。
/// - 有图片：content 变成多模态数组，正文 `text` 在前、`image_url` 在后；正文为空时
///   只保留图片，避免下发空 `text` 片段（部分兼容端点会因此报错）。
/// - `with_reasoning && role == "assistant"`：补 `reasoning_content`，取 `reasoning` 字段，
///   空则填 `REASONING_PLACEHOLDER`——DeepSeek thinking + tools 会校验该字段。
///
/// 缺字段兜底：role 默认 `"user"`、content 默认空串、images 里的非字符串项直接丢弃。
fn build_api_message(m: &Value, with_reasoning: bool) -> Value {
    let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("user");
    let content = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
    // images 只收字符串项（内嵌 data URL）；缺字段或类型不对都视为无图
    let images: Vec<&str> = m
        .get("images")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|i| i.as_str()).collect())
        .unwrap_or_default();
    let mut msg = if images.is_empty() {
        json!({ "role": role, "content": content })
    } else {
        // 多模态：先正文再图片；空正文不占位，避免空 text 片段
        let mut parts: Vec<Value> = Vec::new();
        if !content.is_empty() {
            parts.push(json!({ "type": "text", "text": content }));
        }
        for url in images {
            parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
        }
        json!({ "role": role, "content": parts })
    };
    // 只有 assistant 需要回传推理；给 user/system 加这个字段可能被端点拒绝
    if with_reasoning && role == "assistant" {
        let reasoning = m
            .get("reasoning")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        msg["reasoning_content"] = json!(if reasoning.is_empty() {
            REASONING_PLACEHOLDER
        } else {
            reasoning
        });
    }
    msg
}

/// 标准转换：把 UI 消息（role/content/images）转成 OpenAI 兼容格式。
///
/// 有图片时 content 为多模态数组，否则为纯字符串；不注入 `reasoning_content`
/// ——不带 tools 的请求不需要回传历史 CoT。
pub(crate) fn to_api_message(m: &Value) -> Value {
    build_api_message(m, false)
}

/// 请求带 tools 时使用：在标准转换基础上为历史 assistant 消息补 `reasoning_content`。
///
/// 为什么要补：DeepSeek thinking + tools 会校验历史 assistant 的 reasoning，
/// 字段缺失或为空串直接 400；非 assistant 角色不受影响。
pub(crate) fn to_api_message_with_reasoning(m: &Value) -> Value {
    build_api_message(m, true)
}

/// 批量转换：按 `with_reasoning` 逐条选用上面两种单条转换（二者只能选其一，不要混用）。
///
/// 入参通常是 `build_direct_messages` 或任务循环拼好的完整消息数组；
/// 调用方决定是否带推理的依据是「本次请求是否带 tools 且未关闭 thinking」。
pub(crate) fn to_api_messages(messages: &[Value], with_reasoning: bool) -> Vec<Value> {
    messages
        .iter()
        .map(|m| {
            if with_reasoning {
                to_api_message_with_reasoning(m)
            } else {
                to_api_message(m)
            }
        })
        .collect()
}

/// 不依赖状态文档（plan/progress）的最小消息集，供单次直连调用使用。
///
/// 组装顺序：system →（可选）工作区目录 → 原样历史 →（可选）额外提示。
/// - `system`：调用方拼好的系统提示（任务循环里已含工作区/阶段说明/日志提示）；
/// - `workspace`：非空时单独插一条 system，内容为中文标签 `工作区目录：…`；
/// - `history`：直接 clone，不再转换——调用方随后统一走 `to_api_messages` 决定是否带推理；
/// - `extra`：放在最后，保证模型最后看到的是本次的补充指令（如 deliver 要求）。
///
/// 返回的数组可直接放进请求体的 `messages` 字段；无网络/状态副作用。
pub(crate) fn build_direct_messages(
    system: &str,
    history: &[Value],
    workspace: &str,
    extra: &str,
) -> Vec<Value> {
    // 首条固定 system：即使内容为空也保留，避免角色序列从 assistant 开始
    let mut messages = vec![json!({ "role": "system", "content": system })];
    if !workspace.is_empty() {
        messages.push(json!({ "role": "system", "content": format!("工作区目录：{}", workspace) }));
    }
    messages.extend(history.iter().cloned());
    // extra 必须最后追加：模型对消息末尾的指令最敏感
    if !extra.is_empty() {
        messages.push(json!({ "role": "system", "content": extra }));
    }
    messages
}
