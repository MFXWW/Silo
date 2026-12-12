pub mod registry;
pub mod state_tools;

use std::sync::OnceLock;

use regex::Regex;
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

/* ---------------- 交互式命令提示 ---------------- */

fn cached(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("invalid regex"))
}

/// 返回非空字符串表示该命令需要人工确认：终端工具会拒绝并给出替代建议。
pub fn blocked_command(command: &str) -> String {
    if cached(&INTERACTIVE, r"(?i)^\s*(vim?|nvim|nano|emacs|top|htop|less|more|man|watch)\b").is_match(command) {
        return "交互式编辑器或分页器".into();
    }
    if cached(&PASSWORD, r"(?i)\bsudo\b|\bssh-keygen\b").is_match(command) {
        return "可能要求输入密码的命令".into();
    }
    if cached(&SSH, r"(?i)^\s*ssh\s+\S+").is_match(command)
        && !cached(&SSH_CMD, r"\s-\w*[cC]\s").is_match(command)
    {
        return "交互式 SSH 会话".into();
    }
    if cached(&BARE_SHELL, r"(?i)^\s*(python|node|npm|pnpm|yarn|powershell|pwsh|cmd|bash|zsh)\s*$")
        .is_match(command)
    {
        return "交互式 shell".into();
    }
    String::new()
}

static INTERACTIVE: OnceLock<Regex> = OnceLock::new();
static PASSWORD: OnceLock<Regex> = OnceLock::new();
static SSH: OnceLock<Regex> = OnceLock::new();
static SSH_CMD: OnceLock<Regex> = OnceLock::new();
static BARE_SHELL: OnceLock<Regex> = OnceLock::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_interactive_commands() {
        assert_eq!(blocked_command("vim a.txt"), "交互式编辑器或分页器");
        assert!(blocked_command("sudo shutdown /s").contains("密码"));
        assert_eq!(blocked_command("ssh host -c ls"), "");
        assert_eq!(blocked_command("ssh host"), "交互式 SSH 会话");
        assert_eq!(blocked_command("cargo test"), "");
    }
}
