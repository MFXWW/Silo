//! 联网检索：内置 HTTP 抓取 + 搜索引擎（Bing RSS / DuckDuckGo HTML），不依赖外部命令行工具。
//!
//! 流程：`search_web` 先并发/降级调用搜索引擎拿候选结果（标题/链接/摘要），
//! 再用 `page_text` 拉取前几篇网页正文，最后返回结构化 `Bundle` 交给 engine 拼进提示词。
//! 解析全部基于正则：RSS 用 `<item>` 切片、HTML 用 `result__a` / `result__snippet` 等固定类名。
//!
//! 正则对象都放在 `OnceLock` 里只编译一次：regex 编译是毫秒级开销，而检索会被每次对话
//! 反复调用，尤其是 `static_re` 会被高频路径直接引用。
//!
//! 可靠性：所有网络请求同时受 `Cancel`（用户中止）与超时双重约束；单个后端失败就降级
//! 到下一个，最终可能返回空 `sources` 而不报错，由上层决定提示语。

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};

use crate::cancel::Cancel;

/// 伪装成桌面 Chrome 的 UA：部分搜索页与站点会直接 403 默认的 reqwest UA
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// 编译正则；模式全部是源码常量，写错属于开发期错误，故直接 panic。
fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("invalid regex")
}

/// 从 `OnceLock` 取静态正则，首次调用时编译；后续零成本复用。
fn static_re<'a>(cell: &'a OnceLock<Regex>, pattern: &str) -> &'a Regex {
    cell.get_or_init(|| re(pattern))
}

/// 解码 XML/HTML 实体并去掉 CDATA 包装。
///
/// 支持 `&#123;`、`&#x1F600;` 与常见命名实体（amp/lt/gt/quot/apos/nbsp）；
/// 非法码位或未知实体保留原文，避免吞掉内容。空串直接返回空串。
/// 解码后统一过滤控制字符（`&#0;` 会解出 NUL）：保留 `\n` 与 `\t`，其余替换为空格，
/// 避免控制符进入标题/正文污染下游日志与终端。
pub fn decode_entities(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let cdata = static_re(&CDATA_RE, r"(?s)<!\[CDATA\[(.*?)\]\]>");
    let entity = static_re(&ENTITY_RE, r"&(#x?[0-9a-fA-F]+|[a-zA-Z]+);");
    let without_cdata = cdata.replace_all(s, "$1");
    let decoded = entity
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
        .to_string();
    // 控制字符不能带进正文/标题：保留换行与制表符，其余替换为空格
    decoded
        .chars()
        .map(|c| if c.is_control() && c != '\n' && c != '\t' { ' ' } else { c })
        .collect()
}

// 基础清洗用的正则缓存：CDATA 包装、实体、标签、连续空白
static CDATA_RE: OnceLock<Regex> = OnceLock::new();
static ENTITY_RE: OnceLock<Regex> = OnceLock::new();
static TAGS_RE: OnceLock<Regex> = OnceLock::new();
static SPACE_RE: OnceLock<Regex> = OnceLock::new();

/// 去标签 + 解码实体 + 折叠连续空白（包括换行），返回单行纯文本。
pub fn strip_tags(html: &str) -> String {
    let tags = static_re(&TAGS_RE, r"<[^>]*>");
    let space = static_re(&SPACE_RE, r"\s+");
    space.replace_all(&decode_entities(&tags.replace_all(html, " ")), " ").trim().to_string()
}

/// 按响应头/页面开头的声明把字节流解码成字符串。
///
/// 顺序：先看 `Content-Type` 的 charset，没有再嗅探前 4KB HTML 里的 `<meta charset>`；
/// 都没有默认 utf-8。`gb2312/gbk` 统一映射到 `gb18030`（超集），未知编码回退到
/// `from_utf8_lossy`（用 U+FFFD 替代非法字节，不会失败）。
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

// 正文抽取用的正则缓存：编码嗅探、RSS item、DDG 结果/摘要、标题、注释与各类噪音块
static CHARSET_RE: OnceLock<Regex> = OnceLock::new();
static ITEM_RE: OnceLock<Regex> = OnceLock::new();
static RESULT_A_RE: OnceLock<Regex> = OnceLock::new();
static RESULT_B_RE: OnceLock<Regex> = OnceLock::new();
static SNIPPET_RE: OnceLock<Regex> = OnceLock::new();
static TITLE_RE: OnceLock<Regex> = OnceLock::new();
static COMMENT_RE: OnceLock<Regex> = OnceLock::new();
static NOISE_RE: OnceLock<Regex> = OnceLock::new();
static BLOCK_END_RE: OnceLock<Regex> = OnceLock::new();
static BR_RE: OnceLock<Regex> = OnceLock::new();
static TAG_RE: OnceLock<Regex> = OnceLock::new();
static HSPACE_RE: OnceLock<Regex> = OnceLock::new();
static NL_SPACE_RE: OnceLock<Regex> = OnceLock::new();
static NL2_RE: OnceLock<Regex> = OnceLock::new();

/// 取 URL 的主机名，去掉 `www.` 前缀；解析失败返回空串（结果仍可用，只是无来源标签）。
pub fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
        .unwrap_or_default()
}

/* ---------------- 抓取 ---------------- */

/// 发一个 HTTP 请求并读完整响应体（阻塞于网络 I/O，异步执行）。
///
/// 参数：`method` 为 "POST" 时用 POST，其余均 GET；`body` 为请求体；`extra` 追加自定义头；
/// `referer` 用于绕过部分站点的防盗链；`timeout_ms` 是**整个请求**（建连+发送+读响应体）
/// 的统一超时（下限 1s），因此单次调用总耗时不超过它。
///
/// 返回 `(响应字节, content-type)`。
/// # Errors
/// - 用户取消 → `"aborted"`
/// - 任一阶段超时 → `"timeout"`
/// - 连接失败 → 底层错误文本
/// - 非 2xx → `"HTTP <code> @ <host>"`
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
    // 统一用外层超时包住「发送 + 读 body」：两阶段各自计时会让最坏耗时翻倍（≈2×timeout）。
    let fut = async {
        let res = req.send().await.map_err(|e| e.to_string())?;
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
        let bytes = res.bytes().await.map_err(|e| e.to_string())?;
        Ok::<(Vec<u8>, String), String>((bytes.to_vec(), content_type))
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("aborted".into()),
        r = tokio::time::timeout(dur, fut) => match r {
            Ok(v) => v,
            Err(_) => Err("timeout".into()),
        },
    }
}

/* ---------------- 搜索源 ---------------- */

/// 从 XML 片段里取某个标签的文本（大小写不敏感、允许跨行）。
///
/// 标签名是动态的，正则按名字缓存在 `XML_FIELD_RE` 里（这是本模块需求上唯一不能
/// 用静态 `OnceLock<Regex>` 的路径）；取不到返回空串。
static XML_FIELD_RE: OnceLock<Mutex<HashMap<String, Regex>>> = OnceLock::new();

fn xml_field(block: &str, name: &str) -> String {
    let pattern = format!(r"(?is)<{n}[^>]*>(.*?)</{n}>", n = name);
    let rx = XML_FIELD_RE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .entry(name.to_string())
        .or_insert_with(|| re(&pattern))
        .clone();
    match rx.captures(block).map(|c| c[1].to_string()) {
        Some(v) => decode_entities(&v).trim().to_string(),
        None => String::new(),
    }
}

/// 用 Bing 的 RSS 接口（`format=rss`）检索，比抓 HTML 稳定。
///
/// 每项产出 `{title, url, snippet}`，摘要截到 300 字符；没有 `<link>` 的条目丢弃。
///
/// 副作用：一次网络请求（9s 超时）。
/// # Errors
/// 请求失败或一条结果都没解析出来时返回错误，供调用方降级到 DuckDuckGo。
async fn bing_rss(query: &str, cancel: &Cancel) -> Result<Vec<Value>, String> {
    let url = format!(
        "https://cn.bing.com/search?q={}&format=rss&count=10&setlang=zh-hans&mkt=zh-CN",
        urlencode(query)
    );
    let (buf, ct) = fetch_raw(&url, "GET", None, vec![], "https://cn.bing.com/", cancel, 9000).await?;
    let xml = decode_buffer(&buf, &ct);
    let item_re = static_re(&ITEM_RE, r"(?is)<item>(.*?)</item>");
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

/// 还原 DuckDuckGo 的跳转链接：补全 `//` 协议头，并把 `duckduckgo.com/?uddg=<真实地址>`
/// 里的 `uddg` 参数解出来作为真实 URL。其他链接原样返回。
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

/// 抓 DuckDuckGo 的无 JS HTML 版结果页（POST 表单）。
///
/// 候选链接用两套正则兼容`class`在`href`前后的写法，最多取 10 条；摘要按结构配对：
/// 只在本条结果链接与下一条链接之间的片段里找 `result__snippet`，找不到就留空，
/// 不再按下标回填（某条无摘要时下标会整体错位）。
///
/// 副作用：一次网络请求（9s 超时）。
/// # Errors
/// 请求失败或无结果时返回错误（`"ddg: 无结果"`），由上层当作空结果处理。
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
    // 每条结果链接在 html 中的结束位置，用于把摘要限定在同一条目内查找
    let mut spans: Vec<usize> = Vec::new();
    let re_a = static_re(&RESULT_A_RE, r#"(?is)<a[^>]+class="[^"]*result__a[^"]*"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#);
    let re_b = static_re(&RESULT_B_RE, r#"(?is)<a[^>]+href="([^"]+)"[^>]+class="[^"]*result__a[^"]*"[^>]*>(.*?)</a>"#);
    for r in [re_a, re_b] {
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
            if let Some(m) = caps.get(0) {
                spans.push(m.end());
            }
            if items.len() >= 10 {
                break;
            }
        }
        if !items.is_empty() {
            break;
        }
    }

    let re_s = static_re(&SNIPPET_RE, r#"(?is)<a[^>]+class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</a>"#);
    for (i, item) in items.iter_mut().enumerate() {
        let start = match spans.get(i) {
            Some(&s) => s,
            None => break,
        };
        let end = spans.get(i + 1).copied().unwrap_or(html.len());
        if let Some(caps) = re_s.captures(&html[start..end]) {
            item["snippet"] = json!(strip_tags(&caps[1]).chars().take(300).collect::<String>());
        }
    }

    if items.is_empty() {
        return Err("ddg: 无结果".into());
    }
    Ok(items)
}

/* ---------------- 网页正文 ---------------- */

/// 抓取后的网页正文。
#[derive(Clone)]
pub struct Page {
    /// `<title>` 的纯文本，可能为空
    pub title: String,
    /// 最终请求的 URL（不做重定向展开）
    pub url: String,
    /// 清洗后的正文，最多 6000 字符
    pub text: String,
}

/// 抓取并提取单页正文（阻塞于网络，异步执行）。
///
/// 只读响应前 900KB，避免超大页面拖慢解析。`content-type` 既不是 html/plain/xhtml/xml
/// 时直接拒绝（例如 PDF、图片）。清洗步骤：取 title → 去注释 → 删 script/style/nav 等
/// 整块噪音 → 块级标签换行 → 去剩余标签并解码实体 → 折叠空白 → 截断 6000 字符。
///
/// `referer` 用于绕过防盗链；`cancel` 支持中途中止；`timeout_ms` 见 `fetch_raw`。
/// # Errors
/// - 网络/超时/取消错误（透传 `fetch_raw`）
/// - `"非网页内容"`：content-type 不像是网页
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

    let title_re = static_re(&TITLE_RE, r"(?is)<title[^>]*>(.*?)</title>");
    let title = title_re
        .captures(&html)
        .map(|c| strip_tags(&c[1]))
        .unwrap_or_default();

    html = static_re(&COMMENT_RE, r"(?s)<!--.*?-->")
        .replace_all(&html, " ")
        .to_string();
    html = static_re(
        &NOISE_RE,
        r"(?is)<(script|style|noscript|svg|iframe|template|head|nav|footer|form)[\s\S]*?</\1\s*>",
    )
    .replace_all(&html, " ")
    .to_string();
    html = static_re(&BLOCK_END_RE, r"(?i)</(p|div|li|tr|h[1-6]|section|article|blockquote)>")
        .replace_all(&html, "\n")
        .to_string();
    html = static_re(&BR_RE, r"(?i)<br\s*/?>").replace_all(&html, "\n").to_string();

    let text = decode_entities(&static_re(&TAG_RE, r"<[^>]+>").replace_all(&html, " "));
    let text = static_re(&HSPACE_RE, r"[ \t\r\u{000C}\u{000B}\u{00A0}]+")
        .replace_all(&text, " ")
        .to_string();
    let text = static_re(&NL_SPACE_RE, r"\s*\n\s*").replace_all(&text, "\n").to_string();
    let text = static_re(&NL2_RE, r"\n{2,}").replace_all(&text, "\n").to_string();
    let text: String = text.trim().chars().take(6000).collect();

    Ok(Page {
        title,
        url: url.to_string(),
        text,
    })
}

/// 百分号编码：保留 RFC 3986 的非保留字符 `-_.~`，其余（含中文、空格）全部转义。
fn urlencode(s: &str) -> String {
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
    const FRAGMENT: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    utf8_percent_encode(s, FRAGMENT).to_string()
}

/// 限并发映射：每批最多 `limit` 个任务并行（`limit` 至少 1），批次间串行。
///
/// 返回值与输入等长且保持原顺序，失败的槽位为 `None`（不抛错、不中断其他项）。
/// 用于控制同时抓取的网页数量，避免被封 IP 或耗尽连接。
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

/// 一次检索的聚合结果，由 engine 按 token 预算拼成提示词。
pub struct Bundle {
    /// 去重后的来源，字段：id / title / url / snippet / host / query /（可选 text）
    pub sources: Vec<Value>,
    /// 实际执行的查询（已 trim、去空、最多 3 条）
    pub queries: Vec<String>,
}

impl Bundle {
    /// 空结果（无有效查询或全部后端失败时使用）。
    pub fn empty() -> Self {
        Bundle {
            sources: Vec::new(),
            queries: Vec::new(),
        }
    }
}

/// 执行多查询联网检索，永不返回 Err（失败表现为空/少结果）。
///
/// 1. 查询清洗：trim、去空、最多 3 条；空则直接返回 `Bundle::empty()`
/// 2. 每条查询先试 Bing RSS，失败再试 DuckDuckGo HTML，都失败则结果为空
/// 3. 每个结果截到 `results`（夹到 3–10）条，跨查询按 URL 去重，最多 30 条来源
/// 4. `pages`（最多 5）> 0 时从前往后抓 `pages*2+2` 个候选页做后备（部分站点 403），
///    正文少于 200 字符的丢弃，按 URL 回填 `text` 并补齐空标题
///
/// 副作用：多次网络请求，全部受 `cancel` 与各自超时控制。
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

    // 拼装给模型的资料由调用方（engine）按预算完成，这里只返回结构化来源。
    Bundle {
        sources,
        queries: qs,
    }
}
