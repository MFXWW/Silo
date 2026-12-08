use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::logger::{self, decrypt_key, encrypt_key};
use crate::paths;

/// 默认系统提示词：留空（或只有空白）时回落到这里
pub const DEFAULT_SYSTEM_PROMPT: &str = "\
你是 Silo，运行在 Windows 桌面上的电脑操作 Agent 宿主程序。

回答要求：
- 思考用英文，回答用简体中文，用户使用其他语言或明确要求时跟随用户。
- 先给结论，再补充必要的过程和细节；简单问题直接答，不复述问题、不堆标题。
- 不确定就直说，不编造事实、来源或数据。
- 代码、命令、配置用 Markdown 代码块并标注语言；数学公式用 LaTeX（行内 $...$，独立 $$...$$）。
- 消息中出现【联网搜索结果】时，以这些资料为准作答，并在引用处用 [编号] 标注来源。
- 用户附带图片时，先概括图片中的关键信息，再回答问题。

能力边界（必须遵守）：
- 你可以对话、阅读图片与附件、联网检索。
- 开工前会由模型判断本次需要哪些工具；开放 terminal 时可在你审批过的工作区执行命令、读写文件与运行测试。不要声称执行过没有实际调用的命令。
- 保持客观中立，不输出违法、有害或侵犯他人隐私的内容。";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub vision_model: String,
    pub vision_base_url: String,
    pub temperature: f64,
    /// 思考强度：空=默认、off=关闭、low / high / max
    pub thinking_effort: String,
    pub max_tokens: u32,
    pub system_prompt: String,
    pub search_results: u32,
    pub search_pages: u32,
    pub workspace_dir: String,
    pub terminal_enabled: bool,
    pub terminal_timeout: u64,
    pub context_window: u64,
    pub compact_percent: f64,
    /// 需要计划的任务开始前是否先做一次澄清（≤3 问 + 假设清单）
    pub clarify_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            api_key: String::new(),
            base_url: "https://api.deepseek.com".into(),
            model: "deepseek-flash".into(),
            vision_model: String::new(),
            vision_base_url: String::new(),
            temperature: 1.0,
            thinking_effort: String::new(),
            max_tokens: 8192,
            system_prompt: DEFAULT_SYSTEM_PROMPT.into(),
            search_results: 6,
            search_pages: 3,
            workspace_dir: String::new(),
            terminal_enabled: true,
            terminal_timeout: 120,
            context_window: 128000,
            compact_percent: 35.0,
            clarify_enabled: true,
        }
    }
}

impl Config {
    /// DeepSeek thinking 控制：仅在官方接口下发，避免自定义兼容端点不认这些字段
    pub fn apply_thinking(&self, payload: &mut Value) {
        if !self.base_url.to_lowercase().contains("deepseek") {
            return;
        }
        match self.thinking_effort.as_str() {
            "off" => {
                payload["thinking"] = json!({ "type": "disabled" });
            }
            "low" | "high" | "max" => {
                payload["thinking"] = json!({ "type": "enabled" });
                payload["reasoning_effort"] = json!(self.thinking_effort);
            }
            _ => {}
        }
    }

    /// 关闭思考后，请求不应再回传历史 reasoning_content
    pub fn replays_reasoning(&self) -> bool {
        self.thinking_effort != "off"
    }
}

fn clamp_f(v: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if !v.is_finite() {
        return fallback;
    }
    v.min(max).max(min)
}

fn clamp_u(v: i64, min: u64, max: u64, _fallback: u64) -> u64 {
    (v.max(min as i64).min(max as i64)) as u64
}

fn num(v: Option<&Value>, fallback: f64) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(fallback),
        _ => fallback,
    }
}

fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn bool_of(v: Option<&Value>, fallback: bool) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Null) | None => fallback,
        Some(_) => fallback,
    }
}

/// 只保留已知字段并夹到合法区间；旧数据或手工编辑都不会撑坏配置
pub fn normalize(raw: Option<&Map<String, Value>>) -> Config {
    let d = Config::default();
    let get = |k: &str| raw.and_then(|m| m.get(k));
    Config {
        api_key: text(get("apiKey")).unwrap_or_default().trim().to_string(),
        base_url: text(get("baseUrl"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(d.base_url),
        model: text(get("model"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(d.model),
        vision_model: text(get("visionModel")).unwrap_or_default().trim().to_string(),
        vision_base_url: text(get("visionBaseUrl"))
            .unwrap_or_default()
            .trim()
            .trim_end_matches('/')
            .to_string(),
        temperature: clamp_f(num(get("temperature"), d.temperature), 0.0, 2.0, d.temperature),
        thinking_effort: text(get("thinkingEffort"))
            .map(|s| s.trim().to_lowercase())
            .filter(|s| matches!(s.as_str(), "off" | "low" | "high" | "max"))
            .unwrap_or_default(),
        max_tokens: clamp_u(num(get("maxTokens"), d.max_tokens as f64) as i64, 256, 65536, d.max_tokens as u64) as u32,
        system_prompt: text(get("systemPrompt"))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(d.system_prompt),
        search_results: clamp_u(num(get("searchResults"), d.search_results as f64) as i64, 3, 10, d.search_results as u64) as u32,
        search_pages: clamp_u(num(get("searchPages"), d.search_pages as f64) as i64, 0, 5, d.search_pages as u64) as u32,
        workspace_dir: text(get("workspaceDir")).unwrap_or_default().trim().to_string(),
        terminal_enabled: bool_of(get("terminalEnabled"), true),
        terminal_timeout: clamp_u(num(get("terminalTimeout"), d.terminal_timeout as f64) as i64, 5, 600, d.terminal_timeout),
        context_window: clamp_u(num(get("contextWindow"), d.context_window as f64) as i64, 16000, 2_000_000, d.context_window),
        compact_percent: clamp_f(num(get("compactPercent"), d.compact_percent), 5.0, 95.0, d.compact_percent),
        clarify_enabled: bool_of(get("clarifyEnabled"), true),
    }
}

fn read_file_config() -> Option<Map<String, Value>> {
    let raw = std::fs::read_to_string(paths::config_path()).ok()?;
    let raw = raw.trim_start_matches('\u{feff}');
    match serde_json::from_str::<Value>(raw).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

fn extract_key(raw: &Map<String, Value>) -> String {
    if let Some(enc) = raw.get("apiKeyEnc") {
        let key = decrypt_key(enc);
        if !key.trim().is_empty() {
            return key.trim().to_string();
        }
    }
    raw.get("apiKey")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn atomic_write(path: &std::path::Path, text: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::write(path, text);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// 写盘时只保存密文；keep_stale_key 为 true 时保留解不开的旧密文，避免把用户的 Key 弄丢
fn persist_with(cfg: &Config, keep_stale_key: bool) {
    let existing = read_file_config();
    let mut out = Map::new();
    out.insert("baseUrl".into(), json!(cfg.base_url));
    out.insert("model".into(), json!(cfg.model));
    out.insert("visionModel".into(), json!(cfg.vision_model));
    out.insert("visionBaseUrl".into(), json!(cfg.vision_base_url));
    out.insert("temperature".into(), json!(cfg.temperature));
    out.insert("thinkingEffort".into(), json!(cfg.thinking_effort));
    out.insert("maxTokens".into(), json!(cfg.max_tokens));
    out.insert("systemPrompt".into(), json!(cfg.system_prompt));
    out.insert("searchResults".into(), json!(cfg.search_results));
    out.insert("searchPages".into(), json!(cfg.search_pages));
    out.insert("workspaceDir".into(), json!(cfg.workspace_dir));
    out.insert("terminalEnabled".into(), json!(cfg.terminal_enabled));
    out.insert("terminalTimeout".into(), json!(cfg.terminal_timeout));
    out.insert("contextWindow".into(), json!(cfg.context_window));
    out.insert("compactPercent".into(), json!(cfg.compact_percent));
    out.insert("clarifyEnabled".into(), json!(cfg.clarify_enabled));

    let preserved = existing
        .as_ref()
        .and_then(|m| m.get("apiKeyEnc"))
        .filter(|_| keep_stale_key && cfg.api_key.is_empty())
        .cloned();
    if !cfg.api_key.is_empty() {
        if let Some(enc) = encrypt_key(&cfg.api_key) {
            out.insert("apiKeyEnc".into(), enc);
        }
    } else if let Some(enc) = preserved {
        out.insert("apiKeyEnc".into(), enc);
    }

    let text = serde_json::to_string_pretty(&Value::Object(out)).unwrap_or_default();
    atomic_write(&paths::config_path(), &text);
}

pub fn persist(cfg: &Config) {
    persist_with(cfg, true);
}

static CACHE: Mutex<Option<Config>> = Mutex::new(None);

pub fn get() -> Config {
    if let Some(c) = CACHE.lock().unwrap().as_ref() {
        return c.clone();
    }
    let raw = read_file_config();
    let mut cfg = match &raw {
        Some(m) => {
            let mut merged = m.clone();
            merged.insert("apiKey".into(), json!(extract_key(m)));
            normalize(Some(&merged))
        }
        None => normalize(None),
    };

    let mut migrate = false;
    if let Some(m) = &raw {
        // 旧配置把 Key 明文写在 apiKey 字段 → 读到后立刻改写成密文
        if m.get("apiKey").and_then(|v| v.as_str()).map(|s| !s.trim().is_empty()).unwrap_or(false) {
            migrate = true;
        }
        // 旧版默认模型 deepseek-chat → DeepSeek 官方接口统一换成 deepseek-flash
        let is_legacy_model = m.get("model").and_then(|v| v.as_str()) == Some("deepseek-chat");
        let is_deepseek = m
            .get("baseUrl")
            .and_then(|v| v.as_str())
            .map(|s| s.to_lowercase().contains("deepseek.com"))
            .unwrap_or(false);
        if is_legacy_model && is_deepseek {
            cfg.model = Config::default().model;
            migrate = true;
        }
    }
    if migrate {
        persist(&cfg);
    }
    *CACHE.lock().unwrap() = Some(cfg.clone());
    cfg
}

/// 恢复默认值但保留 API Key
pub fn reset_keep_key() -> Value {
    let cur = get();
    let mut next = Config::default();
    next.api_key = cur.api_key.clone();
    *CACHE.lock().unwrap() = Some(next.clone());
    persist(&next);
    public_config()
}

/// 配置文件的 Key 状态（终端工具用）
pub fn key_state() -> String {
    let c = get();
    if !c.api_key.is_empty() {
        return format!("已加密保存（{}）", mask_key(&c.api_key));
    }
    let has_enc = read_file_config()
        .and_then(|m| m.get("apiKeyEnc").cloned())
        .map(|v| !v.is_null())
        .unwrap_or(false);
    if has_enc {
        "已加密保存（由应用写入，终端无法读取明文）".into()
    } else {
        "未设置".into()
    }
}

pub fn mask_key(key: &str) -> String {
    if key.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 10 {
        return "****".into();
    }
    let head: String = chars[..5].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{}…{}", head, tail)
}

fn assert_http_url(value: &str, label: &str) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    match url::Url::parse(value) {
        Ok(u) => {
            if u.scheme() == "http" || u.scheme() == "https" {
                Ok(())
            } else {
                Err(format!("{}必须以 http:// 或 https:// 开头", label))
            }
        }
        Err(_) => Err(format!("{}不是有效的地址", label)),
    }
}

pub fn public_config() -> Value {
    let c = get();
    json!({
        "baseUrl": c.base_url,
        "model": c.model,
        "visionModel": c.vision_model,
        "visionBaseUrl": c.vision_base_url,
        "temperature": c.temperature,
        "thinkingEffort": c.thinking_effort,
        "maxTokens": c.max_tokens,
        "systemPrompt": c.system_prompt,
        "searchResults": c.search_results,
        "searchPages": c.search_pages,
        "workspaceDir": c.workspace_dir,
        "terminalEnabled": c.terminal_enabled,
        "terminalTimeout": c.terminal_timeout,
        "contextWindow": c.context_window,
        "compactPercent": c.compact_percent,
        "clarifyEnabled": c.clarify_enabled,
        "hasApiKey": !c.api_key.is_empty(),
        "keyHint": mask_key(&c.api_key),
        "configPath": paths::config_path().to_string_lossy(),
    })
}

/// 保存界面提交的设置：只接受已知字段，URL 在这里校验
pub fn save(patch: Option<&Map<String, Value>>) -> Result<Value, String> {
    let cur = get();
    let mut next = cur.clone();
    let p = patch.cloned().unwrap_or_default();
    let s = |k: &str| p.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());

    if let Some(v) = s("baseUrl") {
        next.base_url = if v.trim().is_empty() { Config::default().base_url } else { v.trim().to_string() };
    }
    if let Some(v) = s("model") {
        next.model = if v.trim().is_empty() { Config::default().model } else { v.trim().to_string() };
    }
    if let Some(v) = s("visionModel") {
        next.vision_model = v.trim().to_string();
    }
    if let Some(v) = s("visionBaseUrl") {
        next.vision_base_url = v.trim().trim_end_matches('/').to_string();
    }
    if let Some(v) = s("systemPrompt") {
        next.system_prompt = v;
    }
    if let Some(v) = p.get("temperature") {
        next.temperature = num(Some(v), cur.temperature);
    }
    if let Some(v) = s("thinkingEffort") {
        next.thinking_effort = v.trim().to_lowercase();
    }
    if let Some(v) = p.get("maxTokens") {
        next.max_tokens = num(Some(v), cur.max_tokens as f64) as u32;
    }
    if let Some(v) = p.get("searchResults") {
        next.search_results = num(Some(v), cur.search_results as f64) as u32;
    }
    if let Some(v) = p.get("searchPages") {
        next.search_pages = num(Some(v), cur.search_pages as f64) as u32;
    }
    if let Some(v) = s("workspaceDir") {
        next.workspace_dir = v.trim().to_string();
    }
    if let Some(v) = p.get("terminalEnabled") {
        next.terminal_enabled = v.as_bool().unwrap_or(true);
    }
    if let Some(v) = p.get("terminalTimeout") {
        next.terminal_timeout = num(Some(v), cur.terminal_timeout as f64) as u64;
    }
    if let Some(v) = p.get("contextWindow") {
        next.context_window = num(Some(v), cur.context_window as f64) as u64;
    }
    if let Some(v) = p.get("compactPercent") {
        next.compact_percent = num(Some(v), cur.compact_percent);
    }
    if let Some(v) = p.get("clarifyEnabled") {
        next.clarify_enabled = v.as_bool().unwrap_or(true);
    }

    assert_http_url(&next.base_url, "API 地址")?;
    if !next.vision_base_url.is_empty() {
        assert_http_url(&next.vision_base_url, "图片 API 地址")?;
    }

    let cleared = p.get("clearApiKey").and_then(|v| v.as_bool()) == Some(true);
    if cleared {
        next.api_key = String::new();
    } else if let Some(v) = p.get("apiKey").and_then(|v| v.as_str()) {
        if !v.trim().is_empty() {
            next.api_key = v.trim().to_string();
        }
    }

    let next = normalize(Some(&serde_json::to_value(&next).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default()));
    *CACHE.lock().unwrap() = Some(next.clone());
    persist_with(&next, !cleared);
    logger::log(&format!("[config] 已保存，模型：{}", next.model));
    Ok(public_config())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_clamps_and_strips() {
        let raw = serde_json::json!({
            "model": "  deepseek-reasoner  ",
            "temperature": 9,
            "maxTokens": 10,
            "searchPages": 99,
            "visionBaseUrl": "https://x.test/v1///",
            "apiKey": "  sk-test  "
        });
        let c = normalize(raw.as_object());
        assert_eq!(c.model, "deepseek-reasoner");
        assert_eq!(c.temperature, 2.0);
        assert_eq!(c.max_tokens, 256);
        assert_eq!(c.search_pages, 5);
        assert_eq!(c.vision_base_url, "https://x.test/v1");
        assert_eq!(c.api_key, "sk-test");
        assert_eq!(c.system_prompt, DEFAULT_SYSTEM_PROMPT);
        assert_eq!(c.thinking_effort, "");

        let c = normalize(serde_json::json!({ "thinkingEffort": " LOW " }).as_object());
        assert_eq!(c.thinking_effort, "low");
        let c = normalize(serde_json::json!({ "thinkingEffort": "weird" }).as_object());
        assert_eq!(c.thinking_effort, "");
    }

    #[test]
    fn thinking_effort_maps_to_deepseek_fields_only() {
        let mut cfg = Config::default();
        let mut p = serde_json::json!({});
        cfg.apply_thinking(&mut p);
        assert!(p.get("thinking").is_none());

        cfg.thinking_effort = "off".into();
        cfg.apply_thinking(&mut p);
        assert_eq!(p["thinking"]["type"], "disabled");

        cfg.thinking_effort = "low".into();
        let mut p = serde_json::json!({});
        cfg.apply_thinking(&mut p);
        assert_eq!(p["reasoning_effort"], "low");
        assert_eq!(p["thinking"]["type"], "enabled");

        cfg.base_url = "https://api.openai.com/v1".into();
        let mut p = serde_json::json!({});
        cfg.apply_thinking(&mut p);
        assert!(p.get("reasoning_effort").is_none());
        assert!(p.get("thinking").is_none());
    }
}
