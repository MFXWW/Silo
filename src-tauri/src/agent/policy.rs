//! 工具审批策略：把工具自报的风险等级归一化，并判断这次调用是否必须人工确认。
//!
//! 在 agent 流程中的位置：`task::run_task` 在执行每个工具调用前调用本模块，决定是否
//! emit `approval-request` 并阻塞等待用户放行。本模块是纯函数，不发事件、不落盘、不加锁；
//! 事件发送、等待与审计日志都由 `task.rs` 负责。
//!
//! 本轮不包含电脑控制类工具；未来接入鼠标/键盘/文件/进程等工具时，
//! `risk` 为 write / control 的工具默认转人工审批，由界面弹出 approval-request。

/// 只读：不改变工作区状态（列目录、读文件、只读查询），可免审批直接执行。
pub const RISK_READ: &str = "read";
/// 写入：会修改文件或执行有副作用的命令（写盘、安装、构建），默认转人工审批。
pub const RISK_WRITE: &str = "write";
/// 控制：操控本机（鼠标/键盘/进程等），风险最高；当前尚未接入此类工具。
pub const RISK_CONTROL: &str = "control";

/// 把工具自报的风险字符串归一化成三个常量之一：先 `trim()` 再 `to_lowercase()`，
/// 大小写与首尾空白都不敏感，未知值一律降级为只读。
///
/// 注意：归一化只处理大小写与空白，拼写错误仍会落到只读分支（fail-open）；
/// 因此上游只应传入固定常量，别拿模型自由生成的文字过来。
pub fn risk_of(risk: &str) -> &'static str {
    match risk.trim().to_lowercase().as_str() {
        "write" => RISK_WRITE,
        "control" => RISK_CONTROL,
        _ => RISK_READ,
    }
}

/// 判断该风险等级是否需要人工审批：write / control 需要，只读与未知等级一律不需要。
///
/// 注意两个前提：
/// - 未知 / 拼写错误的风险值会被 `risk_of` 降级成只读，即**不会**弹审批（fail-open）；
/// - 这里只说「默认要问」，调用方仍可用 `task::approval_key` 做同会话写操作的豁免。
pub fn requires_approval(risk: &str) -> bool {
    risk_of(risk) != RISK_READ
}
