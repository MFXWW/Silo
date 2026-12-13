//! 主窗口的几何与主题持久化。
//!
//! 窗口先于页面出现，所以「上次的位置/大小」和「上次的明暗主题」必须在创建时就
//! 恢复，否则会先居中/白屏再跳变：
//! - 几何：关闭时由 `main.rs` 的窗口事件回调 [`save`] 写盘，启动时 [`initial_bounds`]
//!   读出，直接应用于窗口构建器；
//! - 主题：写入 `<data>/theme`，[`read_theme`] / [`apply_theme`] 同时负责窗口底色与
//!   标题栏配色，页面侧 `boot.js` 会读同一份主题，保证首帧颜色一致。

use std::path::PathBuf;

use serde_json::{json, Value};
use tauri::WebviewWindow;

use crate::paths;

/// 恢复窗口时的最小宽高，避免记忆值过小导致窗口不可用。
const MIN_W: f64 = 760.0;
const MIN_H: f64 = 480.0;

/// 夹回显示器时至少保留的可见像素（保证还能拖动标题栏）。
const MIN_VISIBLE: f64 = 80.0;

/// 窗口几何状态文件：`<data>/window.json`。
fn state_path() -> PathBuf {
    paths::window_state_path()
}

/// 读取并校验几何状态。
///
/// 只要求 `width` / `height` 存在且为数字（缺位置可以用系统默认），
/// 文件缺失、JSON 损坏或字段不合规都返回 `None`。
fn read_state() -> Option<Value> {
    let raw = std::fs::read_to_string(state_path()).ok()?;
    let v: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    if v.get("width").and_then(|w| w.as_f64()).is_some()
        && v.get("height").and_then(|h| h.as_f64()).is_some()
    {
        Some(v)
    } else {
        None
    }
}

/// 记住普通状态（非最大化）下的位置与大小。
///
/// 在 `CloseRequested` 时调用。所有 getter 失败都回落到上一次存盘值或默认值，
/// 写盘错误静默忽略（保存窗口位置不值得阻断关闭）。
/// 坐标用逻辑像素（除以 `scale_factor`），换 DPI 后含义不变。
/// 最大化时当前 `inner_size`/`outer_position` 都是屏幕尺寸，
/// 不能当作「普通状态」存下来：尺寸与位置一并沿用上次存盘的还原值。
pub fn save(win: &WebviewWindow) {
    let scale = win.scale_factor().unwrap_or(1.0);
    let maximized = win.is_maximized().unwrap_or(false);
    let size = win.inner_size().ok().map(|s| s.to_logical::<f64>(scale));
    let pos = win.outer_position().ok().map(|p| p.to_logical::<f64>(scale));

    let prev = read_state();
    let num = |v: Option<&Value>, key: &str| v.and_then(|x| x.get(key)).and_then(|x| x.as_f64());

    // 最大化时窗口的尺寸/位置都是屏幕区域，不能当作「还原尺寸」存下来，
    // 统一沿用上次存盘值（首次就是最大化关闭时回落到默认尺寸）。
    let width = if maximized {
        num(prev.as_ref(), "width")
    } else {
        size.map(|s| s.width)
    }
    .or_else(|| num(prev.as_ref(), "width"))
    .unwrap_or(1180.0);
    let height = if maximized {
        num(prev.as_ref(), "height")
    } else {
        size.map(|s| s.height)
    }
    .or_else(|| num(prev.as_ref(), "height"))
    .unwrap_or(800.0);
    let x = if maximized {
        num(prev.as_ref(), "x")
    } else {
        pos.map(|p| p.x)
    };
    let y = if maximized {
        num(prev.as_ref(), "y")
    } else {
        pos.map(|p| p.y)
    };

    let out = json!({
        "x": x,
        "y": y,
        "width": width,
        "height": height,
        "maximized": maximized,
    });
    if let Some(dir) = state_path().parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(state_path(), serde_json::to_string(&out).unwrap_or_default());
}

/// 上次关闭时记住的窗口几何；创建时一次性应用，窗口可以直接以可见状态出现。
///
/// 字段为 `None` 表示「没记录」，由窗口构建器保持默认值（通常为居中）。
pub struct InitialBounds {
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub maximized: bool,
}

/// 读取上次保存的几何，并把宽高夹到最小可用尺寸。
///
/// 文件不存在或不合规时返回 `None`，调用方直接按 `tauri.conf.json` 默认值建窗。
/// 位置会用当前可用显示器列表校验：上次的显示器拔掉后，把窗口夹回可见范围。
pub fn initial_bounds(app: &tauri::AppHandle) -> Option<InitialBounds> {
    let st = read_state()?;
    let num = |key: &str| st.get(key).and_then(|v| v.as_f64());
    let (x, y) = match (num("x"), num("y")) {
        (Some(x), Some(y)) => {
            let (cx, cy) = clamp_to_visible(app, x, y);
            (Some(cx), Some(cy))
        }
        (x, y) => (x, y),
    };
    Some(InitialBounds {
        x,
        y,
        width: num("width").map(|w| w.max(MIN_W)),
        height: num("height").map(|h| h.max(MIN_H)),
        maximized: st.get("maximized").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

/// 把窗口左上角夹回可见范围：坐标已在某台显示器内就原样返回，
/// 否则夹到第一台显示器的可用区域内（至少保留 [`MIN_VISIBLE`] 像素可见）。
/// 拿不到显示器列表（极少见）时原样返回。
fn clamp_to_visible(app: &tauri::AppHandle, x: f64, y: f64) -> (f64, f64) {
    let monitors = match app.available_monitors() {
        Ok(m) if !m.is_empty() => m,
        _ => return (x, y),
    };
    // 坐标系转成逻辑像素，和 window.json 里存的值一致
    let rects: Vec<(f64, f64, f64, f64)> = monitors
        .iter()
        .map(|m| {
            let s = m.scale_factor();
            let p = m.position().to_logical::<f64>(s);
            let sz = m.size().to_logical::<f64>(s);
            (p.x, p.y, sz.width, sz.height)
        })
        .collect();
    let visible = rects
        .iter()
        .any(|(mx, my, mw, mh)| x >= *mx && y >= *my && x < mx + mw && y < my + mh);
    if visible {
        return (x, y);
    }
    let (mx, my, mw, mh) = rects[0];
    (
        x.clamp(mx, (mx + mw - MIN_VISIBLE).max(mx)),
        y.clamp(my, (my + mh - MIN_VISIBLE).max(my)),
    )
}

/// 主题记忆文件：`<data>/theme`（纯文本 `light` / `dark`）。
fn theme_path() -> PathBuf {
    paths::data_dir().join("theme")
}

/// 记住上次的明暗主题：窗口先于页面出现，底色必须在创建时就对。
/// 非 `light` 一律按 `dark` 存，避免脏值传进 `apply_theme`。
pub fn save_theme(theme: &str) {
    let value = if theme == "light" { "light" } else { "dark" };
    let _ = std::fs::write(theme_path(), value);
}

/// 读取上次主题；文件缺失或内容非法时返回 `None`（调用方跟随系统）。
pub fn read_theme() -> Option<String> {
    let text = std::fs::read_to_string(theme_path()).ok()?;
    match text.trim() {
        "light" => Some("light".to_string()),
        "dark" => Some("dark".to_string()),
        _ => None,
    }
}

/// 同步窗口底色和标题栏按钮配色，并把选择写盘。
///
/// 底色与前端 CSS 的深/浅背景保持一致（light `#f6f6f8`、dark `#141416`），
/// 这样页面首帧出来前不会闪白。窗口或系统调用失败均静默忽略。
pub fn apply_theme(win: &WebviewWindow, theme: &str) {
    let (bg, t) = if theme == "light" {
        ((246u8, 246u8, 248u8), tauri::Theme::Light)
    } else {
        ((20u8, 20u8, 22u8), tauri::Theme::Dark)
    };
    save_theme(theme);
    let _ = win.set_theme(Some(t));
    let _ = win.set_background_color(Some(tauri::window::Color(bg.0, bg.1, bg.2, 255)));
}
