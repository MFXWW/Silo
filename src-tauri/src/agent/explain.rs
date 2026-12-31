//! 审批意图解释：每条需要审批的命令单独交给一个全新的模型调用，只解释意图与影响。
//!
//! 边界（非常重要）：
//! - 只做解释，不做决定：模型输出里没有「是否允许」的字段，也不允许返回批准结论；
//! - 不代替用户点击「允许本次」：解释结果只通过 `approval-explain` 事件送到界面展示，
//!   是否放行仍由用户在审批卡上确认（自动批准开关另算，与此无关）；
//! - 每次调用都是独立请求：只带本条命令的参数和用户任务，不携带主对话历史，
//!   模型之间的上下文互不污染；每条命令各调用一次，不做缓存或复用；
//! - 失败不阻塞审批：任何错误都返回 `Err`，由调用方记日志后忽略，审批卡照常等待用户。
//!
//! 模型用 `helper_model`（reasoner 时换快速模型）、temperature 0、max_tokens 500、
//! 超时 15 秒；为了快与输出干净，不下发 thinking / reasoning_effort。

use serde_json::{json, Value};

use crate::cancel::Cancel;
use crate::config::Config;
use crate::provider::{self, PErr};
use crate::util::extract_json_object;

use super::prompt::helper_model;

/// 解释请求的超时：超时按失败处理，不拖住审批卡
const EXPLAIN_TIMEOUT_MS: u64 = 15_000;

/// 系统提示：明确「只解释、不决定」，并规定 JSON 字段。
const EXPLAIN_PROMPT: &str = "你是 Silo 的审批解释员。另一个模型提议执行一条需要用户批准的命令/操作，你只负责用通俗中文向用户解释它的意图和影响。
你只做解释，不做审批决定，也绝不代替用户批准或拒绝；不要在文字里给出「允许」「拒绝」「建议批准」之类的结论。
只输出一个 JSON 对象，不要 Markdown、不要解释：{\"what\":\"这条操作要做什么（一两句话）\",\"intent\":\"结合用户任务说明为什么现在要做它（不超过 80 字）\",\"files\":[\"涉及的路径或对象\"],\"effect\":\"只读|修改|覆盖|删除|其他\",\"risk\":\"低|中|高\",\"note\":\"不确定或需要留意的地方，没有就留空\"}
规则：
- 命令可能删除、覆盖、格式化、下载执行、改系统设置或访问网络时，要在 what 与 effect 里如实指出。
- 路径尽量原样列出；看不出涉及哪些路径时 files 留空，并在 note 说明。
- 不要执行命令，也不要假设它已经成功。
- 解释不构成批准，最终是否执行由用户决定。";

/// 一次命令意图解释的结果（字段全部来自独立模型的 JSON 输出）。
#[derive(Clone, Debug, Default)]
pub struct ApprovalExplain {
    /// 这条操作要做什么
    pub what: String,
    /// 结合用户任务说明为什么现在要做
    pub intent: String,
    /// 涉及的路径或对象
    pub files: Vec<String>,
    /// 影响类型：只读 / 修改 / 覆盖 / 删除 / 其他
    pub effect: String,
    /// 风险等级：低 / 中 / 高
    pub risk: String,
    /// 不确定或需要留意的地方
    pub note: String,
}

impl ApprovalExplain {
    /// 转成发给界面的 JSON（`approval-explain` 事件的 `explain` 字段）。
    pub fn to_json(&self) -> Value {
        json!({
            "what": self.what,
            "intent": self.intent,
            "files": self.files,
            "effect": self.effect,
            "risk": self.risk,
            "note": self.note,
        })
    }
}

/// 截断长文本，避免把整段命令或参数原样灌给解释模型。
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// 把模型返回的字段规整成合法值：字符串裁剪、数组去空与截断、枚举兜底。
fn normalize(obj: &Value) -> ApprovalExplain {
    let s = |key: &str, max: usize| -> String {
        obj.get(key)
            .and_then(|v| v.as_str())
            .map(|v| clip(v.trim(), max))
            .unwrap_or_default()
    };
    let effect_raw = s("effect", 8);
    let effect = match effect_raw.as_str() {
        "只读" | "修改" | "覆盖" | "删除" | "其他" => effect_raw,
        _ => "其他".to_string(),
    };
    let risk_raw = s("risk", 4);
    let risk = match risk_raw.as_str() {
        "低" | "中" | "高" => risk_raw,
        _ => "未知".to_string(),
    };
    let mut files: Vec<String> = Vec::new();
    if let Some(arr) = obj.get("files").and_then(|v| v.as_array()) {
        for item in arr.iter().filter_map(|v| v.as_str()) {
            let t = clip(item.trim(), 200);
            if !t.is_empty() && !files.contains(&t) {
                files.push(t);
            }
            if files.len() >= 8 {
                break;
            }
        }
    }
    ApprovalExplain {
        what: s("what", 200),
        intent: s("intent", 160),
        files,
        effect,
        risk,
        note: s("note", 200),
    }
}

/// 让一个全新的模型调用解释这条待审批命令的意图；只解释，不批准。
///
/// 参数：`cfg` 当前配置、`tool` 工具名、`args` 工具参数、`original_task` 用户原始任务、
/// `cancel` 取消令牌（用户停止或审批结束时可中断请求）。
/// 返回：解析成功为 `ApprovalExplain`；网络/超时/取消/非 JSON 一律 `Err`，由调用方忽略。
/// 副作用：一次独立、非流式的 HTTP 请求，不带主对话历史，不写盘。
pub async fn explain_command(
    cfg: &Config,
    tool: &str,
    args: &Value,
    original_task: &str,
    cancel: &Cancel,
) -> Result<ApprovalExplain, PErr> {
    let args_text = clip(&args.to_string(), 4000);
    let user = format!(
        "用户任务：{}\n工具：{}\n操作参数（JSON）：{}",
        clip(original_task.trim(), 1200),
        if tool.is_empty() { "未命名工具" } else { tool },
        args_text
    );
    let payload = json!({
        "model": helper_model(cfg),
        "stream": false,
        "temperature": 0,
        "max_tokens": 500,
        "messages": [
            { "role": "system", "content": EXPLAIN_PROMPT },
            { "role": "user", "content": user },
        ],
    });
    let res = provider::request_json(cfg, &payload, cancel, EXPLAIN_TIMEOUT_MS).await?;
    let text = provider::message_content(&res);
    let obj = match extract_json_object(&text) {
        Some(v) => v,
        None => return Err(PErr::Net("审批解释不是合法 JSON".into())),
    };
    let explain = normalize(&obj);
    if explain.what.is_empty() && explain.intent.is_empty() && explain.files.is_empty() {
        return Err(PErr::Net("审批解释内容为空".into()));
    }
    Ok(explain)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 合法 JSON 字段被规整：未知 effect/risk 有兜底，files 去重去空并限量。
    #[test]
    fn normalize_cleans_fields_and_limits_files() {
        let ex = normalize(&json!({
            "what": "删除临时目录",
            "intent": "清理构建产物",
            "files": ["dist", "dist", "", "build"],
            "effect": "删除",
            "risk": "高",
            "note": "不可恢复"
        }));
        assert_eq!(ex.effect, "删除");
        assert_eq!(ex.risk, "高");
        assert_eq!(ex.files, vec!["dist".to_string(), "build".to_string()]);
        assert_eq!(ex.note, "不可恢复");

        let bad = normalize(&json!({ "effect": "随便", "risk": "很危险" }));
        assert_eq!(bad.effect, "其他");
        assert_eq!(bad.risk, "未知");
    }
}
