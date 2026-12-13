//! 命令行配置工具：`Silo.exe --config <命令>`。
//!
//! 替代原先的 tools/silo-config.js：终端改设置不再需要 Node。
//! 输出优先写标准输出（被重定向时可用），否则附到父进程控制台（双击 bat 时可见）。
//!
//! 入口是 [`maybe_run`]：只有参数里出现 `--config` 才会进入本模块，否则返回 `None`
//! 让 `main` 继续启动窗口；执行后会先 `logger::set_quiet(true)` 避免日志污染输出。

use std::io::Write;

use serde_json::{json, Value};

use crate::{config, paths};

/// 可在命令行修改的字段白名单（内部 key, 中文显示名）。
///
/// 同时用于 `show` 的表格顺序与 `set` 的合法字段校验；不在此表里的字段
/// 即使 `config::save` 认识，命令行也无法修改。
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
];

/// 把用户输入的字段名归一化为 `FIELDS` 中的内部 key。
///
/// 先做大小写无关精确匹配，再尝试常见别名（如 `base-url`、`temp`、`thinking`）。
/// 大小写与连字符不敏感，但下划线不是合法分隔符（`vision_model` 无法识别）。
/// 不认识的字段返回 `None`，由调用方报错。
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
        _ => return None,
    })
}

/// 按字段类型把命令行字符串转换成 JSON 值。
///
/// 数值类字段解析失败时回退为原字符串（交给 `config::save` 做最终校验并报错），
/// 布尔类只认 `true/1/yes/on`（大小写不敏感），其余字段一律按字符串处理。
fn coerce(field: &str, value: &str) -> Value {
    match field {
        "temperature" => value
            .trim()
            .parse::<f64>()
            .map(|v| json!(v))
            .unwrap_or_else(|_| json!(value)),
        "maxTokens" | "searchResults" | "searchPages" | "terminalTimeout" => value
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

/// 估算字符串在终端里的显示宽度：码点大于 U+1100 的按 2 列算（CJK/全角）。
///
/// 只用于对齐表格，不追求和所有终端完全一致。
fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| if (c as u32) > 0x1100 { 2 } else { 1 })
        .sum()
}

/// 渲染当前设置的文本表格。
///
/// 取值来自 `config::public_config()`（敏感字段已剔除）；系统提示词超 40 字截断，
/// 终端开关显示为「开/关」，空值显示「（空）」。末尾附上 API Key 状态与配置路径。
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

/// 生成 `--config` 的帮助文本（用法、可用字段、示例）。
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

/// 输出一段文本：优先写 stdout，失败时（GUI 子系统无控制台句柄）回落到 `CONOUT$`。
///
/// 忽略所有写入错误：命令行工具在输出失败时也无法再告知用户。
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

/// 执行 `--config` 后的子命令，返回进程退出码（0 成功 / 1 失败）。
///
/// `args` 为去掉 `--config` 与 `--data` 后的剩余参数。空参数或 `help` 打印用法；
/// 未知命令返回错误文本并附用法。输出统一经 [`emit`] 写入。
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
                // 不带值时以前会静默把字段置空，这里明确报错
                if value.trim().is_empty() {
                    return Err(format!("字段 {} 缺少值（用法：set {} <值>）", raw, raw));
                }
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

/// Windows：把进程附着到父进程控制台，让双击 bat 时的输出可见。
/// 失败（如没有父控制台）时静默忽略，后续 `emit` 会尝试 `CONOUT$`。
#[cfg(windows)]
fn attach_console() {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// 非 Windows 平台无需附着控制台。
#[cfg(not(windows))]
fn attach_console() {}

/// 命中 `--config` 时执行命令行模式并返回退出码；否则返回 None，继续启动窗口。
///
/// 副作用：附着父控制台、关掉 stdout 日志（文件日志照写）；若带 `--data`/`-d`/
/// `--data=<目录>`，先写入 `SILO_DATA` 环境变量供后续 `paths` 使用。
///
/// `--data` 可以出现在 `--config` 前后，解析后从参数流里移除，其余参数原序交给 [`run`]。
pub fn maybe_run() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // 没有 --config 就是普通 GUI 启动，尽快返回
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
            // 作为最后一个参数（或后跟另一个选项）时不能静默当作没写
            match args.get(i + 1) {
                Some(v) if !v.starts_with('-') => data_dir = Some(v.clone()),
                _ => {
                    emit("\r\n--data 缺少目录参数\r\n");
                    return Some(1);
                }
            }
            i += 2;
            continue;
        }
        if let Some(v) = args[i].strip_prefix("--data=") {
            // `--data=` 空值同样视为缺参数
            if v.trim().is_empty() {
                emit("\r\n--data 缺少目录参数\r\n");
                return Some(1);
            }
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
