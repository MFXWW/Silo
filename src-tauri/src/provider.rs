//! 模型接口（OpenAI 兼容 `/chat/completions`）的 HTTP 调用与响应解析。
//!
//! - 请求体由调用方（`agent/engine.rs`、`agent/task.rs`、`agent/prompt.rs`）组装，
//!   这里只负责加鉴权头发出去并映射错误；
//! - 流式：[`stream_completion`] 解析 SSE（`data: {json}` 行、空行分隔事件、
//!   `[DONE]` 结束），逐条回调给上层解析 delta；
//! - 非流式：[`request_json`] + [`message_content`] 取 `choices[0].message.content`；
//! - 所有等待都可被 [`Cancel`] 打断；429/5xx/网络错误在「尚未吐字」时自动重试一次。

use std::sync::OnceLock;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;

use crate::cancel::Cancel;
use crate::config::Config;

/// 自动重试前的等待时间：给瞬时 429/网络抖动一点缓冲
const RETRY_DELAY_MS: u64 = 800;

/// 流式读取的空闲超时：这么久没收到任何字节就放弃，避免连接建立后服务端
/// 不说话导致永久挂起（超时按可重试错误返回）
const STREAM_IDLE_TIMEOUT_MS: u64 = 120_000;

/// 流式读取的总超时：防止服务端持续慢速吐字把一次请求无限拖长
const STREAM_TOTAL_TIMEOUT_MS: u64 = 600_000;

/// 服务端返回的错误：状态码 + 从响应体提取的错误消息
#[derive(Debug, Clone)]
pub struct ApiError {
    /// HTTP 状态码，[`PErr::friendly`] 按它分派提示文案
    pub status: u16,
    /// 响应体 `error.message` / `message`；取不到时为正文前 300 字符
    pub message: String,
}

/// 模型接口调用错误的统一类型，UI 层只拿 [`PErr::friendly`] 的文案
#[derive(Debug, Clone)]
pub enum PErr {
    /// 服务端返回非 2xx（已解析出状态码与错误消息）
    Api(ApiError),
    /// 调用方主动取消（用户点停止、任务被中断）
    Cancelled,
    /// 请求超时（`request_chat` 的 `timeout_ms` 或流式读取的空闲/总超时）
    Timeout,
    /// 连接失败、TLS 错误、读流中断等底层错误，保留原始英文消息
    Net(String),
}

impl PErr {
    /// 是否属于「用户主动取消」；上层靠它区分「出错」与「正常停止」
    pub fn is_cancelled(&self) -> bool {
        matches!(self, PErr::Cancelled)
    }
}

/// 显示给用户的友好文案（`format!` / 日志里直接用 `{}`）
impl std::fmt::Display for PErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.friendly())
    }
}

impl PErr {
    /// 与 Electron 版逐字一致的错误文案
    ///
    /// 401/402/429/5xx 给出固定中文提示，400 附带服务端原因；
    /// `Net` 分支把底层网络错误归为「无法连接」：既兼容 Node 时代的
    /// fetch failed / ENOTFOUND，也覆盖 reqwest 的 connect / dns / timed out；
    /// 其余消息原样返回。
    pub fn friendly(&self) -> String {
        match self {
            PErr::Api(e) => match e.status {
                401 => "API Key 无效".into(),
                402 => "账户余额不足".into(),
                429 => "请求过于频繁（429）".into(),
                400 => format!("请求被拒：{}", e.message),
                s if s >= 500 => format!("模型服务异常（{}）", s),
                s => format!("请求失败（{}）：{}", s, e.message),
            },
            PErr::Timeout => "请求超时".into(),
            PErr::Cancelled => "已中断".into(),
            PErr::Net(m) => {
                let lower = m.to_lowercase();
                // Node 时代的错误码 + reqwest/hyper 的连接类错误（DNS、CONNECT、超时）
                // 统一提示检查网络；reqwest 的 Display 本身只有「error sending request」
                // ，具体原因由 net_error 拼进消息后在这里匹配。
                if [
                    "fetch failed",
                    "enotfound",
                    "econnreset",
                    "econnrefused",
                    "etimedout",
                    "connect",
                    "dns",
                    "timed out",
                    "sending request",
                ]
                .iter()
                .any(|k| lower.contains(k))
                {
                    "无法连接 API，请检查网络或地址".into()
                } else if m.is_empty() {
                    "未知错误".into()
                } else {
                    m.clone()
                }
            }
        }
    }

    /// 是否值得自动重试：429 与 5xx、网络错误、流式空闲/总超时可以；
    /// 取消与其余 4xx 重试也没用，直接上抛。
    /// 注意：只有 [`stream_completion`] 使用本判断，未吐字前的超时重试一次是安全的。
    fn retriable(&self) -> bool {
        match self {
            PErr::Api(e) => e.status == 429 || e.status >= 500,
            PErr::Net(_) => true,
            PErr::Timeout => true,
            _ => false,
        }
    }
}

/// 把 reqwest 的底层错误转成 [`PErr`]。
///
/// - 超时（`is_timeout`）单独归为 [`PErr::Timeout`]；
/// - 连接失败（`is_connect`）补一个 `connect error` 标记；
/// - reqwest 的 `Display` 只有「error sending request for url」，真实原因（DNS、
///   TCP、TLS）在 source 链里，这里逐层拼进消息，供 [`PErr::friendly`] 按关键字识别。
fn net_error(e: reqwest::Error) -> PErr {
    if e.is_timeout() {
        return PErr::Timeout;
    }
    let mut msg = e.to_string();
    if e.is_connect() && !msg.to_lowercase().contains("connect") {
        msg.push_str(": connect error");
    }
    let mut src = std::error::Error::source(&e);
    while let Some(s) = src {
        let part = s.to_string();
        if !part.is_empty() && !msg.contains(&part) {
            msg.push_str(": ");
            msg.push_str(&part);
        }
        src = std::error::Error::source(s);
    }
    PErr::Net(msg)
}


/// 拼出完整接口地址：先去掉 base_url 末尾的 `/`，
/// 若用户把完整 `.../chat/completions` 填进来也先剥掉，再追加 `path`。
///
/// 例：`https://api.deepseek.com/v1/` + `/chat/completions`
/// → `https://api.deepseek.com/v1/chat/completions`。
pub fn api_url(base_url: &str, path: &str) -> String {
    let mut b = base_url.trim().trim_end_matches('/').to_string();
    let lower = b.to_lowercase();
    if lower.ends_with("/chat/completions") {
        b.truncate(b.len() - "/chat/completions".len());
    }
    format!("{}{}", b, path)
}

/// 全局复用的 reqwest 客户端：开启 gzip、空闲连接保活 90 秒，
/// 避免每个请求重新握手 TLS。构建失败时退化为默认客户端（仍可用，只是没有这些调优）。
pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .gzip(true)
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_default()
    })
}

/// 从错误响应体里取可读消息：优先 `error.message`，其次顶层 `message`；
/// 不是 JSON 时取正文前 300 个字符（按字符而非字节，避免截断中文）。
fn extract_message(body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        if let Some(m) = v
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .or_else(|| v.get("message").and_then(|m| m.as_str()))
        {
            return m.to_string();
        }
    }
    body.chars().take(300).collect()
}

/// 发一次聊天补全请求；非 2xx 转成 [`ApiError`]。
///
/// - `timeout_ms = 0` 表示不在发请求阶段设超时（调用方自己用 `cancel` 兜底）；
///   流式调用会传入 [`STREAM_IDLE_TIMEOUT_MS`] 限制等待响应头的时间；
/// - `cancel` 与请求竞争，取消时立即返回 [`PErr::Cancelled`]；
/// - 鉴权头固定为 `Bearer <api_key>`，key 为空也会发出，由服务端返回 401。
///
/// Err：取消、超时、网络错误、服务端非 2xx。
pub async fn request_chat(
    cfg: &Config,
    payload: &Value,
    cancel: &Cancel,
    timeout_ms: u64,
) -> Result<reqwest::Response, PErr> {
    if cancel.is_cancelled() {
        return Err(PErr::Cancelled);
    }
    let req = client()
        .post(api_url(&cfg.base_url, "/chat/completions"))
        .header("Content-Type", "application/json")
        .header("Authorization", format!("Bearer {}", cfg.api_key))
        .json(payload)
        .send();

    let res = if timeout_ms > 0 {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(PErr::Cancelled),
            r = tokio::time::timeout(Duration::from_millis(timeout_ms), req) => match r {
                Ok(v) => v,
                Err(_) => return Err(PErr::Timeout),
            },
        }
    } else {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(PErr::Cancelled),
            r = req => r,
        }
    };

    let res = res.map_err(net_error)?;
    // 非 2xx：先读出响应体，尽量从 JSON 里提取服务端错误消息
    if !res.status().is_success() {
        let status = res.status().as_u16();
        let body = res.text().await.unwrap_or_default();
        return Err(PErr::Api(ApiError {
            status,
            message: extract_message(&body),
        }));
    }
    Ok(res)
}

/// 发请求并解析 JSON（非流式辅助任务用）。
///
/// 读取响应体同样可被 `cancel` 打断；响应不是合法 JSON 时归为 [`PErr::Net`]
/// （错误原文保留在消息里，`friendly()` 会原样展示）。
pub async fn request_json(
    cfg: &Config,
    payload: &Value,
    cancel: &Cancel,
    timeout_ms: u64,
) -> Result<Value, PErr> {
    let res = request_chat(cfg, payload, cancel, timeout_ms).await?;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(PErr::Cancelled),
        r = res.json::<Value>() => r.map_err(net_error),
    }
}

/// 把 `pending` 中已完整的 UTF-8 前缀解码进 `out`；不完整的尾部字节保留，
/// 等待下一个网络分片补齐。只有真正的非法字节才会按 lossy 语义替换为 U+FFFD。
///
/// 前提：`pending` 必须是「尚未解码的尾巴+新分片」，调用方不能自己先做 lossy 转换。
fn drain_utf8(pending: &mut Vec<u8>, out: &mut String) {
    loop {
        match std::str::from_utf8(pending) {
            Ok(s) => {
                out.push_str(s);
                pending.clear();
                return;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    if let Ok(s) = std::str::from_utf8(&pending[..valid]) {
                        out.push_str(s);
                    }
                    pending.drain(..valid);
                }
                match e.error_len() {
                    // 尾部是一个被切断的多字节序列：保留，等下一片
                    None => return,
                    // 真非法序列：吃掉这段并补一个替换字符
                    Some(n) => {
                        out.push('\u{FFFD}');
                        pending.drain(..n);
                    }
                }
            }
        }
    }
}

/// 分发一个 SSE 事件：事件内多行 `data:` 已用 `\n` 拼好。
///
/// `[DONE]` 返回 `true` 表示流结束；空载荷或非法 JSON 忽略，返回 `false`。
/// 非 `data:` 行（`event:` / `id:` / 注释）由调用方在聚合阶段丢弃。
fn dispatch_sse_data(data: &str, on_event: &mut dyn FnMut(&Value)) -> bool {
    let data = data.trim();
    if data.is_empty() {
        return false;
    }
    if data == "[DONE]" {
        return true;
    }
    if let Ok(v) = serde_json::from_str::<Value>(data) {
        on_event(&v);
    }
    false
}

/// 读取上游 SSE 流，逐条回调；未吐字前允许重试一次。
///
/// - `on_event` 收到每个完整 SSE 事件（多行 `data:` 以 `\n` 拼接后解析）的 JSON，由上层解析；
/// - 遇到 `[DONE]` 或流自然结束返回 `Ok(())`；
/// - 已经回调过任何事件（`received`）就不再重试，避免重复输出；
/// - 网络分片按 UTF-8 边界缓冲（[`drain_utf8`]），不会把汉字截成替换字符；
/// - 空闲超过 [`STREAM_IDLE_TIMEOUT_MS`]（包括等待响应头）或总时长超过
///   [`STREAM_TOTAL_TIMEOUT_MS`] 返回可重试的 [`PErr::Timeout`]，
///   避免服务端不说话时永久挂起。
///
/// Err：取消、超时、网络错误、非 2xx、重试后仍失败。
pub async fn stream_completion<F>(
    cfg: &Config,
    payload: &Value,
    cancel: &Cancel,
    on_event: &mut F,
) -> Result<(), PErr>
where
    F: FnMut(&Value),
{
    let mut attempt = 0;
    loop {
        // 本轮是否已经回调过事件：一旦吐字就不允许重试，防止重复输出
        let mut received = false;
        let result = async {
            // 等待响应头也有超时：连上了但服务端不返回，同样不能永久挂起
            let res = request_chat(cfg, payload, cancel, STREAM_IDLE_TIMEOUT_MS).await?;
            let mut stream = res.bytes_stream();
            let mut pending: Vec<u8> = Vec::new();
            let mut buf = String::new();
            // 当前 SSE 事件已累积的 data 行：SSE 允许多行 data，空行才代表事件结束
            let mut data_lines: Vec<String> = Vec::new();
            // 总超时的绝对截止时间；每次读分片再与空闲超时取较早者
            let deadline =
                tokio::time::Instant::now() + Duration::from_millis(STREAM_TOTAL_TIMEOUT_MS);
            loop {
                let idle = tokio::time::Instant::now()
                    + Duration::from_millis(STREAM_IDLE_TIMEOUT_MS);
                let item = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(PErr::Cancelled),
                    // 空闲或总时长任一超限都按超时处理（上层可在未吐字时重试一次）
                    _ = tokio::time::sleep_until(idle.min(deadline)) => return Err(PErr::Timeout),
                    item = stream.next() => item,
                };
                let bytes = match item {
                    None => break,
                    Some(Ok(b)) => b,
                    Some(Err(e)) => return Err(net_error(e)),
                };
                // 分片边界可能落在多字节 UTF-8 字符中间：把不完整的尾部留到下一片再解码，
                // 不能对每个分片单独 from_utf8_lossy（否则汉字会被拆成 U+FFFD）。
                pending.extend_from_slice(&bytes);
                drain_utf8(&mut pending, &mut buf);
                loop {
                    // 事件之间以空行分隔，兼容 `\r\n\r\n` 与 `\n\n`
                    let sep = match (buf.find("\r\n\r\n"), buf.find("\n\n")) {
                        (Some(a), Some(b)) if a <= b => Some((a, 4)),
                        (Some(_), Some(b)) => Some((b, 2)),
                        (Some(a), None) => Some((a, 4)),
                        (None, Some(b)) => Some((b, 2)),
                        (None, None) => None,
                    };
                    let (idx, sep_len) = match sep {
                        Some(v) => v,
                        None => break,
                    };
                    let chunk: String = buf.drain(..idx + sep_len).collect();
                    // 按行聚合：data: 行先攒起来，遇到空行才分发整个事件
                    for line in chunk.split('\n') {
                        let line = line.strip_suffix('\r').unwrap_or(line);
                        if line.is_empty() {
                            if data_lines.is_empty() {
                                continue;
                            }
                            let data = data_lines.join("\n");
                            data_lines.clear();
                            let got = {
                                let mut cb = |evt: &Value| {
                                    received = true;
                                    on_event(evt);
                                };
                                dispatch_sse_data(&data, &mut cb)
                            };
                            if got {
                                return Ok(());
                            }
                            continue;
                        }
                        if let Some(d) = line.strip_prefix("data:") {
                            // SSE 规范：冒号后紧跟一个空格时只剥掉这一个
                            data_lines.push(d.strip_prefix(' ').unwrap_or(d).to_string());
                        }
                    }
                }
            }
            // 流未以空行收尾时，分发最后残留的事件
            if !data_lines.is_empty() {
                let data = data_lines.join("\n");
                let mut cb = |evt: &Value| {
                    received = true;
                    on_event(evt);
                };
                dispatch_sse_data(&data, &mut cb);
            }
            Ok(())
        }
        .await;

        match result {
            Ok(()) => return Ok(()),
            Err(e) => {
                if e.is_cancelled() {
                    return Err(e);
                }
                attempt += 1;
                // 只重试一次：attempt > 1 即放弃；已吐字也不重试
                if attempt > 1 || !e.retriable() || received {
                    return Err(e);
                }
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(PErr::Cancelled),
                    _ = tokio::time::sleep(Duration::from_millis(RETRY_DELAY_MS)) => {}
                }
            }
        }
    }
}

/// 取模型返回的正文（非流式响应）：`choices[0].message.content`，缺失时返回空串。
/// 不处理 `reasoning_content`（思考内容由调用方按需读取）。
pub fn message_content(json: &Value) -> String {
    json.get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string()
}
