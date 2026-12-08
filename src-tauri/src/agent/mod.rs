pub mod engine;
pub mod events;
pub mod policy;
pub mod prompt;
pub mod state;
pub mod task;
pub mod tools;

use serde_json::{Map, Value};

/// 事件发射器：等价于 JS 版的 `emit(event)`
pub type Emit<'a> = &'a (dyn Fn(Value) + Sync);

/// 模型可能把 DeepSeek 的 DSML 工具调用标记直接写进正文。
/// 只认同时带 DSML 与工具语义词的文本，避免误伤普通讨论。
pub fn has_tool_markup(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("dsml")
        && (lower.contains("invoke")
            || lower.contains("parameter")
            || lower.contains("calls")
            || lower.contains("tool_call"))
}

/// 从首个 DSML 标记所在行的行首截断，保留前面真正的说明文字。
pub fn strip_tool_markup(text: &str) -> String {
    let lower = text.to_lowercase();
    if let Some(pos) = lower.find("dsml") {
        let line_start = text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
        return text[..line_start].trim_end().to_string();
    }
    text.to_string()
}

/* ---------------- DSML 工具调用解析 ---------------- */

/// 从正文里还原模型写进文本的工具调用（而非走 tool_calls 协议）。
/// 支持形如：
/// `<|DSML|invoke name="terminal"><|DSML|parameter name="command" string="true">dir</|DSML|parameter></|DSML|invoke>`
/// 返回 (工具名, 参数) 列表；解析不出来就返回空，调用方保留原有兜底行为。
pub fn parse_tool_markup(text: &str) -> Vec<(String, Value)> {
    if !has_tool_markup(text) {
        return Vec::new();
    }
    let mut calls: Vec<(String, Value)> = Vec::new();
    let mut cur: Option<(String, Map<String, Value>)> = None;
    let mut param: Option<(String, String, bool)> = None;
    let mut i = 0usize;
    while i < text.len() {
        if text.as_bytes()[i] == b'<' {
            if let Some((tag, next)) = read_dsml_tag(text, i) {
                match tag.name.as_str() {
                    "invoke" => {
                        if tag.closing {
                            if let Some((name, args)) = cur.take() {
                                if !name.is_empty() {
                                    calls.push((name, Value::Object(args)));
                                }
                            }
                        } else {
                            let name = dsml_attr(&tag.attrs, "name").unwrap_or_default();
                            cur = Some((name, Map::new()));
                        }
                    }
                    "parameter" => {
                        if tag.closing {
                            if let Some((pname, val, is_string)) = param.take() {
                                if let Some((_, args)) = cur.as_mut() {
                                    if !pname.is_empty() {
                                        args.insert(pname, dsml_value(&val, is_string));
                                    }
                                }
                            }
                        } else {
                            let pname = dsml_attr(&tag.attrs, "name").unwrap_or_default();
                            let is_string = dsml_attr(&tag.attrs, "string")
                                .map(|v| v.eq_ignore_ascii_case("true"))
                                .unwrap_or(false);
                            param = Some((pname, String::new(), is_string));
                        }
                    }
                    _ => {}
                }
                i = next;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        if let Some((_, buf, _)) = param.as_mut() {
            buf.push(ch);
        }
        i += ch.len_utf8();
    }
    calls
}

struct DsmlTag {
    closing: bool,
    name: String,
    attrs: String,
}

/// 读取 `<...DSML...>` 形式的标签；不是 DSML 标签就返回 None。
/// 兼容标记里混入空格的写法：`< | | DSML | | invoke name="x">`。
fn read_dsml_tag(text: &str, lt: usize) -> Option<(DsmlTag, usize)> {
    let gt = lt + text[lt..].find('>')?;
    let cleaned: String = text[lt + 1..gt]
        .chars()
        .map(|c| if c == '|' { ' ' } else { c })
        .collect();
    let mut words = cleaned.split_whitespace();
    let mut closing = false;
    let mut head = words.next()?;
    if head == "/" {
        closing = true;
        head = words.next()?;
    } else if let Some(h) = head.strip_prefix('/') {
        closing = true;
        head = h;
    }
    if !head.eq_ignore_ascii_case("dsml") {
        return None;
    }
    let name = words.next().unwrap_or("").to_string();
    let attrs = words.collect::<Vec<_>>().join(" ");
    Some((
        DsmlTag {
            closing,
            name: name.to_lowercase(),
            attrs,
        },
        gt + 1,
    ))
}

fn dsml_attr(attrs: &str, key: &str) -> Option<String> {
    let lower = attrs.to_lowercase();
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find(key) {
        let at = from + rel;
        from = at + key.len();
        // 属性名必须位于词首，避免 `string` 命中 `xstring`
        if at > 0 && !attrs.as_bytes()[at - 1].is_ascii_whitespace() {
            continue;
        }
        let rest = attrs[from..].trim_start();
        let rest = match rest.strip_prefix('=') {
            Some(r) => r.trim_start(),
            None => continue,
        };
        return match rest.chars().next() {
            Some(q @ ('"' | '\'')) => rest[1..].find(q).map(|end| rest[1..1 + end].to_string()),
            Some(_) => Some(rest.split_whitespace().next().unwrap_or("").to_string()),
            None => None,
        };
    }
    None
}

/// `string="true"` 的按原样保留；否则能解析成 JSON 的按 JSON（数字/布尔/对象）处理。
fn dsml_value(raw: &str, is_string: bool) -> Value {
    let text = raw.trim();
    if is_string {
        return Value::String(raw.to_string());
    }
    if text.is_empty() {
        return Value::String(String::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(v) if !v.is_null() => v,
        _ => Value::String(raw.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dsml_markup_is_detected_and_stripped() {
        let text = "我先看一下 D 盘的根目录。\n< | | DSML | | calls>\n< | | DSML | | invoke name=\"terminal\">\n< | | DSML | | parameter name=\"command\" string=\"true\">dir</ | | DSML | | parameter>\n</ | | DSML | | invoke>\n</ | | DSML | | calls>";
        assert!(has_tool_markup(text));
        assert_eq!(strip_tool_markup(text), "我先看一下 D 盘的根目录。");
        assert!(!has_tool_markup("DSML 是一种标记语言，这里只是在讨论它。"));
    }

    #[test]
    fn dsml_markup_parses_into_tool_calls() {
        let text = "我先看一下 D 盘的根目录。\n<|DSML|calls>\n<|DSML|invoke name=\"terminal\">\n<|DSML|parameter name=\"command\" string=\"true\">dir</|DSML|parameter>\n</|DSML|invoke>\n</|DSML|calls>";
        let calls = parse_tool_markup(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "terminal");
        assert_eq!(calls[0].1["command"], json!("dir"));
    }

    #[test]
    fn dsml_markup_tolerates_spaces_and_multiple_calls() {
        let text = "< | | DSML | | invoke name=\"file_read\">\n< | | DSML | | parameter name=\"path\" string=\"true\">src/main.rs</ | | DSML | | parameter>\n</ | | DSML | | invoke>\n<|DSML|invoke name=\"todo\">\n<|DSML|parameter name=\"count\">3</|DSML|parameter>\n</|DSML|invoke>";
        let calls = parse_tool_markup(text);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "file_read");
        assert_eq!(calls[0].1["path"], json!("src/main.rs"));
        assert_eq!(calls[1].0, "todo");
        assert_eq!(calls[1].1["count"], json!(3));
    }

    #[test]
    fn plain_text_has_no_tool_calls() {
        assert!(parse_tool_markup("普通回答，没有工具调用。").is_empty());
    }
}
