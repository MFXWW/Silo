/// Agent 事件协议：与 Electron 版逐字一致，界面按 type 分派。
#[allow(dead_code)]
pub mod t {
    pub const RUN_START: &str = "run-start";
    pub const MODEL: &str = "model";
    pub const PHASE: &str = "phase";
    pub const STATUS: &str = "status";
    pub const STEP: &str = "step";
    pub const STEP_DELTA: &str = "step-delta";
    pub const TOOL_RESULT: &str = "tool-result";
    pub const SOURCES: &str = "sources";
    pub const DELTA: &str = "delta";
    pub const USAGE: &str = "usage";
    pub const APPROVAL_REQUEST: &str = "approval-request";
    pub const PLAN: &str = "plan";
    pub const PROGRESS: &str = "progress";
    pub const TOOLS: &str = "tools";
    pub const CLARIFY: &str = "clarify";
    pub const DONE: &str = "done";
    pub const ERROR: &str = "error";
}

#[allow(dead_code)]
pub const STEP_KINDS: [&str; 7] = ["think", "tool", "plan", "action", "observation", "approval", "clarify"];
