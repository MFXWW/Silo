use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};

use crate::cancel::Cancel;
use crate::util::stamp_zh;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("invalid regex")
}

fn static_re<'a>(cell: &'a OnceLock<Regex>, pattern: &str) -> &'a Regex {
    cell.get_or_init(|| re(pattern))
}

pub fn decode_entities(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let cdata = static_re(&CDATA_RE, r"(?s)<!\[CDATA\[(.*?)\]\]>");
    let entity = static_re(&ENTITY_RE, r"&(#x?[0-9a-fA-F]+|[a-zA-Z]+);");
    let without_cdata = cdata.replace_all(s, "$1");
    entity
        .replace_all(&without_cdata, |caps: &regex::Captures| {
            let code = &caps[1];
            if let Some(rest) = code.strip_prefix('#') {
                let (hex, digits) = if rest.starts_with('x') || rest.starts_with('X') {
                    (true, &rest[1..])
                } else {
                    (false, rest)
                };
                let num = i64::from_str_radix(digits, if hex { 16 } else { 10 }).unwrap_or(-1);
                return match char::from_u32(if num >= 0 { num as u32 } else { 0 }) {
                    Some(c) if num >= 0 => c.to_string(),
                    _ => caps[0].to_string(),
                };
            }
            match code.to_lowercase().as_str() {
                "amp" => "&".into(),
                "lt" => "<".into(),
                "gt" => ">".into(),
                "quot" => "\"".into(),
                "apos" => "'".into(),
                "nbsp" => " ".into(),
                _ => caps[0].to_string(),
            }
        })
        .to_string()
}

static CDATA_RE: OnceLock<Regex> = OnceLock::new();
static ENTITY_RE: OnceLock<Regex> = OnceLock::new();
static TAGS_RE: OnceLock<Regex> = OnceLock::new();
static SPACE_RE: OnceLock<Regex> = OnceLock::new();

pub fn strip_tags(html: &str) -> String {
    let tags = static_re(&TAGS_RE, r"<[^>]*>");
    let space = static_re(&SPACE_RE, r"\s+");
    space.replace_all(&decode_entities(&tags.replace_all(html, " ")), " ").trim().to_string()
}

fn decode_buffer(buf: &[u8], content_type: &str) -> String {
    let charset_re = static_re(&CHARSET_RE, r#"(?i)charset=["']?([\w-]+)"#);
    let mut charset = charset_re
        .captures(content_type)
        .map(|c| c[1].to_string())
        .unwrap_or_default();
    if charset.is_empty() {
        let head = String::from_utf8_lossy(&buf[..buf.len().min(4096)]).to_string();
        charset = charset_re
            .captures(&head)
            .map(|c| c[1].to_string())
            .unwrap_or_default();
    }
    let charset = if charset.is_empty() { "utf-8".to_string() } else { charset.to_lowercase() };
    let charset = match charset.as_str() {
        "gb2312" | "gbk" | "gb18030" => "gb18030",
        other => other,
    };
    match encoding_rs::Encoding::for_label(charset.as_bytes()) {
        Some(enc) => {
            let (text, _, _) = enc.decode(buf);
            text.to_string()
        }
        None => String::from_utf8_lossy(buf).to_string(),
    }
}

static CHARSET_RE: OnceLock<Regex> = OnceLock::new();

pub fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
        .unwrap_or_default()
}

/* ---------------- 抓取 ---------------- */

async fn fetch_raw(
    url: &str,
    method: &str,
    body: Option<String>,
    extra: Vec<(String, String)>,
    referer: &str,
    cancel: &Cancel,
    timeout_ms: u64,
) -> Result<(Vec<u8>, String), String> {
    let mut req = if method == "POST" {
        crate::provider::client().post(url)
    } else {
        crate::provider::client().get(url)
    };
    req = req
        .header("User-Agent", UA)
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.7")
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Referer", referer);
    for (k, v) in extra {
        req = req.header(k, v);
    }
    if let Some(b) = body {
        req = req.body(b);
    }

    let dur = Duration::from_millis(timeout_ms.max(1000));
    let send = req.send();
    let res = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err("aborted".into()),
        r = tokio::time::timeout(dur, send) => match r {
            Ok(v) => v.map_err(|e| e.to_string())?,
            Err(_) => return Err("timeout".into()),
        },
    };
    let status = res.status();
    let content_type = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !status.is_success() {
        return Err(format!("HTTP {} @ {}", status.as_u16(), host_of(url)));
    }
    let bytes = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err("aborted".into()),
        r = tokio::time::timeout(dur, res.bytes()) => match r {
            Ok(v) => v.map_err(|e| e.to_string())?,
            Err(_) => return Err("timeout".into()),
        },
    };
    Ok((bytes.to_vec(), content_type))
}

/* ---------------- 搜索源 ---------------- */

fn xml_field(block: &str, name: &str) -> String {
    let pattern = format!(r"(?is)<{n}[^>]*>(.*?)</{n}>", n = name);
    match Regex::new(&pattern).ok().and_then(|r| r.captures(block).map(|c| c[1].to_string())) {
        Some(v) => decode_entities(&v).trim().to_string(),
        None => String::new(),
    }
}

async fn bing_rss(query: &str, cancel: &Cancel) -> Result<Vec<Value>, String> {
    let url = format!(
        "https://cn.bing.com/search?q={}&format=rss&count=10&setlang=zh-hans&mkt=zh-CN",
        urlencode(query)
    );
    let (buf, ct) = fetch_raw(&url, "GET", None, vec![], "https://cn.bing.com/", cancel, 9000).await?;
    let xml = decode_buffer(&buf, &ct);
    let item_re = re(r"(?is)<item>(.*?)</item>");
    let mut items = Vec::new();
    for caps in item_re.captures_iter(&xml) {
        let block = &caps[1];
        let link = xml_field(block, "link");
        if link.is_empty() {
            continue;
        }
        let title = {
            let t = strip_tags(&xml_field(block, "title"));
            if t.is_empty() { link.clone() } else { t }
        };
        let snippet: String = strip_tags(&xml_field(block, "description")).chars().take(300).collect();
        items.push(json!({ "title": title, "url": link, "snippet": snippet }));
    }
    if items.is_empty() {
        return Err("bing: 无结果".into());
    }
    Ok(items)
}

fn unddg(href: &str) -> String {
    let mut href = href.to_string();
    if href.starts_with("//") {
        href = format!("https:{}", href);
    }
    match url::Url::parse(&href) {
        Ok(u) => {
            if u.host_str().map(|h| h.ends_with("duckduckgo.com")).unwrap_or(false) {
                if let Some((_, v)) = u.query_pairs().find(|(k, _)| k == "uddg") {
                    return v.to_string();
                }
            }
            href
        }
        Err(_) => href,
    }
}

async fn duck_html(query: &str, cancel: &Cancel) -> Result<Vec<Value>, String> {
    let body = format!("q={}&kl=cn-zh", urlencode(query));
    let (buf, ct) = fetch_raw(
        "https://html.duckduckgo.com/html/",
        "POST",
        Some(body),
        vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())],
        "https://cn.bing.com/",
        cancel,
        9000,
    )
    .await?;
    let html = decode_buffer(&buf, &ct);

    let mut items: Vec<Value> = Vec::new();
    let re_a = re(r#"(?is)<a[^>]+class="[^"]*result__a[^"]*"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#);
    let re_b = re(r#"(?is)<a[^>]+href="([^"]+)"[^>]+class="[^"]*result__a[^"]*"[^>]*>(.*?)</a>"#);
    for r in [&re_a, &re_b] {
        for caps in r.captures_iter(&html) {
            let url = unddg(&decode_entities(&caps[1]));
            if !(url.starts_with("http:") || url.starts_with("https:")) {
                continue;
            }
            let title = {
                let t = strip_tags(&caps[2]);
                if t.is_empty() { url.clone() } else { t }
            };
            items.push(json!({ "title": title, "url": url, "snippet": "" }));
            if items.len() >= 10 {
                break;
            }
        }
        if !items.is_empty() {
            break;
        }
    }

    let mut snippets: Vec<String> = Vec::new();
    let re_s = re(r#"(?is)<a[^>]+class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</a>"#);
    for caps in re_s.captures_iter(&html) {
        snippets.push(strip_tags(&caps[1]));
    }
    for (i, item) in items.iter_mut().enumerate() {
        let empty = item.get("snippet").and_then(|s| s.as_str()).unwrap_or("").is_empty();
        if empty {
            if let Some(s) = snippets.get(i) {
                item["snippet"] = json!(s.chars().take(300).collect::<String>());
            }
        }
    }

    if items.is_empty() {
        return Err("ddg: 无结果".into());
    }
    Ok(items)
}

/* ---------------- 网页正文 ---------------- */

/// 网页正文
#[derive(Clone)]
pub struct Page {
    pub title: String,
    pub url: String,
    pub text: String,
}

pub async fn page_text(
    url: &str,
    referer: &str,
    cancel: &Cancel,
    timeout_ms: u64,
) -> Result<Page, String> {
    let (buf, ct) = fetch_raw(url, "GET", None, vec![], referer, cancel, timeout_ms).await?;
    if !ct.is_empty()
        && !(ct.contains("text/html")
            || ct.contains("text/plain")
            || ct.contains("xhtml")
            || ct.contains("xml"))
    {
        return Err("非网页内容".into());
    }
    let head = &buf[..buf.len().min(900 * 1024)];
    let mut html = decode_buffer(head, &ct);

    let title_re = re(r"(?is)<title[^>]*>(.*?)</title>");
    let title = title_re
        .captures(&html)
        .map(|c| strip_tags(&c[1]))
        .unwrap_or_default();

    html = re(r"(?s)<!--.*?-->").replace_all(&html, " ").to_string();
    html = re(r"(?is)<(script|style|noscript|svg|iframe|template|head|nav|footer|form)[\s\S]*?</\1\s*>")
        .replace_all(&html, " ")
        .to_string();
    html = re(r"(?i)</(p|div|li|tr|h[1-6]|section|article|blockquote)>").replace_all(&html, "\n").to_string();
    html = re(r"(?i)<br\s*/?>").replace_all(&html, "\n").to_string();

    let text = decode_entities(&re(r"<[^>]+>").replace_all(&html, " "));
    let text = re(r"[ \t\r\u{000C}\u{000B}\u{00A0}]+").replace_all(&text, " ").to_string();
    let text = re(r"\s*\n\s*").replace_all(&text, "\n").to_string();
    let text = re(r"\n{2,}").replace_all(&text, "\n").to_string();
    let text: String = text.trim().chars().take(6000).collect();

    Ok(Page {
        title,
        url: url.to_string(),
        text,
    })
}

fn urlencode(s: &str) -> String {
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
    const FRAGMENT: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    utf8_percent_encode(s, FRAGMENT).to_string()
}

async fn map_limit<F, Fut>(items: Vec<Value>, limit: usize, f: F) -> Vec<Option<Page>>
where
    F: Fn(Value) -> Fut,
    Fut: std::future::Future<Output = Result<Page, String>>,
{
    let mut out = vec![None; items.len()];
    let mut idx = 0usize;
    while idx < items.len() {
        let end = (idx + limit.max(1)).min(items.len());
        let batch = items[idx..end].to_vec();
        let futures = batch.into_iter().map(|v| f(v));
        let results = futures_util::future::join_all(futures).await;
        for (i, r) in results.into_iter().enumerate() {
            out[idx + i] = r.ok();
        }
        idx = end;
    }
    out
}

pub struct Bundle {
    pub sources: Vec<Value>,
    #[allow(dead_code)]
    pub context: String,
    pub queries: Vec<String>,
}

impl Bundle {
    pub fn empty() -> Self {
        Bundle {
            sources: Vec::new(),
            context: String::new(),
            queries: Vec::new(),
        }
    }
}

pub async fn search_web(
    queries: &[String],
    results: u32,
    pages: u32,
    cancel: &Cancel,
) -> Bundle {
    let qs: Vec<String> = queries
        .iter()
        .map(|q| q.trim().to_string())
        .filter(|q| !q.is_empty())
        .take(3)
        .collect();
    if qs.is_empty() {
        return Bundle::empty();
    }
    let per_query = (results.max(3).min(10)) as usize;

    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    for q in &qs {
        let items = match bing_rss(q, cancel).await {
            Ok(v) => v,
            Err(_) => match duck_html(q, cancel).await {
                Ok(v) => v,
                Err(_) => Vec::new(),
            },
        };
        groups.push((q.clone(), items.into_iter().take(per_query).collect()));
    }

    // 去重 + 编号
    let mut seen: HashSet<String> = HashSet::new();
    let mut sources: Vec<Value> = Vec::new();
    'outer: for (q, items) in groups {
        for it in items {
            let url = it.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if url.is_empty() || seen.contains(&url) {
                continue;
            }
            seen.insert(url.clone());
            let id = sources.len() + 1;
            let title = {
                let t = it.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if t.is_empty() { host_of(&url) } else { t }
            };
            sources.push(json!({
                "id": id,
                "title": title,
                "url": url,
                "snippet": it.get("snippet").and_then(|v| v.as_str()).unwrap_or(""),
                "host": host_of(&url),
                "query": q,
            }));
            if sources.len() >= 30 {
                break 'outer;
            }
        }
    }

    // 抓取正文：多抓候选页，取前 N 个抓取成功的（部分站点会 403）
    let page_count = pages.min(5) as usize;
    if page_count > 0 && !sources.is_empty() {
        let candidates: Vec<Value> = sources
            .iter()
            .take((page_count * 2 + 2).min(sources.len()))
            .cloned()
            .collect();
        let cancel2 = cancel.clone();
        let fetched = map_limit(candidates, 3, move |s: Value| {
            let cancel = cancel2.clone();
            async move {
                let url = s.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
                page_text(&url, "", &cancel, 8500).await
            }
        })
        .await;
        let mut used = 0usize;
        for p in fetched.into_iter().flatten() {
            if used >= page_count {
                break;
            }
            if p.text.chars().count() < 200 {
                continue;
            }
            if let Some(src) = sources.iter_mut().find(|s| {
                s.get("url").and_then(|v| v.as_str()) == Some(p.url.as_str())
            }) {
                src["text"] = json!(p.text);
                let title_empty = {
                    let t = src.get("title").and_then(|v| v.as_str()).unwrap_or("");
                    let host = src.get("host").and_then(|v| v.as_str()).unwrap_or("");
                    t.is_empty() || t == host
                };
                if title_empty && !p.title.is_empty() {
                    src["title"] = json!(p.title);
                }
                used += 1;
            }
        }
    }

    // 拼装给模型的资料
    let stamp = stamp_zh();
    let mut budget: i64 = 14000;
    let mut blocks: Vec<String> = vec![format!("【联网搜索结果】检索时间：{}", stamp)];
    for s in &sources {
        if budget <= 0 {
            break;
        }
        let title = s.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let url = s.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let snippet = s.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
        let mut block = format!(
            "\n[{}] {}\n链接：{}\n",
            s.get("id").and_then(|v| v.as_u64()).unwrap_or(0),
            title,
            url
        );
        if !snippet.is_empty() {
            block.push_str(&format!("摘要：{}\n", snippet));
        }
        if let Some(text) = s.get("text").and_then(|v| v.as_str()) {
            let room = budget.clamp(0, 4500) as usize;
            let excerpt: String = text.chars().take(room).collect();
            block.push_str(&format!("正文摘录：{}\n", excerpt));
            budget -= excerpt.chars().count() as i64;
        }
        budget -= 200;
        blocks.push(block);
    }
    blocks.push("\n请优先依据以上资料回答；引用指定内容时在句末标注对应编号，如 [1][2]；资料不足或互相矛盾时请明确说明。".into());

    let context = if sources.is_empty() { String::new() } else { blocks.join("") };
    Bundle {
        sources,
        context,
        queries: qs,
    }
}
