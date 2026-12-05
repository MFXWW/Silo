pub mod engine;
pub mod events;
pub mod policy;
pub mod prompt;
pub mod state;
pub mod task;
pub mod tools;

use serde_json::Value;

/// 事件发射器：等价于 JS 版的 `emit(event)`
pub type Emit<'a> = &'a (dyn Fn(Value) + Sync);
