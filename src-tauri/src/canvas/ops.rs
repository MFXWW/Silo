//! Canvas 的公共只读操作层：路径解析、目录/文本/图片读取、文件检索、网页搜索与抓取。
//!
//! `commands.rs`（工作区预览 `app_preview`）与 `canvas` 模块（`CanvasManager` 的工具实现）
//! 都调用这里的函数，保证「路径越界判定、文件类型分类、各操作返回的 JSON 结构」只有一份实现，
//! 两边不会各写一套。这些操作由 Rust 直接执行并把摘要返回给模型，前端只负责展示；
//! 视图类操作（滚动、聚焦、选中）由 `CanvasManager` 转给前端 RPC。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::cancel::Cancel;

/// 文本读取上限 512KB，超出部分截断并标记 `truncated`
const MAX_TEXT: usize = 512 * 1024;
/// 图片内联上限 8MB，超过直接拒绝（base64 膨胀后容易拖垮前端）
const MAX_IMAGE: u64 = 8 * 1024 * 1024;
/// 单次目录列举上限 300 项
const MAX_LIST: usize = 300;

/// 文本上限对外别名，供 `commands::app_preview` 复用同一阈值
pub const TEXT_LIMIT: usize = MAX_TEXT;
/// 图片上限对外别名
pub const IMAGE_LIMIT: u64 = MAX_IMAGE;
/// 目录项上限对外别名
pub const LIST_LIMIT: usize = MAX_LIST;

/// 解析工作区根目录并 canonicalize，作为后续越界判断的基准。
///
/// `workspace` 为空白时退回进程当前目录；目录不存在 / 不可访问时返回「工作区目录不可用」。
pub fn root_of(workspace: &str) -> Result<PathBuf, String> {
    let base = if workspace.trim().is_empty() {
        std::env::current_dir().map_err(|e| e.to_string())?
    } else {
        PathBuf::from(workspace.trim())
    };
    base.canonicalize().map_err(|_| "工作区目录不可用".to_string())
}

/// 把相对路径解析到工作区内并 canonicalize；越界或不存在返回错误。
///
/// 越界文案固定为「只允许访问工作区内的路径」，需要自定义时用 `resolve_with`。
pub fn resolve(root: &Path, rel: &str) -> Result<PathBuf, String> {
    resolve_with(root, rel, "只允许访问工作区内的路径")
}

/// 同 `resolve`，但越界错误文案由调用方指定（如预览用「只允许预览工作区内的路径」）。
///
/// `rel` 为空表示根目录本身；绝对路径原样使用。先 canonicalize 解开 `..` 与符号链接，
/// 再 `starts_with(root)` 判断是否仍在工作区内，因此 `..` 逃逸与链接指向外部都会被拒绝。
pub fn resolve_with(root: &Path, rel: &str, outside_msg: &str) -> Result<PathBuf, String> {
    let rel = rel.trim();
    let target = if rel.is_empty() {
        root.to_path_buf()
    } else {
        let p = Path::new(rel);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        }
    };
    let canonical = target.canonicalize().map_err(|_| "路径不存在".to_string())?;
    if !canonical.starts_with(root) {
        return Err(outside_msg.into());
    }
    Ok(canonical)
}

/// 生成相对工作区根的展示路径；路径就是根时返回 "."。
///
/// 无法 strip 前缀（理论上不会发生）时退回完整路径，保证返回值非空。
fn show_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().to_string();
    if rel.is_empty() {
        ".".to_string()
    } else {
        rel
    }
}

/// 按扩展名把文件归类为画布/预览使用的内容类型：markdown / html / diff / image / text。
///
/// 扩展名比较不区分大小写；未知扩展名与无扩展名文件都归为 text。
pub fn kind_of(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "md" | "markdown" => "markdown",
        "html" | "htm" => "html",
        "diff" | "patch" => "diff",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => "image",
        _ => "text",
    }
}

/// 图片扩展名 → MIME 类型；jpg/jpeg 及未知扩展名都按 image/jpeg 处理。
pub fn mime_of(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => "image/jpeg",
    }
}

/// 列出目录（过滤依赖/构建目录，目录在前，按名称不区分大小写排序，最多 `max` 条）。
///
/// 每项为 `{ name, dir, path, size }`：`path` 相对工作区根，`size` 仅对普通文件有意义，
/// 目录与符号链接写 0；目录读不了时返回空列表而不是报错。
pub fn entries(root: &Path, dir: &Path, max: usize) -> Vec<Value> {
    let mut entries: Vec<Value> = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return entries;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(name.as_str(), ".git" | "node_modules" | "target" | ".cargo") {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        entries.push(json!({
            "name": name,
            "dir": ft.is_dir(),
            "path": show_path(root, &path),
            "size": if ft.is_file() { entry.metadata().map(|m| m.len()).unwrap_or(0) } else { 0 },
        }));
    }
    entries.sort_by(|a, b| {
        let ad = a.get("dir").and_then(|v| v.as_bool()).unwrap_or(false);
        let bd = b.get("dir").and_then(|v| v.as_bool()).unwrap_or(false);
        bd.cmp(&ad).then_with(|| {
            let an = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let bn = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
            an.to_lowercase().cmp(&bn.to_lowercase())
        })
    });
    entries.truncate(max);
    entries
}

/// 目录列举：校验目标是目录后返回 `{ kind:"dir", path, entries }`；不是目录则报错。
///
/// `rel` 走 `resolve`，越界同样会被拒绝。
pub fn list(root: &Path, rel: &str) -> Result<Value, String> {
    let dir = resolve(root, rel)?;
    if !dir.is_dir() {
        return Err("不是目录".into());
    }
    Ok(json!({
        "kind": "dir",
        "path": show_path(root, &dir),
        "entries": entries(root, &dir, MAX_LIST),
    }))
}

/// 读取文本 / 图片 / diff，供 files 画布显示与模型摘要。
///
/// 返回结构按目标类型区分：
/// - 目标其实是目录：转调 `list`，返回目录列举结果；
/// - `image`：`{ kind, path, name, size, dataUrl }`，超过 8MB 直接拒绝；
/// - 其他：`{ kind, path, name, size, truncated, content }`，前 8KB 出现 NUL 视为二进制拒绝，
///   正文最多取 512KB，非法 UTF-8 只保留第一个坏字节之前的内容。
pub fn read(root: &Path, rel: &str) -> Result<Value, String> {
    use base64::Engine;

    let path = resolve(root, rel)?;
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| rel.to_string());

    if meta.is_dir() {
        return list(root, rel);
    }

    let kind = kind_of(&path);
    if kind == "image" {
        if meta.len() > MAX_IMAGE {
            return Err("图片超过 8MB，未加载".into());
        }
        let buf = std::fs::read(&path).map_err(|e| e.to_string())?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&buf);
        return Ok(json!({
            "kind": "image",
            "path": show_path(root, &path),
            "name": name,
            "size": meta.len(),
            "dataUrl": format!("data:{};base64,{}", mime_of(&ext), b64),
        }));
    }

    let buf = std::fs::read(&path).map_err(|e| e.to_string())?;
    if buf.iter().take(8192).any(|b| *b == 0) {
        return Err("二进制文件暂不支持预览".into());
    }
    let total = buf.len();
    let cut = total.min(MAX_TEXT);
    let text = match std::str::from_utf8(&buf[..cut]) {
        Ok(t) => t.to_string(),
        Err(e) => String::from_utf8_lossy(&buf[..e.valid_up_to()]).to_string(),
    };
    Ok(json!({
        "kind": kind,
        "path": show_path(root, &path),
        "name": name,
        "size": total,
        "truncated": total > cut,
        "content": text,
    }))
}

/// 极简 glob 匹配：`*` 匹配任意长度（含空）字符序列，`?` 匹配单个字符，其余按字面比较。
///
/// 只用于文件名匹配，区分大小写，不支持 `**`、字符集与转义。
fn glob_match(pattern: &str, name: &str) -> bool {
    // 只支持 * 与 ?，够用且避免引入依赖
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ni));
            pi += 1;
        } else if let Some((sp, sn)) = star {
            pi = sp + 1;
            ni = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// 文件名 / 内容检索，返回命中列表。
///
/// 递归遍历工作区，跳过 `.git`、`node_modules`、`target`、`.cargo`、`dist`；最多扫描 4000 个
/// 文件（超出置 `truncated`）；`limit` 夹到 1..=200。文件名命中优先生效（此时 `line` 为 0，
/// 不再读内容）；否则读取不超过 512KB 且不含 NUL 的文件，取第一条包含关键词的行。
/// 返回 `{ hits: [{ path, line, name, snippet }], truncated }`，关键词为空时直接返回空命中。
pub fn search(root: &Path, query: &str, glob: &str, limit: usize) -> Value {
    let q = query.trim().to_lowercase();
    let limit = limit.clamp(1, 200);
    let mut hits: Vec<Value> = Vec::new();
    if q.is_empty() {
        return json!({ "hits": hits, "truncated": false });
    }
    let mut stack = vec![root.to_path_buf()];
    let mut scanned = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if matches!(name.as_str(), ".git" | "node_modules" | "target" | ".cargo" | "dist") {
                continue;
            }
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                stack.push(path);
                continue;
            }
            scanned += 1;
            if scanned > 4000 {
                return json!({ "hits": hits, "truncated": true });
            }
            let name_hit = name.to_lowercase().contains(&q);
            if !glob.trim().is_empty() && !glob_match(glob.trim(), &name) {
                continue;
            }
            let mut line_no = 0usize;
            let mut snippet = String::new();
            if !name_hit {
                let Ok(buf) = std::fs::read(&path) else { continue };
                if buf.len() > 512 * 1024 || buf.iter().take(4096).any(|b| *b == 0) {
                    continue;
                }
                let text = String::from_utf8_lossy(&buf);
                for (i, line) in text.lines().enumerate() {
                    if line.to_lowercase().contains(&q) {
                        line_no = i + 1;
                        snippet = line.trim().chars().take(200).collect();
                        break;
                    }
                }
            }
            if name_hit || line_no > 0 {
                hits.push(json!({
                    "path": show_path(root, &path),
                    "line": line_no,
                    "name": name,
                    "snippet": snippet,
                }));
                if hits.len() >= limit {
                    return json!({ "hits": hits, "truncated": true });
                }
            }
        }
    }
    json!({ "hits": hits, "truncated": false })
}

/* ---------------- 网页 ---------------- */

/// 把搜索结果拼成给模型看的摘要文本。
///
/// 每条格式为 `[id] 标题\nURL\n摘要`，有 `text` 时追加「正文摘录：」并截前 1800 字符；
/// 累计长度超过 `max_chars` 就停止追加，保证 prompt 不会被搜索结果撑爆。
fn digest_sources(sources: &[Value], max_chars: usize) -> String {
    let mut out = String::new();
    for s in sources {
        let id = s.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
        let title = s.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let url = s.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let snippet = s.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
        let text = s.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let mut entry = format!("[{}] {}\n{}\n{}", id, title, url, snippet);
        if !text.is_empty() {
            entry.push_str(&format!("\n正文摘录：{}", text.chars().take(1800).collect::<String>()));
        }
        entry.push_str("\n\n");
        if out.chars().count() + entry.chars().count() > max_chars {
            break;
        }
        out.push_str(&entry);
    }
    out
}

/// 网页搜索：调 `search::search_web` 取结果，返回
/// `{ query, results: [{ id, title, url, host, snippet }], digest }`。
///
/// `digest` 是给模型阅读的纯文本摘要（最多 12_000 字符）；一条结果都没有时返回
/// 「没有搜到结果」。取消信号由 `cancel` 透传。
pub async fn web_search(
    query: &str,
    results: u32,
    pages: u32,
    cancel: &Cancel,
) -> Result<Value, String> {
    let bundle = crate::search::search_web(&[query.to_string()], results, pages, cancel).await;
    if bundle.sources.is_empty() {
        return Err("没有搜到结果".into());
    }
    let digest = digest_sources(&bundle.sources, 12_000);
    let list: Vec<Value> = bundle
        .sources
        .iter()
        .map(|s| {
            json!({
                "id": s.get("id"),
                "title": s.get("title"),
                "url": s.get("url"),
                "host": s.get("host"),
                "snippet": s.get("snippet"),
            })
        })
        .collect();
    Ok(json!({
        "query": query,
        "results": list,
        "digest": digest,
    }))
}

/// 抓取单个网页正文，返回 `{ title, url, text, truncated }`。
///
/// 只接受 http/https 地址；正文最多 `max_chars`（夹到 500..=12_000）；标题为空时用域名兜底；
/// `truncated` 表示正文被截短。抓取失败统一包成「读取失败：…」。
pub async fn web_read(url: &str, max_chars: usize, cancel: &Cancel) -> Result<Value, String> {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("只支持 http/https 地址".into());
    }
    let page = crate::search::page_text(url, "https://cn.bing.com/", cancel, 12_000)
        .await
        .map_err(|e| format!("读取失败：{}", e))?;
    let text: String = page.text.chars().take(max_chars.clamp(500, 12_000)).collect();
    Ok(json!({
        "title": if page.title.is_empty() { crate::search::host_of(url) } else { page.title },
        "url": page.url,
        "text": text,
        "truncated": page.text.chars().count() > text.chars().count(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：glob 只支持 `*` / `?`，基本语义（含 `*foo*` 中缀匹配）不能退化
    #[test]
    fn glob_matches_simple_patterns() {
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "main.ts"));
        assert!(glob_match("app.?s", "app.js"));
        assert!(glob_match("*foo*", "xxfooyy"));
    }

    /// 回归：`..` 越界必须被拒绝，工作区内文件仍能正常读取
    #[test]
    fn resolve_rejects_outside_workspace() {
        let dir = std::env::temp_dir().join(format!("silo-canvas-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        std::fs::write(root.join("a.txt"), b"hello").unwrap();
        assert!(resolve(&root, "a.txt").is_ok());
        assert!(resolve(&root, "..").is_err());
        assert!(read(&root, "a.txt").unwrap()["content"].as_str().unwrap().contains("hello"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
