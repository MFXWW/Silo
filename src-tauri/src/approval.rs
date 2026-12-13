//! 工具审批门：Agent 调用高风险工具前在这里挂起，等前端点「允许/拒绝」。
//!
//! 一次审批的生命周期：
//! 1. [`Approver::ask`] 把 `runId:stepId` 与一个 `oneshot` 发送端登记进 [`Approvals`]；
//! 2. 等待三选一（`biased`，优先级从上到下）：
//!    - 前端通过 `agent_approve` → [`Approvals::settle`] 唤醒，得到用户决议；
//!    - 180 秒超时 → 发一条状态事件，按拒绝处理；
//!    - 运行被取消（`Cancel`）→ 按拒绝处理；
//! 3. 无论哪条路径，结束后都从表里移除注册项，避免泄漏或误唤醒下一次请求。
//!
//! 运行结束时 `commands.rs` 还会调 [`Approvals::clear_run`] 把剩余请求全部拒绝，
//! 避免后台任务因为无人应答而悬挂到超时。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::sync::oneshot;

use crate::agent::events::t;
use crate::agent::Emit;
use crate::cancel::Cancel;

/// 待审批请求表：`runId:stepId` → 决议通道。
///
/// `Clone` 是浅克隆（共享同一个 `Arc<Mutex<..>>`），因为 `Approvals` 会被复制进
/// `Approver` 和运行任务上下文，但必须看到同一张表。
#[derive(Clone, Default)]
pub struct Approvals {
    inner: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
}

/// [`Approvals::settle`] 的结果：让调用方区分「没找到」与「已过期」，
/// 不再把发送失败当成同一个错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleOutcome {
    /// 成功唤醒等待者
    Sent,
    /// 表里没有该 `runId:stepId`（可能是重复点击或键不对）
    NotFound,
    /// 找到了但等待者已超时/取消，接收端已丢弃（发送失败）
    Expired,
}

impl Approvals {
    /// 前端回复审批时调用：移除并唤醒对应等待者。
    ///
    /// 参数：`run_id` / `step_id` 定位请求，`allowed` 为用户决议。
    /// 返回 [`SettleOutcome`]：`Sent` 成功送达；`NotFound` 没有对应请求
    /// （可能重复点击）；`Expired` 请求已超时/取消，发送失败。
    pub fn settle(&self, run_id: &str, step_id: &str, allowed: bool) -> SettleOutcome {
        let key = format!("{}:{}", run_id, step_id);
        let sender = self.inner.lock().unwrap().remove(&key);
        match sender {
            Some(tx) => {
                if tx.send(allowed).is_ok() {
                    SettleOutcome::Sent
                } else {
                    SettleOutcome::Expired
                }
            }
            None => SettleOutcome::NotFound,
        }
    }

    /// 运行结束时把所有还挂着的审批按拒绝处理。
    ///
    /// 按 `runId:` 前缀匹配，逐个移除并发送 `false`；接收端已丢弃的发送失败忽略。
    /// 通常在 Agent 任务结束后调用，作为超时机制之外的第二重兜底。
    pub fn clear_run(&self, run_id: &str) {
        let prefix = format!("{}:", run_id);
        let mut map = self.inner.lock().unwrap();
        let keys: Vec<String> = map.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
        for k in keys {
            if let Some(tx) = map.remove(&k) {
                let _ = tx.send(false);
            }
        }
    }
}

/// 审批门：risk 为 write / control 的工具默认转人工，倒计时后按拒绝处理。
///
/// 每个 `Approver` 只负责一次运行；`approvals` 与全局表共享，`cancel` 用于
/// 在用户点停止时立即结束等待。
pub struct Approver {
    /// 当前运行的 id，与 `stepId` 拼成审批表键
    pub run_id: String,
    /// 全局待审批表（浅克隆，与命令层共享）
    pub approvals: Approvals,
    /// 本次运行的取消令牌
    pub cancel: Cancel,
}

impl Approver {
    /// 请求一次人工审批，返回是否允许。
    ///
    /// 参数：`step_id` 为工具调用步骤 id，`emit` 用于在超时时推一条状态事件。
    /// 副作用：向 `approvals` 登记/移除一项，并用 `tokio::select!` 阻塞等待，
    /// 最长 180 秒；取消或超时都返回 `false`。
    pub async fn ask(&self, step_id: &str, emit: Emit<'_>) -> bool {
        let key = format!("{}:{}", self.run_id, step_id);
        let (tx, rx) = oneshot::channel();
        // 先登记再等待，避免前端回复早于注册导致 settle 找不到项；
        // 同一 `runId:stepId` 已有等待者时不能覆盖（旧等待者会被当成拒绝），
        // 直接按拒绝返回并保留旧通道。
        {
            let mut map = self.approvals.inner.lock().unwrap();
            if map.contains_key(&key) {
                crate::logger::log(&format!("[approval] 重复审批注册，忽略：{}", key));
                return false;
            }
            map.insert(key.clone(), tx);
        }

        // biased：三路同时就绪时优先取前者（用户回复 > 超时 > 取消）
        let result = tokio::select! {
            biased;
            v = rx => v.unwrap_or(false),
            _ = tokio::time::sleep(Duration::from_secs(180)) => {
                emit(json!({ "type": t::STATUS, "text": "审批超时，按拒绝处理" }));
                false
            }
            _ = self.cancel.cancelled() => false,
        };

        // 清理：正常情况下 settle 已移除；超时/取消路径需要自己移除
        self.approvals.inner.lock().unwrap().remove(&key);
        result
    }
}
