//! 工具层公共件：执行结果类型、function-calling schema 构造、交互式命令拦截。
//!
//! 具体工具不在这里派发（派发在 `agent::task::exec_tool` 与 `agent::engine`）：
//! - `terminal` / `canvas` 的实现在各自模块，统一返回 `Outcome`；
//! - `todo` 在 `state_tools`；
//! - 本模块只提供所有工具共用的结果结构与 schema 拼装函数 `spec`。
//!
//! 另外提供 `blocked_command`：终端工具在真正 spawn 前调用，拦下没有 PTY 就必然
//! 挂死的交互式命令（vim/top/sudo/裸 shell 等），命中返回中文原因或空串。

pub mod state_tools;

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

/// 一次工具调用的结果（对应 JS 版 tool.execute 的返回对象）。
///
/// 除 `ok` 外的四个字段分工：`summary` 给界面步骤行，`content` 回灌给模型，
/// `evidence` 追加到状态文档的证据节，`sources` 给旧版检索让前端渲染来源卡片。
#[derive(Debug, Clone)]
pub struct Outcome {
    /// 是否成功；false 时模型会根据 content 自己纠错
    pub ok: bool,
    /// 一句话结果摘要，显示在界面步骤行
    pub summary: String,
    /// 回灌给模型的完整输出（可能很长）
    pub content: String,
    /// 可供审计的一行证据（命令 + 退出码 + 摘要）
    pub evidence: Option<String>,
    /// 结构化来源列表（旧版 web_search）
    pub sources: Option<Value>,
}

impl Outcome {
    /// 构造成功/失败结果：`evidence` 与 `sources` 先留空，由调用方按需补。
    pub fn new(ok: bool, summary: impl Into<String>, content: impl Into<String>) -> Self {
        Outcome {
            ok,
            summary: summary.into(),
            content: content.into(),
            evidence: None,
            sources: None,
        }
    }

    /// 失败结果的简写（`ok=false`）；content 应包含可执行的错误说明。
    pub fn err(summary: impl Into<String>, content: impl Into<String>) -> Self {
        Outcome::new(false, summary, content)
    }
}

/// 把 OpenAI function-calling 的 tools 数组拼出来：`{type:"function", function:{…}}`。
/// `parameters` 由调用方提供 JSON Schema，本函数不校验。
pub fn spec(name: &str, description: &str, parameters: Value) -> Value {
    serde_json::json!({
        "type": "function",
        "function": { "name": name, "description": description, "parameters": parameters }
    })
}

/* ---------------- 交互式命令提示 ---------------- */

/// 取全局缓存的正则；第一次调用时编译，之后复用。
/// 正则写错会在首次匹配时 panic（静态模式串均在编译期固定，实际不会发生）。
fn cached(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("invalid regex"))
}

/// 返回非空字符串表示该命令需要人工确认：终端工具会拒绝并给出替代建议。
///
/// 拦截四类无 PTY 就会挂死的形态：行首编辑器/分页器；`sudo` / `ssh-keygen`
/// （可能提示输密码）；不带 `-c` 的交互式 ssh；裸的 python/node/各种 shell。
/// 只是模式匹配，不是安全沙箱；未命中返回空串，允许执行。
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

/// 行首的交互式编辑器 / 分页器：vim、nano、top、less、man 等
static INTERACTIVE: OnceLock<Regex> = OnceLock::new();
/// `sudo` / `ssh-keygen`：可能停在密码提示上，无 PTY 无法输入
static PASSWORD: OnceLock<Regex> = OnceLock::new();
/// 交互式 ssh 的候选前缀（`ssh <目标>`），需再用 SSH_CMD 排除 `-c` 形式
static SSH: OnceLock<Regex> = OnceLock::new();
/// ssh 的 `-c` 形式（远程执行一条命令，可安全放进终端）
static SSH_CMD: OnceLock<Regex> = OnceLock::new();
/// 裸的 python/node/包管理器/shell：进去就是 REPL
static BARE_SHELL: OnceLock<Regex> = OnceLock::new();

#[cfg(test)]
mod tests {
    use super::*;

    /// 各类交互式形态的判定必须稳定：编辑器/分页器、sudo、交互式 ssh 要拦，
    /// `ssh host -c ls` 这种非交互形式与普通构建命令要放行。
    #[test]
    fn classifies_interactive_commands() {
        assert_eq!(blocked_command("vim a.txt"), "交互式编辑器或分页器");
        assert!(blocked_command("sudo shutdown /s").contains("密码"));
        assert_eq!(blocked_command("ssh host -c ls"), "");
        assert_eq!(blocked_command("ssh host"), "交互式 SSH 会话");
        assert_eq!(blocked_command("cargo test"), "");
    }
}
