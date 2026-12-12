//! 进程级工作区单例：终端会话、画布注册表与前端事件出口。
//!
//! Agent 循环、Tauri 命令与工具实现都从这里取同一份状态，避免把句柄
//! 一层层穿过任务上下文；单窗口应用里这也是唯一正确的所有权模型。

use std::sync::{Mutex, OnceLock};

use serde_json::Value;
use tauri::{AppHandle, Emitter};

use crate::canvas::CanvasManager;
use crate::terminal::TerminalManager;

pub struct Hub {
    terminals: TerminalManager,
    canvases: CanvasManager,
    app: Mutex<Option<AppHandle>>,
}

static HUB: OnceLock<Hub> = OnceLock::new();

fn hub() -> &'static Hub {
    HUB.get_or_init(|| Hub {
        terminals: TerminalManager::default(),
        canvases: CanvasManager::default(),
        app: Mutex::new(None),
    })
}

pub fn terminals() -> &'static TerminalManager {
    &hub().terminals
}

pub fn canvases() -> &'static CanvasManager {
    &hub().canvases
}

/// 窗口创建后登记句柄；之后所有画布/终端事件都从这里推给渲染层
pub fn set_app(app: AppHandle) {
    *hub().app.lock().unwrap() = Some(app);
}

pub fn has_frontend() -> bool {
    hub().app.lock().unwrap().is_some()
}

pub fn emit(event: &str, payload: Value) {
    let app = hub().app.lock().unwrap().clone();
    if let Some(app) = app {
        let _ = app.emit(event, payload);
    }
}
