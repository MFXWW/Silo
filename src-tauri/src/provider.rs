use std::sync::OnceLock;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{json, Value};

use crate::cancel::Cancel;
use crate::config::Config;

const RETRY_DELAY_MS: u64 = 800;

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

#[derive(Debug, Clone)]
pub enum PErr {
    Api(ApiError),
    Cancelled,
    Timeout,
    Net(String),
}

impl PErr {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, PErr::Cancelled)
    }
}

impl std::fmt::Display for PErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.friendly())
    }
}

impl PErr {
    /// 与 Electron 版逐字一致的错误文案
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
                if ["fetch failed", "enotfound", "econnreset", "econnrefused", "etimedout"]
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

    fn retriable(&self) -> bool {
        match self {
            PErr::Api(e) => e.status == 429 || e.status >= 500,
            PErr::Net(_) => true,
            _ => false,
        }
    }
}

pub fn api_url(base_url: &str, path: &str) -> String {
    let mut b = base_url.trim().trim_end_matches('/').to_string();
    let lower = b.to_lowercase();
    if lower.ends_with("/chat/completions") {
        b.truncate(b.len() - "/chat/completions".len());
    }
    format!("{}{}", b, path)
}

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

/// 发一次聊天补全请求；非 2xx 转成 ApiError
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

    let res = res.map_err(|e| PErr::Net(e.to_string()))?;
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

/// 发请求并解析 JSON（非流式辅助任务用）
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
        r = res.json::<Value>() => r.map_err(|e| PErr::Net(e.to_string())),
    }
}

fn parse_sse_line(line: &str, on_event: &mut dyn FnMut(&Value)) -> bool {
    let data = match line.strip_prefix("data:") {
        Some(d) => d.trim(),
        None => return false,
    };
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

/// 读取上游 SSE 流，逐条回调；未吐字前允许重试一次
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
        let mut received = false;
        let result = async {
            let res = request_chat(cfg, payload, cancel, 0).await?;
            let mut stream = res.bytes_stream();
            let mut buf = String::new();
            loop {
                let item = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(PErr::Cancelled),
                    item = stream.next() => item,
                };
                let bytes = match item {
                    None => break,
                    Some(Ok(b)) => b,
                    Some(Err(e)) => return Err(PErr::Net(e.to_string())),
                };
                buf.push_str(&String::from_utf8_lossy(&bytes).replace("\r\n", "\n"));
                loop {
                    let idx = match buf.find("\n\n") {
                        Some(i) => i,
                        None => break,
                    };
                    let chunk: String = buf.drain(..idx + 2).collect();
                    for line in chunk.split('\n') {
                        let got = {
                            let mut cb = |evt: &Value| {
                                received = true;
                                on_event(evt);
                            };
                            parse_sse_line(line, &mut cb)
                        };
                        if got {
                            return Ok(());
                        }
                    }
                }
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

/// 取模型返回的正文（非流式响应）
pub fn message_content(json: &Value) -> String {
    json.get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string()
}

#[allow(dead_code)]
pub fn empty_usage() -> Value {
    json!({ "prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0 })
}
