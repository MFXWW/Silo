pub mod registry;
pub mod state_tools;
pub mod terminal;

use serde_json::Value;

/// 一次工具调用的结果（对应 JS 版 tool.execute 的返回对象）
#[derive(Debug, Clone)]
pub struct Outcome {
    pub ok: bool,
    pub summary: String,
    pub content: String,
    pub evidence: Option<String>,
    pub sources: Option<Value>,
}

impl Outcome {
    pub fn new(ok: bool, summary: impl Into<String>, content: impl Into<String>) -> Self {
        Outcome {
            ok,
            summary: summary.into(),
            content: content.into(),
            evidence: None,
            sources: None,
        }
    }

    pub fn err(summary: impl Into<String>, content: impl Into<String>) -> Self {
        Outcome::new(false, summary, content)
    }
}

/// 把 OpenAI function-calling 的 tools 数组拼出来
pub fn spec(name: &str, description: &str, parameters: Value) -> Value {
    serde_json::json!({
        "type": "function",
        "function": { "name": name, "description": description, "parameters": parameters }
    })
}
