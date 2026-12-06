use std::path::PathBuf;

use serde_json::{json, Value};
use tauri::WebviewWindow;

use crate::paths;

const MIN_W: f64 = 760.0;
const MIN_H: f64 = 480.0;

fn state_path() -> PathBuf {
    paths::window_state_path()
}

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

/// 记下普通状态（非最大化）下的位置与大小
pub fn save(win: &WebviewWindow) {
    let scale = win.scale_factor().unwrap_or(1.0);
    let maximized = win.is_maximized().unwrap_or(false);
    let size = win.inner_size().ok().map(|s| s.to_logical::<f64>(scale));
    let pos = win.outer_position().ok().map(|p| p.to_logical::<f64>(scale));

    let prev = read_state();
    let num = |v: Option<&Value>, key: &str| v.and_then(|x| x.get(key)).and_then(|x| x.as_f64());

    let width = size.map(|s| s.width).or_else(|| num(prev.as_ref(), "width")).unwrap_or(1180.0);
    let height = size.map(|s| s.height).or_else(|| num(prev.as_ref(), "height")).unwrap_or(800.0);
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

/// 上次关闭时记住的窗口几何；创建时一次性应用，窗口可以直接以可见状态出现
pub struct InitialBounds {
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub maximized: bool,
}

pub fn initial_bounds() -> Option<InitialBounds> {
    let st = read_state()?;
    let num = |key: &str| st.get(key).and_then(|v| v.as_f64());
    Some(InitialBounds {
        x: num("x"),
        y: num("y"),
        width: num("width").map(|w| w.max(MIN_W)),
        height: num("height").map(|h| h.max(MIN_H)),
        maximized: st.get("maximized").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

fn theme_path() -> PathBuf {
    paths::data_dir().join("theme")
}

/// 记住上次的明暗主题：窗口先于页面出现，底色必须在创建时就对
pub fn save_theme(theme: &str) {
    let value = if theme == "light" { "light" } else { "dark" };
    let _ = std::fs::write(theme_path(), value);
}

pub fn read_theme() -> Option<String> {
    let text = std::fs::read_to_string(theme_path()).ok()?;
    match text.trim() {
        "light" => Some("light".to_string()),
        "dark" => Some("dark".to_string()),
        _ => None,
    }
}

/// 同步窗口底色和标题栏按钮配色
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
