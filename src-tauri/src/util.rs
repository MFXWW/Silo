use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// 随机十六进制 id（byte_len 字节 → 2*byte_len 字符）
pub fn hex_id(byte_len: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; byte_len];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{:02x}", b)).collect()
}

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

/// 按字符切分，供流式分片使用
pub fn chunks_of(s: &str, size: usize) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    chars.chunks(size).map(|c| c.iter().collect()).collect()
}

static MOCK: OnceLock<bool> = OnceLock::new();

/// 模拟模式：SILO_MOCK=1 时走内置演示流，不调用真实 API
pub fn is_mock() -> bool {
    *MOCK.get_or_init(|| std::env::var("SILO_MOCK").map(|v| v == "1").unwrap_or(false))
}

/// 外部链接一律交给系统浏览器
pub fn open_external(url: &str) {
    let u = url.trim();
    if !(u.starts_with("http://") || u.starts_with("https://")) {
        return;
    }
    shell_open(u);
}

/// 用系统默认程序打开文件 / 目录 / URL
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

#[cfg(not(windows))]
pub fn shell_open(_target: &str) {}
