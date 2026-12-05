use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::sync::oneshot;

use crate::agent::events::t;
use crate::agent::Emit;
use crate::cancel::Cancel;

/// 待审批请求：`runId:stepId` → 决议通道
#[derive(Clone, Default)]
pub struct Approvals {
    inner: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
}

impl Approvals {
    /// 没有待审批请求时返回 false，界面据此提示「该请求已失效」
    pub fn settle(&self, run_id: &str, step_id: &str, allowed: bool) -> bool {
        let key = format!("{}:{}", run_id, step_id);
        let sender = self.inner.lock().unwrap().remove(&key);
        match sender {
            Some(tx) => tx.send(allowed).is_ok(),
            None => false,
        }
    }

    /// 运行结束时把所有还挂着的审批按拒绝处理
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

/// 审批门：risk 为 write / control 的工具默认转人工，倒计时后按拒绝处理
pub struct Approver {
    pub run_id: String,
    pub approvals: Approvals,
    pub cancel: Cancel,
}

impl Approver {
    pub async fn ask(&self, step_id: &str, emit: Emit<'_>) -> bool {
        let key = format!("{}:{}", self.run_id, step_id);
        let (tx, rx) = oneshot::channel();
        self.approvals.inner.lock().unwrap().insert(key.clone(), tx);

        let result = tokio::select! {
            biased;
            v = rx => v.unwrap_or(false),
            _ = tokio::time::sleep(Duration::from_secs(180)) => {
                emit(json!({ "type": t::STATUS, "text": "审批超时，按拒绝处理" }));
                false
            }
            _ = self.cancel.cancelled() => false,
        };

        self.approvals.inner.lock().unwrap().remove(&key);
        result
    }
}
