//! 前端事件协议与步骤事件工具。
//!
//! 所有事件都是形如 `{ "type": ..., ... }` 的 JSON，由 `Emit` 回调推给界面；
//! 界面在 `applyEvent` 里按 `type` 分派：
//! - `t::STEP`：整条步骤快照，界面按 `step.id` 覆盖（upsert）；
//! - `t::STEP_DELTA`：向指定步骤追加流式文本（`id` + `text`）；
//! - `t::TOOL_RESULT`：只补 `state/ok/summary`，不做整条替换；
//! - `t::USAGE`：整份用量对象覆盖消息上的 `usage`；
//! - `t::PLAN` / `t::PROGRESS`：计划整体替换、进度浅合并。
//!
//! 步骤生命周期：`make_step` 新建（state=running）→ 若干次 `update_step`
//! patch、必要时叠加 `step-delta` 文本增量 → 终态（done / error / skipped）。
//! 因为 `update_step` 每次下发的都是完整步骤对象，界面无需维护字段差异，
//! 丢一条事件也能被下一条纠正。本模块只构造并下发事件，不写盘、不加锁、不读配置。

/// Agent 事件协议：与 Electron 版逐字一致，界面按 type 分派。
#[allow(dead_code)]
pub mod t {
    /// 一次运行开始
    pub const RUN_START: &str = "run-start";
    /// 实际使用的模型名
    pub const MODEL: &str = "model";
    /// prepare / answer 阶段切换
    pub const PHASE: &str = "phase";
    /// 运行中的提示文字（写进输入框上方的一行）
    pub const STATUS: &str = "status";
    /// 步骤快照，界面按 `step.id` upsert
    pub const STEP: &str = "step";
    /// 步骤内的流式文本增量：`{ id, text }`
    pub const STEP_DELTA: &str = "step-delta";
    /// 工具执行结果：`{ id, state, ok, summary }`，只补字段不整条替换
    pub const TOOL_RESULT: &str = "tool-result";
    /// 联网来源列表，界面渲染成来源卡片
    pub const SOURCES: &str = "sources";
    /// 最终答复的流式文本增量
    pub const DELTA: &str = "delta";
    /// token 用量（整份覆盖消息上的 usage）
    pub const USAGE: &str = "usage";
    /// 需要用户批准的工具调用
    pub const APPROVAL_REQUEST: &str = "approval-request";
    /// 独立模型对某条待审批命令的意图解释：`{ id, explain }`，只供参考，不代表批准
    pub const APPROVAL_EXPLAIN: &str = "approval-explain";
    /// 计划整体替换
    pub const PLAN: &str = "plan";
    /// 状态文档浅合并
    pub const PROGRESS: &str = "progress";
    /// 本次开放的工具规划
    pub const TOOLS: &str = "tools";
    /// 澄清问题与假设
    pub const CLARIFY: &str = "clarify";
    /// 正常结束（`aborted:true` 表示用户中断）
    pub const DONE: &str = "done";
    /// 失败结束，`message` 为可读文案
    pub const ERROR: &str = "error";
}

use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Map, Value};

use super::engine::Emit;

/// 下发一条完整步骤快照（`type=step`）。
///
/// 调用方必须保证 `step.id` 存在，否则界面无法 upsert，只会新增孤立步骤。
pub fn emit_step(emit: Emit<'_>, step: &Value) {
    emit(json!({ "type": t::STEP, "step": step }));
}

/// 新建一个步骤：id 用自增序号生成 `stN`，初始 `state=running`，
/// 合并 `extra` 后立即下发并返回，后续用 `update_step` 打补丁。
///
/// `seq` 由调用方持有（通常一次运行一个）；`Relaxed` 足够，这里只要求编号
/// 不重复，不承担跨线程可见性语义。`extra` 会覆盖同名基础字段（含 id/state）。
pub fn make_step(emit: Emit<'_>, seq: &AtomicUsize, kind: &str, extra: Map<String, Value>) -> Value {
    let n = seq.fetch_add(1, Ordering::Relaxed) + 1;
    let mut s = Map::new();
    s.insert("id".into(), json!(format!("st{}", n)));
    s.insert("kind".into(), json!(kind));
    s.insert("state".into(), json!("running"));
    for (k, v) in extra {
        s.insert(k, v);
    }
    let v = Value::Object(s);
    emit_step(emit, &v);
    v
}

/// 就地合并补丁并重新下发整条步骤。
///
/// `patch` 不是对象时直接忽略合并（但仍发一次事件）；因为界面按 id 覆盖，
/// 每次都必须下发完整 step 对象，不能只发差异字段。
pub fn update_step(emit: Emit<'_>, step: &mut Value, patch: Value) {
    if let (Value::Object(s), Value::Object(p)) = (&mut *step, patch) {
        for (k, v) in p {
            s.insert(k, v);
        }
    }
    emit_step(emit, step);
}

/// 把一次 API 调用的 token 用量累加进 `usage`（就地修改，不发事件）。
///
/// `u` 为 None（流式响应没带 usage）或字段缺失时按 0 处理；缓存命中兼容两种
/// 写法：DeepSeek 的 `prompt_cache_hit_tokens` 与 OpenAI 的
/// `prompt_tokens_details.cached_tokens`，统一累加到 `cached_tokens`。
pub fn add_usage(usage: &mut Value, u: Option<&Value>) {
    let Some(u) = u else { return };
    for key in ["prompt_tokens", "completion_tokens", "total_tokens"] {
        let add = u.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0);
        let cur = usage.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0);
        usage[key] = json!(cur + add);
    }
    let cached = u
        .get("prompt_cache_hit_tokens")
        .and_then(|v| v.as_f64())
        .or_else(|| {
            u.get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(|v| v.as_f64())
        })
        .unwrap_or(0.0);
    let cur = usage.get("cached_tokens").and_then(|v| v.as_f64()).unwrap_or(0.0);
    usage["cached_tokens"] = json!(cur + cached);
}
