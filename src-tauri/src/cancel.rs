//! 取消令牌模型。
//!
//! 一轮 Agent 运行（含它的所有子任务、工具调用、流式请求）共享同一个 `Cancel`：
//! - 底层是 `watch::channel(false)`，`true` 一旦写入就不可逆（本进程没有 reset 语义）；
//! - `Clone` 是浅克隆，所有副本指向同一个 `watch::Sender`；
//! - 两种消费方式：`is_cancelled()` 同步轮询（终端 exec/任务循环用），
//!   `cancelled().await` 异步等待（请求流、审批、搜索用，等价于 select! 里的一路）；
//! - 发送方调用 `cancel()`，由 Tauri 命令层（用户点停止）触发。

use std::sync::Arc;

use tokio::sync::watch;

/// 一次运行的取消令牌：等价于 JS 的 AbortSignal，可跨任务克隆。
///
/// 内部用 `watch` 而不是 `Notify`/`AtomicBool`：既要能同步读（轮询），
/// 又要能被多个等待者同时订阅（流式请求、审批、工具循环可能同时阻塞在它上面）。
#[derive(Clone)]
pub struct Cancel {
    /// 共享的 watch 发送端；`Arc` 让 Clone 后仍然指向同一通道
    tx: Arc<watch::Sender<bool>>,
}

impl Cancel {
    /// 创建未取消的令牌。
    ///
    /// 首值 false，初始接收者（`_rx`）被丢弃，通道此后处于「无订阅者」状态，
    /// 直到有任务调用 `cancelled()` 才临时出现订阅者。
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(false);
        Cancel { tx: Arc::new(tx) }
    }

    /// 置位取消，唤醒所有正在 `cancelled().await` 的等待者。
    ///
    /// 用 `send_replace` 而不是 `send`：tokio 的 `watch::Sender::send` 在当前
    /// 没有任何接收者时会返回 Err 且**不写入新值**，而 `new()` 已丢弃初始接收者，
    /// 若此刻恰好没人在 await `cancelled()`，`send` 会让这次取消静默丢掉。
    /// `send_replace` 无条件写入新值，保证之后的 `is_cancelled()` / `cancelled()` 都能看到。
    pub fn cancel(&self) {
        self.tx.send_replace(true);
    }

    /// 同步读当前标志，不阻塞。供轮询式循环（如 terminal exec）使用。
    pub fn is_cancelled(&self) -> bool {
        *self.tx.borrow()
    }

    /// 异步等待取消。已取消则立即返回（不再等待）；否则挂起到 `cancel()` 置位。
    ///
    /// 注意：它会临时订阅通道，返回后订阅即被丢弃；多个任务可同时等待。
    pub async fn cancelled(&self) {
        let mut rx = self.tx.subscribe();
        if *rx.borrow() {
            return;
        }
        // 发送端始终存活（只是值未变），wait_for 只会在值变为 true 时返回；
        // 若通道异常关闭（Err）也直接返回，避免永久挂死
        let _ = rx.wait_for(|v| *v).await;
    }
}

impl Default for Cancel {
    fn default() -> Self {
        Cancel::new()
    }
}
