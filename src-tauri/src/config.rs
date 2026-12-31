//! 应用配置：定义 `Config`、读写 config.json、把配置注入到请求体。
//!
//! 字段分组：
//! - 模型接入：`apiKey` / `baseUrl` / `model` / `visionModel` / `visionBaseUrl`
//! - 采样与推理：`temperature` / `maxTokens` / `thinkingEffort`
//! - 提示词：`systemPrompt`（空则回落到 `DEFAULT_SYSTEM_PROMPT`）
//! - 联网检索：`searchResults` / `searchPages`
//! - 工作区与终端：`workspaceDir` / `terminalEnabled` / `terminalTimeout`
//! - 交互：`clarifyEnabled` / `approvalExplain`（审批前单独交给一个新模型解释命令意图，只解释不代批）
//!
//! 默认值集中在 `impl Default`；运行时唯一来源是 config.json（本模块不做环境变量覆盖）。
//! 读取后一律经 `normalize` 做白名单过滤 + 区间夹取：旧版本遗留键、手工编辑的未知键
//! 直接丢弃，非法数字回落到默认值，因此向后兼容靠「丢弃」而不是反序列化报错。
//!
//! API Key 以密文 `apiKeyEnc` 落盘；旧版明文 `apiKey` 在首次 `get()` 时自动迁移为密文。
//! `apply_*` 系列把配置注入请求 JSON：`thinking` / `reasoning_effort` 只在 baseUrl 含
//! "deepseek" 时下发，避免 OpenAI 兼容端点因未知字段直接报错。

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

/// 运行时配置快照。
///
/// serde 侧只用于内存序列化（`save` 里转 Value 再过 `normalize`）；磁盘读写走 `normalize`
/// 的手工字段映射，因此新增字段只需要同时改 `normalize` / `persist_with` / `public_config`。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    /// 主模型 API Key，明文只存在于内存；落盘时加密为 `apiKeyEnc`
    pub api_key: String,
    /// 主模型接口地址，默认 `https://api.deepseek.com`；也决定是否下发 thinking 字段
    pub base_url: String,
    /// 主模型名，默认 `deepseek-flash`
    pub model: String,
    /// 识图模型名；为空表示不支持图片输入
    pub vision_model: String,
    /// 识图接口地址；为空时沿用 `base_url`，保存前会去掉结尾 `/`
    pub vision_base_url: String,
    /// 采样温度，默认 1.0，合法范围 0.0–2.0
    pub temperature: f64,
    /// 思考强度：空=默认、off=关闭、low / high / max
    pub thinking_effort: String,
    /// 单次回复最大 token 数，默认 8192，范围 256–65536
    pub max_tokens: u32,
    /// 系统提示词；空白时回落到 `DEFAULT_SYSTEM_PROMPT`
    pub system_prompt: String,
    /// 每条查询取多少条搜索结果，默认 6，范围 3–10
    pub search_results: u32,
    /// 每次检索抓取多少篇网页正文，默认 3，范围 0–5
    pub search_pages: u32,
    /// 终端命令与文件操作的默认工作区；为空由前端/用户选择
    pub workspace_dir: String,
    /// 是否允许模型调用终端工具，默认开启
    pub terminal_enabled: bool,
    /// 单条终端命令超时（秒），默认 120，范围 5–600
    pub terminal_timeout: u64,
    /// 需要计划的任务开始前是否先做一次澄清（≤3 问 + 假设清单）
    pub clarify_enabled: bool,
    /// 每条需要审批的命令是否单独交给一个新模型调用解释意图（只显示说明，不替用户批准）
    pub approval_explain: bool,
}

/// 全部默认值集中在这里，`normalize` 缺字段时也取这里的值。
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
            clarify_enabled: true,
            approval_explain: true,
        }
    }
}

impl Config {
    /// 把思考强度写进请求体（原地修改 `payload`，无返回值）。
    ///
    /// - `thinking_effort = "off"` → `thinking.type = "disabled"`
    /// - `low|high|max` → `thinking.type = "enabled"` + `reasoning_effort = <强度>`
    /// - 空值或非法值 → 不写任何字段（交给服务端默认行为）
    ///
    /// 前置条件：`base_url` 小写后含 "deepseek"；否则直接返回，避免第三方兼容端点
    /// 因不认识的字段返回 400。判定统一走 `is_deepseek`，与 `get()` 的旧模型迁移保持一致。
    pub fn apply_thinking(&self, payload: &mut Value) {
        if !is_deepseek(&self.base_url) {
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

    /// 回放历史消息时是否附带 `reasoning_content`。
    ///
    /// 关闭思考（`off`）时返回 false，因为部分接口拒绝在 non-thinking 请求里
    /// 收到 reasoning_content；其余情况返回 true 以保留上下文。
    pub fn replays_reasoning(&self) -> bool {
        self.thinking_effort != "off"
    }
}

/// 判断地址是否指向 DeepSeek（小写后含 "deepseek"）。
///
/// `apply_thinking` 的字段注入与 `get()` 的旧默认模型迁移必须用同一判定，
/// 避免出现「注入 thinking 却不迁移模型」这类前后不一致。
fn is_deepseek(base_url: &str) -> bool {
    base_url.to_lowercase().contains("deepseek")
}

/// 浮点夹取：非有限值（NaN/±inf）直接回落 `fallback`，否则夹到 [min, max]。
fn clamp_f(v: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if !v.is_finite() {
        return fallback;
    }
    v.min(max).max(min)
}

/// 整数夹取：先夹到 [min, max] 再转 `u64`；调用方负责保证值不是负数语义。
fn clamp_u(v: i64, min: u64, max: u64) -> u64 {
    (v.max(min as i64).min(max as i64)) as u64
}

/// 宽松取数：JSON 数字取 f64，字符串尝试 trim 后解析，其余（缺失/布尔/对象）用 `fallback`。
fn num(v: Option<&Value>, fallback: f64) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(fallback),
        _ => fallback,
    }
}

/// 仅当值是非空字符串时才返回 `Some`；数字等其他类型视为缺失。
fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(|v| v.as_str()).map(|s| s.to_string())
}

/// 严格取布尔：只接受 JSON `true/false` 与字符串 `"true"` / `"false"` / `"1"` / `"0"`
/// （大小写不敏感）；缺失、null 及其他类型/内容一律用 `fallback`。
///
/// 前端有些地方会把布尔当字符串传（如 `"false"`），若只认 JSON 布尔会被误判为 true。
fn bool_of(v: Option<&Value>, fallback: bool) -> bool {
    v.and_then(parse_bool).unwrap_or(fallback)
}

/// 把单个 JSON 值解析成布尔；无法识别时返回 `None`（由调用方决定默认值）。
fn parse_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// 把任意来源的 JSON 对象规范化为合法 `Config`（纯函数，不读写磁盘/缓存）。
///
/// 规则：
/// - 只认已知键，未知键与旧版本遗留键被静默丢弃（这就是向后兼容策略）
/// - 字符串 trim；为空则回落默认值（`baseUrl` / `model` / `systemPrompt`）
/// - 数字夹到合法区间（见各字段注释），非有限值回落默认
/// - `thinkingEffort` 只接受 off/low/high/max，其余一律变为空串
/// - 布尔接受 `true/false` 与 `"true"/"false"/"1"/"0"`，无法识别时回落默认
///
/// 返回的新 `Config` 可安全写回磁盘或注入请求。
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
        max_tokens: clamp_u(num(get("maxTokens"), d.max_tokens as f64) as i64, 256, 65536) as u32,
        system_prompt: text(get("systemPrompt"))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(d.system_prompt),
        search_results: clamp_u(num(get("searchResults"), d.search_results as f64) as i64, 3, 10) as u32,
        search_pages: clamp_u(num(get("searchPages"), d.search_pages as f64) as i64, 0, 5) as u32,
        workspace_dir: text(get("workspaceDir")).unwrap_or_default().trim().to_string(),
        terminal_enabled: bool_of(get("terminalEnabled"), true),
        terminal_timeout: clamp_u(num(get("terminalTimeout"), d.terminal_timeout as f64) as i64, 5, 600),
        clarify_enabled: bool_of(get("clarifyEnabled"), true),
        approval_explain: bool_of(get("approvalExplain"), true),
    }
}

/// 读取 config.json 并返回顶层对象。
///
/// 返回 `None` 的情形：文件不存在、读取失败、JSON 非法、顶层不是对象。
/// 会去掉 UTF-8 BOM，避免 Windows 记事本保存后解析失败。
fn read_file_config() -> Option<Map<String, Value>> {
    let raw = std::fs::read_to_string(paths::config_path()).ok()?;
    let raw = raw.trim_start_matches('\u{feff}');
    match serde_json::from_str::<Value>(raw).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// 从磁盘配置中取出 API Key：优先解密 `apiKeyEnc`，解密结果为空才回落到旧版明文 `apiKey`。
///
/// 副作用：调用 DPAPI 解密（`logger::decrypt_key`）。解密失败时返回明文或空串。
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

/// 尽量原子的写文件：先写唯一临时文件再 rename 覆盖目标。
///
/// 临时名带 pid 与纳秒时间戳，避免两个实例同时保存时互相覆盖对方的临时文件。
/// rename 失败（如目标被占用）时退化为直接覆盖写 + 删除临时文件。
/// 所有错误都被吞掉：配置写失败不应让保存流程崩溃。
fn atomic_write(path: &std::path::Path, text: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), stamp));
    if std::fs::write(&tmp, text).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::write(path, text);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// 把 `cfg` 写入 config.json，永不写明文 Key。
///
/// 字段以固定键名逐个写入（白名单，未知字段不会落盘）。Key 处理：
/// - `cfg.api_key` 非空且加密成功 → 写入新的 `apiKeyEnc`
/// - `cfg.api_key` 非空但加密失败 → 保留磁盘上的旧密文（若有）并记录警告，避免重启后丢 Key
/// - `cfg.api_key` 为空且 `keep_stale_key` 为 true → 原样保留磁盘上的旧密文
///   （场景：用户只改了其他设置，此时内存里 Key 可能没解出来，保留旧密文避免丢 Key）
/// - 其余情况不写 `apiKeyEnc`
///
/// 副作用：加密（DPAPI）、写盘与日志。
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
    out.insert("clarifyEnabled".into(), json!(cfg.clarify_enabled));
    out.insert("approvalExplain".into(), json!(cfg.approval_explain));

    let old_enc = existing.as_ref().and_then(|m| m.get("apiKeyEnc")).cloned();
    if !cfg.api_key.is_empty() {
        match encrypt_key(&cfg.api_key) {
            Some(enc) => {
                out.insert("apiKeyEnc".into(), enc);
            }
            None => {
                // 加密失败不能静默丢 Key：退回磁盘上的旧密文，并记录警告
                logger::log("[config] API Key 加密失败，保留磁盘上的旧密文");
                if let Some(enc) = old_enc.clone().filter(|v| !v.is_null()) {
                    out.insert("apiKeyEnc".into(), enc);
                }
            }
        }
    } else if let Some(enc) = old_enc.filter(|_| keep_stale_key) {
        out.insert("apiKeyEnc".into(), enc);
    }

    let text = serde_json::to_string_pretty(&Value::Object(out)).unwrap_or_default();
    atomic_write(&paths::config_path(), &text);
}

/// 保存配置到磁盘（保留解不开的旧密文）。调用方需自行保证 `cfg` 已规范化。
pub fn persist(cfg: &Config) {
    persist_with(cfg, true);
}

/// 进程内配置缓存。`get()` 命中后不再读盘；`save` / `reset_keep_key` 负责刷新。
static CACHE: Mutex<Option<Config>> = Mutex::new(None);

/// 读取当前配置（带进程内缓存，返回副本）。
///
/// 首次调用：读 config.json → 解密 `apiKeyEnc` 合并为 `apiKey` → `normalize` 白名单过滤。
/// 同时做两项迁移（有变更才回写磁盘）：
/// 1. 旧版明文 `apiKey` → 加密为 `apiKeyEnc`
/// 2. baseUrl 是 DeepSeek 且模型为旧默认 `deepseek-chat` → 换成当前默认模型
///
/// 副作用：可能读盘、解密、写盘；加锁失败会 panic（缓存 Mutex 无中毒恢复）。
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
        // 与 apply_thinking 共用 is_deepseek，避免两处判定口径不一致
        let deepseek = m
            .get("baseUrl")
            .and_then(|v| v.as_str())
            .map(is_deepseek)
            .unwrap_or(false);
        if is_legacy_model && deepseek {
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

/// 恢复全部默认值，但保留当前 API Key。
///
/// 副作用：刷新缓存、写盘。返回给前端的公开配置（含 `hasApiKey` / `keyHint`）。
pub fn reset_keep_key() -> Value {
    let cur = get();
    let mut next = Config::default();
    next.api_key = cur.api_key.clone();
    *CACHE.lock().unwrap() = Some(next.clone());
    persist(&next);
    public_config()
}

/// 给终端工具展示的 Key 状态文案。
///
/// 能读出明文时返回掩码；只有密文无法解密时说明「终端无法读取明文」；都没有则「未设置」。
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

/// 掩码展示 Key：前 5 位 + `…` + 后 4 位；长度 ≤10 时整体替换为 `****`。
///
/// 按字符而非字节处理，避免把多字节字符切成非法 UTF-8。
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

/// 校验地址必须是 http:// 或 https://；空串视为合法（表示未配置）。
///
/// # Errors
/// 无法解析或协议不符时返回中文提示，`label` 用于区分「API 地址」与「图片 API 地址」。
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

/// 返回给前端渲染的配置 JSON：不含任何明文 Key，只给 `hasApiKey` 与掩码 `keyHint`，
/// 附带配置文件路径便于界面提示。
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
        "clarifyEnabled": c.clarify_enabled,
        "approvalExplain": c.approval_explain,
        "hasApiKey": !c.api_key.is_empty(),
        "keyHint": mask_key(&c.api_key),
        "configPath": paths::config_path().to_string_lossy(),
    })
}

/// 保存界面提交的设置补丁（局部更新，未给出的字段保持原值）。
///
/// 只识别 `public_config` 暴露的键，其余静默忽略；空 `baseUrl` / `model` 回落默认值。
/// Key 处理：`clearApiKey=true` 清空；否则仅当 `apiKey` 非空白才覆盖。
/// 写入前对 `baseUrl` / `visionBaseUrl` 做协议校验，最后整体过一次 `normalize` 夹取范围。
///
/// 副作用：刷新缓存、写 config.json、写日志。
/// # Errors
/// 地址非法时返回中文错误串（此时内存与磁盘都未改动）。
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
    // 严格解析布尔：前端传字符串 "false" 时也必须识别为 false，其余非法值走默认 true
    if let Some(v) = p.get("terminalEnabled") {
        next.terminal_enabled = bool_of(Some(v), true);
    }
    if let Some(v) = p.get("terminalTimeout") {
        next.terminal_timeout = num(Some(v), cur.terminal_timeout as f64) as u64;
    }
    if let Some(v) = p.get("clarifyEnabled") {
        next.clarify_enabled = bool_of(Some(v), true);
    }
    if let Some(v) = p.get("approvalExplain") {
        next.approval_explain = bool_of(Some(v), true);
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

    /// 防止规范化退化：验证 trim、区间夹取、结尾 `/` 清理、非法 thinkingEffort 被清空，
    /// 以及缺失 systemPrompt 时回落到默认提示词。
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

    /// 防止 thinking 字段误发：验证只有 DeepSeek 地址才注入 thinking / reasoning_effort，
    /// 且 off 与 low 生成的结构正确；换成 OpenAI 地址后两个字段都必须缺席。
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
