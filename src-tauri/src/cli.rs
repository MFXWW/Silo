//! 命令行配置工具：`Silo.exe --config <命令>`。
//!
//! 替代原先的 tools/silo-config.js：终端改设置不再需要 Node。
//! 输出优先写标准输出（被重定向时可用），否则附到父进程控制台（双击 bat 时可见）。

use std::io::Write;

use serde_json::{json, Value};

use crate::{config, paths};

const FIELDS: &[(&str, &str)] = &[
    ("baseUrl", "API 地址"),
    ("model", "模型"),
    ("visionModel", "图片理解模型"),
    ("visionBaseUrl", "图片理解 API 地址"),
    ("temperature", "温度"),
    ("thinkingEffort", "思考强度（默认/off/low/high/max）"),
    ("maxTokens", "最大输出 tokens"),
    ("systemPrompt", "系统提示词"),
    ("searchResults", "搜索结果数"),
    ("searchPages", "抓取正文页数"),
    ("workspaceDir", "工作区目录"),
    ("terminalEnabled", "终端工具"),
    ("terminalTimeout", "终端超时（秒）"),
    ("contextWindow", "上下文窗口"),
    ("compactPercent", "压缩阈值（%）"),
];

fn canonical(name: &str) -> Option<&'static str> {
    let key = name.trim().to_lowercase();
    let direct = FIELDS
        .iter()
        .find(|(id, _)| id.to_lowercase() == key)
        .map(|(id, _)| *id);
    if direct.is_some() {
        return direct;
    }
    Some(match key.as_str() {
        "base-url" | "api-url" | "baseurl" => "baseUrl",
        "vision-model" | "imagemodel" | "image-model" | "visionmodel" => "visionModel",
        "vision-base-url" | "vision-url" | "image-url" | "visionbaseurl" => "visionBaseUrl",
        "temp" | "temperature" => "temperature",
        "thinking" | "thinking-effort" | "thinkingeffort" | "reasoning-effort" => "thinkingEffort",
        "max-tokens" | "maxtokens" => "maxTokens",
        "system-prompt" | "systemprompt" | "prompt" => "systemPrompt",
        "search-results" | "searchresults" => "searchResults",
        "search-pages" | "searchpages" => "searchPages",
        "workspace-dir" | "workspacedir" | "workspace" => "workspaceDir",
        "terminal-enabled" | "terminalenabled" => "terminalEnabled",
        "terminal-timeout" | "terminaltimeout" => "terminalTimeout",
        "context-window" | "contextwindow" => "contextWindow",
        "compact-percent" | "compactpercent" => "compactPercent",
        _ => return None,
    })
}

fn coerce(field: &str, value: &str) -> Value {
    match field {
        "temperature" | "compactPercent" => value
            .trim()
            .parse::<f64>()
            .map(|v| json!(v))
            .unwrap_or_else(|_| json!(value)),
        "maxTokens" | "searchResults" | "searchPages" | "terminalTimeout" | "contextWindow" => value
            .trim()
            .parse::<i64>()
            .map(|v| json!(v))
            .unwrap_or_else(|_| json!(value)),
        "terminalEnabled" => {
            let v = value.trim().to_lowercase();
            json!(v == "true" || v == "1" || v == "yes" || v == "on")
        }
        _ => json!(value),
    }
}

fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| if (c as u32) > 0x1100 { 2 } else { 1 })
        .sum()
}

fn show() -> String {
    let c = config::public_config();
    let field = |id: &str| -> String {
        match c.get(id) {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => String::new(),
        }
    };
    let width = FIELDS.iter().map(|(_, l)| display_width(l)).max().unwrap_or(8);
    let mut out = String::from("\r\n  Silo 设置\r\n  ─────────────────────────────\r\n");
    for (id, label) in FIELDS {
        let mut val = field(id);
        if id == &"systemPrompt" {
            let chars: Vec<char> = val.chars().collect();
            if chars.len() > 40 {
                val = format!("{}…", chars[..40].iter().collect::<String>());
            }
        }
        if id == &"terminalEnabled" {
            val = if val == "true" { "开".into() } else { "关".into() };
        }
        if val.is_empty() {
            val = "（空）".into();
        }
        let pad = width.saturating_sub(display_width(label));
        out.push_str(&format!("  {}{}  {}\r\n", label, " ".repeat(pad), val));
    }
    let key_pad = width.saturating_sub(display_width("API Key"));
    out.push_str(&format!("  API Key{}  {}\r\n", " ".repeat(key_pad), config::key_state()));
    out.push_str("  ─────────────────────────────\r\n");
    out.push_str(&format!("  配置文件：{}\r\n", paths::config_path().to_string_lossy()));
    out.push_str("  修改后立即生效\r\n\r\n");
    out
}

fn usage() -> String {
    format!(
        "\r\nSilo 设置（命令行入口；应用内 Ctrl+, 亦可直接修改）\r\n\r\n\
用法：\r\n  Silo.exe --config [--data <目录>]            打印本帮助\r\n\
  Silo.exe --config show                       查看当前设置\r\n\
  Silo.exe --config path                       显示配置文件路径\r\n\
  Silo.exe --config set <字段> <值>            修改单个字段\r\n\
  Silo.exe --config key [值]                   设置/更换 API Key（不带值时读 SILO_CONFIG_KEY）\r\n\
  Silo.exe --config clear-key                  删除 API Key\r\n\
  Silo.exe --config reset                      恢复默认值（保留 Key）\r\n\r\n\
字段：{}\r\n\r\n\
示例：\r\n  Silo.exe --config set model deepseek-reasoner\r\n\
  Silo.exe --config set temperature 0.7\r\n\
  Silo.exe --config set thinking-effort low\r\n\
  Silo.exe --config set workspace-dir D:\\work\r\n",
        FIELDS.iter().map(|(id, _)| *id).collect::<Vec<_>>().join(" / ")
    )
}

fn emit(text: &str) {
    // 被重定向时标准输出有效；双击 bat 时没有控制台句柄，回落到 CONOUT$
    if std::io::stdout().write_all(text.as_bytes()).is_ok() {
        let _ = std::io::stdout().flush();
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
        let _ = f.write_all(text.as_bytes());
    }
}

fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "help" || args[0] == "-h" || args[0] == "--help" {
        emit(&usage());
        return 0;
    }
    let cmd = args[0].to_lowercase();
    let rest = &args[1..];
    let result: Result<String, String> = (|| {
        match cmd.as_str() {
            "show" | "list" | "view" => Ok(show()),
            "path" => Ok(format!("{}\r\n", paths::config_path().to_string_lossy())),
            "set" => {
                let raw = rest.first().ok_or("缺少字段名")?;
                let field = canonical(raw).ok_or_else(|| format!("未知字段：{}", raw))?;
                let value = rest[1..].join(" ");
                let mut patch = serde_json::Map::new();
                patch.insert(field.to_string(), coerce(field, &value));
                config::save(Some(&patch))?;
                Ok(show())
            }
            "key" | "set-key" => {
                let from_arg = rest.join(" ").trim().to_string();
                let from_env = std::env::var("SILO_CONFIG_KEY").unwrap_or_default();
                let value = if !from_arg.is_empty() { from_arg } else { from_env.trim().to_string() };
                if value.is_empty() {
                    return Err("Key 不能为空".into());
                }
                let mut patch = serde_json::Map::new();
                patch.insert("apiKey".into(), json!(value));
                config::save(Some(&patch))?;
                Ok(show())
            }
            "clear-key" | "del-key" => {
                let mut patch = serde_json::Map::new();
                patch.insert("clearApiKey".into(), json!(true));
                config::save(Some(&patch))?;
                Ok(show())
            }
            "reset" => {
                config::reset_keep_key();
                Ok(show())
            }
            other => Err(format!("未知命令：{}\r\n{}", other, usage())),
        }
    })();

    match result {
        Ok(text) => {
            emit(&text);
            0
        }
        Err(e) => {
            emit(&format!("\r\n{}\r\n", e));
            1
        }
    }
}

#[cfg(windows)]
fn attach_console() {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_console() {}

/// 命中 `--config` 时执行命令行模式并返回退出码；否则返回 None，继续启动窗口
pub fn maybe_run() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let pos = args.iter().position(|a| a == "--config")?;
    attach_console();
    crate::logger::set_quiet(true);

    // --data 可以出现在 --config 前后，交给 paths 之前先落到环境变量
    let mut data_dir: Option<String> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if i == pos {
            i += 1;
            continue;
        }
        if args[i] == "--data" || args[i] == "-d" {
            data_dir = args.get(i + 1).cloned();
            i += 2;
            continue;
        }
        if let Some(v) = args[i].strip_prefix("--data=") {
            data_dir = Some(v.to_string());
            i += 1;
            continue;
        }
        rest.push(args[i].clone());
        i += 1;
    }
    if let Some(dir) = data_dir {
        if !dir.trim().is_empty() {
            std::env::set_var("SILO_DATA", dir);
        }
    }
    Some(run(&rest))
}
