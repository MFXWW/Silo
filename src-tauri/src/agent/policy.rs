/// 工具审批策略。
///
/// 本轮不包含电脑控制工具；未来接入鼠标/键盘/文件/进程等工具时，
/// `risk` 为 write / control 的工具默认转人工审批，由界面弹出 approval-request。
pub const RISK_READ: &str = "read";
pub const RISK_WRITE: &str = "write";
pub const RISK_CONTROL: &str = "control";

pub fn risk_of(risk: &str) -> &'static str {
    match risk.to_lowercase().as_str() {
        "write" => RISK_WRITE,
        "control" => RISK_CONTROL,
        _ => RISK_READ,
    }
}

/// 只读工具免审批，其余默认需要审批
pub fn requires_approval(risk: &str) -> bool {
    risk_of(risk) != RISK_READ
}
