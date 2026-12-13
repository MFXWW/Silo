//! 进程级工作区单例：终端会话、画布注册表与前端事件出口。
//!
//! Agent 循环、Tauri 命令与工具实现都从这里取同一份状态，避免把句柄
//! 一层层穿过任务上下文；单窗口应用里这也是唯一正确的所有权模型。
//!
//! 单例用 `OnceLock` 惰性初始化：首次调用 [`terminals`] / [`canvases`] / [`emit`]
//! 时才创建 `TerminalManager` 与 `CanvasManager`，之后所有子模块拿到的是同一组引用。
//! `AppHandle` 要等窗口创建后才由 `main.rs` 调 [`set_app`] 登记，未登记前 [`emit`]
//! 静默丢弃事件（早期启动阶段的画布/终端事件不应存在）。

use std::sync::{Mutex, OnceLock};

use serde_json::Value;
use tauri::{AppHandle, Emitter};

use crate::canvas::CanvasManager;
use crate::terminal::TerminalManager;

/// 单例内部容器：三块共享状态打包在一起，随 `OnceLock` 一次创建。
pub struct Hub {
    terminals: TerminalManager,
    canvases: CanvasManager,
    /// 窗口创建后才能登记；用 `Mutex` 允许 `&'static` 单例内可变写入
    app: Mutex<Option<AppHandle>>,
}

/// 进程级唯一实例；`OnceLock` 保证多线程并发首次访问也只初始化一次。
static HUB: OnceLock<Hub> = OnceLock::new();

/// 取单例；首次调用时惰性创建所有管理器。
fn hub() -> &'static Hub {
    HUB.get_or_init(|| Hub {
        terminals: TerminalManager::default(),
        canvases: CanvasManager::default(),
        app: Mutex::new(None),
    })
}

/// 全局终端会话表（生命周期与进程相同）。
pub fn terminals() -> &'static TerminalManager {
    &hub().terminals
}

/// 全局画布注册表（生命周期与进程相同）。
pub fn canvases() -> &'static CanvasManager {
    &hub().canvases
}

/// 窗口创建后登记句柄；之后所有画布/终端事件都从这里推给渲染层。
///
/// 重复调用会用新句柄覆盖旧值（单窗口应用不会发生）。
pub fn set_app(app: AppHandle) {
    *hub().app.lock().unwrap() = Some(app);
}

/// 是否已登记前端句柄（画布模块用它在无前端时跳过事件推送）。
pub fn has_frontend() -> bool {
    hub().app.lock().unwrap().is_some()
}

/// 向渲染层发一个 Tauri 事件；未登记 `AppHandle` 时静默忽略。
///
/// 先克隆句柄再释放锁，避免持锁调用 `emit`（可能阻塞）把其它读写者卡住；
/// `emit` 失败（窗口已关闭）同样忽略。
pub fn emit(event: &str, payload: Value) {
    let app = hub().app.lock().unwrap().clone();
    if let Some(app) = app {
        let _ = app.emit(event, payload);
    }
}
