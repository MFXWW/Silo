//! Canvas 后端句柄实现：工作区文件与网页的只读数据操作。
//!
//! 这些操作由 Rust 直接执行并把摘要返回给模型，前端只负责展示；
//! 视图类操作（滚动、聚焦、选中）走前端 RPC，见 `manager`。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::cancel::Cancel;

const MAX_TEXT: usize = 512 * 1024;
const MAX_IMAGE: u64 = 8 * 1024 * 1024;
const MAX_LIST: usize = 300;

/// 工作区根目录（canonicalize 后用于越界判断）
pub fn root_of(workspace: &str) -> Result<PathBuf, String> {
    let base = if workspace.trim().is_empty() {
        std::env::current_dir().map_err(|e| e.to_string())?
    } else {
        PathBuf::from(workspace.trim())
    };
    base.canonicalize().map_err(|_| "工作区目录不可用".to_string())
}

/// 把相对路径解析到工作区内；越界或不存在返回错误
pub fn resolve(root: &Path, rel: &str) -> Result<PathBuf, String> {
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
        return Err("只允许访问工作区内的路径".into());
    }
    Ok(canonical)
}

fn show_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().to_string();
    if rel.is_empty() {
        ".".to_string()
    } else {
        rel
    }
}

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

fn mime_of(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => "image/jpeg",
    }
}

pub fn list(root: &Path, rel: &str) -> Result<Value, String> {
    let dir = resolve(root, rel)?;
    if !dir.is_dir() {
        return Err("不是目录".into());
    }
    let mut entries: Vec<Value> = Vec::new();
    let rd = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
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
    entries.truncate(MAX_LIST);
    Ok(json!({
        "kind": "dir",
        "path": show_path(root, &dir),
        "entries": entries,
    }))
}

/// 读取文本 / 图片 / diff，供 files 画布显示与模型摘要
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

/// 文件名 / 内容检索，返回命中列表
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

    #[test]
    fn glob_matches_simple_patterns() {
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "main.ts"));
        assert!(glob_match("app.?s", "app.js"));
        assert!(glob_match("*foo*", "xxfooyy"));
    }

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
