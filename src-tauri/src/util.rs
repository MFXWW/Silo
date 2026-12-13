//! 通用小工具集合，与业务无关，供各模块复用：
//! - 标识/时间：`hex_id`、`now_ms`、`stamp_zh`、`today_zh`
//! - 文本：`chunks_of`、`trunc`、`squeeze_trunc`、`sstr`（均按字符边界处理，不切碎 UTF-8）
//! - JSON：`extract_json_object`
//! - 环境/系统：`is_mock`、`open_external`、`shell_open`

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// 随机十六进制 id（byte_len 字节 → 2*byte_len 字符）
pub fn hex_id(byte_len: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; byte_len];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{:02x}", b)).collect()
}

/// 当前 UNIX 时间戳（毫秒）。系统时钟早于 1970 时返回 0。
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 类似 `toLocaleString('zh-CN', {hour12:false})`：2026/12/5 19:13:47
pub fn stamp_zh() -> String {
    let now = chrono::Local::now();
    format!(
        "{}/{}/{} {:02}:{:02}:{:02}",
        chrono::Datelike::year(&now),
        chrono::Datelike::month(&now),
        chrono::Datelike::day(&now),
        chrono::Timelike::hour(&now),
        chrono::Timelike::minute(&now),
        chrono::Timelike::second(&now)
    )
}

/// 类似 `toLocaleDateString('zh-CN', {month:'long', weekday:'long'})`：2026年12月5日星期六
pub fn today_zh() -> String {
    let now = chrono::Local::now();
    let wd = ["星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日"]
        [chrono::Datelike::weekday(&now).num_days_from_monday() as usize];
    format!(
        "{}年{}月{}日{}",
        chrono::Datelike::year(&now),
        chrono::Datelike::month(&now),
        chrono::Datelike::day(&now),
        wd
    )
}

/// 把字符串按字符切成固定大小的块，用于模拟流式输出。
///
/// 「字符」而非字节，所以中文不会被切碎。`size == 0` 时按 1 处理（否则 `chunks` 会 panic）。
pub fn chunks_of(s: &str, size: usize) -> Vec<String> {
    let size = size.max(1);
    let chars: Vec<char> = s.chars().collect();
    chars.chunks(size).map(|c| c.iter().collect()).collect()
}

/// 按字符数截断（不破坏 UTF-8 边界）：保留前 `n` 个字符，`n=0` 得空串。
/// 本函数不追加省略号，调用方需要时自行拼接。
pub fn trunc(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// 先把所有连续空白（含换行）折叠成单个空格，再按字符数截断。
/// 适合写入日志/单行摘要；同样不追加省略号。
pub fn squeeze_trunc(s: &str, n: usize) -> String {
    trunc(&s.split_whitespace().collect::<Vec<_>>().join(" "), n)
}

/// 读取 JSON 对象里的字符串字段；缺失、null 或非字符串一律返回空串。
/// 返回引用而非拷贝，调用方需要拥有权时自行 `to_string()`。
pub fn sstr<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("")
}

/// 从可能夹杂前后文的模型输出里提取首个完整且配对的 JSON 对象。
///
/// 扫描从首个 `{` 开始并按花括号深度配对；字符串字面量内的 `{` / `}` 不参与配对
/// （正确跳过 `\"` 转义），深度归零即截取。因此正文夹带的孤立花括号不会像
/// 「首个 `{` 到末个 `}`」那样把子串截错。首个配对片段不合法或没有闭合时返回 `None`。
pub fn extract_json_object(text: &str) -> Option<Value> {
    let start = text.find('{')?;
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    let mut end = None;
    // 按字节扫：`{` `}` `"` `\\` 都是 ASCII，不会落在多字节字符中间
    for i in start..bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let end = end?;
    serde_json::from_str::<Value>(&text[start..=end]).ok()
}

/// 模拟模式开关缓存：环境变量只在首次调用时读一次。
static MOCK: OnceLock<bool> = OnceLock::new();

/// 模拟模式：SILO_MOCK=1 时走内置演示流，不调用真实 API。
/// 结果缓存，运行中改环境变量不生效。
pub fn is_mock() -> bool {
    *MOCK.get_or_init(|| std::env::var("SILO_MOCK").map(|v| v == "1").unwrap_or(false))
}

/// 外部链接一律交给系统浏览器；非 http(s) 或空白输入直接忽略（防 `file://` 等滥用）。
pub fn open_external(url: &str) {
    let u = url.trim();
    if !(u.starts_with("http://") || u.starts_with("https://")) {
        return;
    }
    shell_open(u);
}

/// 用系统默认程序打开文件 / 目录 / URL（Windows：`ShellExecuteW("open", ...)`）。
/// 不等待、不检查返回值，失败静默。调用方需自行校验 `target`。
#[cfg(windows)]
pub fn shell_open(target: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let op = HSTRING::from("open");
    let file = HSTRING::from(target);
    unsafe {
        let _ = ShellExecuteW(
            None,
            &op,
            &file,
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// 非 Windows 平台的空实现，保证跨平台可编译。
#[cfg(not(windows))]
pub fn shell_open(_target: &str) {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 前后夹带花括号：对象后的孤立 `}` 不应被吞进 JSON 子串。
    #[test]
    fn extract_json_ignores_trailing_stray_braces() {
        let text = r#"前缀 {"a": 1, "b": [2, 3]} 后缀 }"#;
        assert_eq!(
            extract_json_object(text),
            Some(json!({"a": 1, "b": [2, 3]}))
        );
    }

    /// 字符串内的花括号不参与配对，末尾夹带多余 `}` 也能截对。
    #[test]
    fn extract_json_respects_braces_inside_strings() {
        let text = r#"说明：{"text": "带 } 和 { 的字符串", "ok": true} 之后 }"#;
        assert_eq!(
            extract_json_object(text),
            Some(json!({"text": "带 } 和 { 的字符串", "ok": true}))
        );
    }

    /// 基础边界：无对象、只有未闭合的 `{` 返回 None；空对象能识别。
    #[test]
    fn extract_json_handles_edges() {
        assert_eq!(extract_json_object("没有花括号"), None);
        assert_eq!(extract_json_object("只有左括号 {"), None);
        assert_eq!(extract_json_object("{}"), Some(json!({})));
    }

    /// size == 0 不得 panic，按 1 处理。
    #[test]
    fn chunks_of_zero_size_does_not_panic() {
        assert_eq!(chunks_of("abc", 0), vec!["a", "b", "c"]);
    }
}
