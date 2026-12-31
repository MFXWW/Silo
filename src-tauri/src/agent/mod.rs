//! Agent 子模块总览与 DSML 文本工具调用的兼容层。
//!
//! - `engine`：单轮模型调用与各工具的实现；
//! - `task`：统一任务循环（规划 → 执行工具 → 观察 → 交付）；
//! - `events`：状态、步骤、用量等前端事件的构造与下发；
//! - `messages`：把界面历史转成 OpenAI 兼容的消息数组；
//! - `prompt`：系统提示词、工具目录与开工前的工具规划；
//! - `state`：六节状态文档与旁路 JSONL 审计日志；
//! - `policy` / `tools`：工具风险判定与 todo 等工具实现。
//!
//! DSML 兼容层：部分模型不按 `tool_calls` 协议返回工具调用，而是把
//! `<|DSML|invoke ...>` 这类标记直接写进正文。本模块负责三件事：
//! - `has_tool_markup`：正文是否疑似混入标记（DSML + 工具语义词同时出现）；
//! - `strip_tool_markup`：只保留标记之前真正给用户看的说明文字；
//! - `parse_tool_markup`：从正文还原出 (工具名, 参数) 列表，供调用方兜底执行。
//! 三者都不修改输入文本，全部返回新值；解析失败返回空列表而不是报错。

pub mod engine;
pub mod events;
pub mod explain;
pub mod messages;
pub mod policy;
pub mod prompt;
pub mod state;
pub mod task;
pub mod tools;

use serde_json::{Map, Value};

/// 事件发射器：等价于 JS 版的 `emit(event)`
pub type Emit<'a> = &'a (dyn Fn(Value) + Sync);

/// 按 ASCII 大小写不敏感查找子串，返回原字符串中的字节位置。
///
/// 只折叠 ASCII 字母的大小写（`İ` 等非 ASCII 字符长度不变），且 ASCII 字节
/// 不会出现在多字节 UTF-8 字符内部，所以返回的字节偏移可安全用于切片。
fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// 模型可能把 DeepSeek 的 DSML 工具调用标记直接写进正文。
/// 只认同时带 DSML 与工具语义词的文本，避免误伤普通讨论。
///
/// 输入是整段正文，命中任一工具语义词即返回 true；这是给
/// `strip_tool_markup` / `parse_tool_markup` 的前置判定，本身无副作用。
pub fn has_tool_markup(text: &str) -> bool {
    find_ascii_ci(text, "dsml").is_some()
        && ["invoke", "parameter", "calls", "tool_call"]
            .iter()
            .any(|w| find_ascii_ci(text, w).is_some())
}

/// 从首个 DSML 标记所在行的行首截断，保留前面真正的说明文字。
///
/// 没有标记时原样返回（复制一份）。位置用 `find_ascii_ci` 在**原串**上定位，
/// 不能先 `to_lowercase` 再按下标切原串：`İ` 小写后长度变化会让下标越界 panic。
pub fn strip_tool_markup(text: &str) -> String {
    if let Some(pos) = find_ascii_ci(text, "dsml") {
        let line_start = text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
        return text[..line_start].trim_end().to_string();
    }
    text.to_string()
}

/* ---------------- DSML 工具调用解析 ---------------- */

/// 从正文里还原模型写进文本的工具调用（而非走 tool_calls 协议）。
///
/// 支持形如：`<|DSML|invoke name="terminal">` 里嵌若干
/// `<|DSML|parameter name="command" string="true">dir</|DSML|parameter>`，
/// 最后以 `</|DSML|invoke>` 收尾。
///
/// 实现是被动扫描器：逐字符推进，只在 `<` 处尝试读标签；读到 `invoke` 开标签
/// 就开一个新调用，`parameter` 开标签进入「收集值」状态，之后的字符全部计入当前
/// 参数缓冲区，直到遇到对应的 `</parameter>`。因此参数值里出现普通 `<` 不会破坏
/// 解析，只有 `<...>` 且词首恰好是 `dsml` 的片段才被当成标签。
///
/// 返回 `(工具名, 参数对象)` 列表，按出现顺序排列；`string="true"` 的参数保持
/// 原字符串，其余按 JSON 解析（失败则退回字符串）。解析不出来（含未闭合标签）
/// 返回空列表，调用方保留原有兜底行为，不会因为格式坏而报错。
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

/// 一个已解析的 DSML 标签：是否闭合、标签名（小写）、剩余属性串。
struct DsmlTag {
    /// 是否形如 `</|DSML|invoke>` 的闭合标签
    closing: bool,
    /// 标签名（如 `invoke` / `parameter`），统一小写便于匹配
    name: String,
    /// 标签名之后的属性原文（`|` 已替换为空格，以单个空格连接）
    attrs: String,
}

/// 读取 `<...DSML...>` 形式的标签；不是 DSML 标签就返回 None。
///
/// 返回 `(标签, 标签结束后的字节位置)`，供扫描器继续推进。兼容标记里混入
/// 空格/竖线的写法：`< | | DSML | | invoke name="x">`，判断只看去掉 `|` 后的
/// 词序列，首词必须是 `dsml`（`/` 前缀表示闭合）。已知限制：标签在第一个
/// `>` 处截止，属性值里若含 `>` 会被截断（模型输出里极少见）。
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

/// 在属性串里按名称取值；键必须位于词首，避免 `string` 命中 `xstring`。
///
/// 支持 `key="v"`、`key='v'` 与裸值 `key=v`；引号值取到配对引号为止，
/// 裸值取到下一个空白。找不到或格式不对返回 None，调用方用默认值兜底。
fn dsml_attr(attrs: &str, key: &str) -> Option<String> {
    let mut from = 0usize;
    while let Some(rel) = find_ascii_ci(&attrs[from..], key) {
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

/// `string="true"` 的按原样保留（不去空白，代码/路径里的换行有意义）；否则
/// 能解析成 JSON 非 null 值的按 JSON（数字/布尔/数组/对象）处理，失败退回原字符串。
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

    /// 验证标记检测与剥离：混入竖线空格的写法也要识别；
    /// 而正文只是在讨论「DSML 是什么」时不能被误判成工具调用。
    #[test]
    fn dsml_markup_is_detected_and_stripped() {
        let text = "我先看一下 D 盘的根目录。\n< | | DSML | | calls>\n< | | DSML | | invoke name=\"terminal\">\n< | | DSML | | parameter name=\"command\" string=\"true\">dir</ | | DSML | | parameter>\n</ | | DSML | | invoke>\n</ | | DSML | | calls>";
        assert!(has_tool_markup(text));
        assert_eq!(strip_tool_markup(text), "我先看一下 D 盘的根目录。");
        assert!(!has_tool_markup("DSML 是一种标记语言，这里只是在讨论它。"));
    }

    /// 验证标准写法的标记能被还原成一条 terminal 调用，且值按 string 保留。
    #[test]
    fn dsml_markup_parses_into_tool_calls() {
        let text = "我先看一下 D 盘的根目录。\n<|DSML|calls>\n<|DSML|invoke name=\"terminal\">\n<|DSML|parameter name=\"command\" string=\"true\">dir</|DSML|parameter>\n</|DSML|invoke>\n</|DSML|calls>";
        let calls = parse_tool_markup(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "terminal");
        assert_eq!(calls[0].1["command"], json!("dir"));
    }

    /// 验证一次回复里多次调用的解析顺序，以及未标 string 的参数按 JSON 转成数字。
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

    /// 普通文本不得凭空解析出调用，避免回答被误当工具执行。
    #[test]
    fn plain_text_has_no_tool_calls() {
        assert!(parse_tool_markup("普通回答，没有工具调用。").is_empty());
    }

    /// 防回归：`İ` 小写后变成两个码位，旧实现用「小写串的偏移」切原串会 panic；
    /// 现在必须在原串上定位，并能正确保留标记之前的说明文字。
    #[test]
    fn strip_handles_case_folding_length_changes() {
        // 「İ」小写后会变成两个码位，旧实现用小写串的偏移切原串会 panic
        let text = "İstanbul 说明\n<|DSML|invoke name=\"terminal\"></|DSML|invoke>";
        assert!(has_tool_markup(text));
        assert_eq!(strip_tool_markup(text), "İstanbul 说明");
    }
}
