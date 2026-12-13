//! 应用日志与 API Key 加密。
//!
//! - 应用日志：追加写入 `<data>/app.log`，每行 `RFC3339(毫秒, Z) 消息`。
//!   GUI 子系统没有控制台，排查启动、窗口、网络问题主要看这个文件；
//!   debug 构建同时打印到 stdout。
//! - API Key：存盘前用 Windows DPAPI 加密为 `{v:1, data:<base64>}`，与旧 Electron 版
//!   `safeStorage` 互通；另兼容纯 Node 工具写入的 AES-256-GCM（`v:2`）。
//!
//! 按会话的 JSONL 审计日志不在这里，见 `agent/state.rs::append_log`。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use base64::Engine;
use serde_json::{json, Value};

use crate::paths;

/// CLI 模式是否静默：为 true 时不写 stdout，但文件日志照旧
static QUIET: AtomicBool = AtomicBool::new(false);

/// 命令行模式下关掉 stdout 日志，避免污染工具输出（文件日志照写）。
/// 只影响 debug 构建的打印分支，发布版本来就不打印。
pub fn set_quiet(v: bool) {
    QUIET.store(v, Ordering::Relaxed);
}

/// 写一条应用日志：`<RFC3339 毫秒, Z> <msg>`，追加到 `<data>/app.log`。
///
/// - GUI 子系统没有 stdout，出问题只能看这个文件；
/// - debug 构建且未 `set_quiet(true)` 时同时打印到 stdout；
/// - 每条日志都会打开/关闭文件一次，高频调用（如逐帧流式输出）不适合。
/// - 写入失败（磁盘满、目录只读）被静默忽略，日志不能反过来让主流程失败。
pub fn log(msg: &str) {
    let line = format!(
        "{} {}",
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        msg
    );
    #[cfg(debug_assertions)]
    if !QUIET.load(Ordering::Relaxed) {
        println!("{}", line);
    }
    append_log_line(&line);
}

/// `app.log` 超过该大小就轮转
const MAX_LOG_BYTES: u64 = 512 * 1024;
/// 每写入多少行检查一次文件大小：避免每条日志都做一次 metadata 系统调用
const SIZE_CHECK_EVERY: u64 = 64;

/// 写日志计数器：第 0 次（启动后首条）与之后每 [`SIZE_CHECK_EVERY`] 次做一次大小检查
static LOG_WRITES: AtomicU64 = AtomicU64::new(0);

/// 追加一行到 `app.log`；周期性检查大小，超限时轮转为 `app.log.1`。
///
/// 检查用计数器摊到每 [`SIZE_CHECK_EVERY`] 次写入，长时间运行也不会让文件无限增长；
/// 所有 IO 错误静默忽略。
fn append_log_line(line: &str) {
    let dir = paths::data_dir();
    let file = dir.join("app.log");
    // 廉价计数 + 周期性 metadata：既不会每条日志一次系统调用，也不会永久跳过检查
    let n = LOG_WRITES.fetch_add(1, Ordering::Relaxed);
    if n % SIZE_CHECK_EVERY == 0 {
        rotate_if_needed(&file);
    }
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .and_then(|mut f| {
            use std::io::Write;
            writeln!(f, "{}", line)
        });
}

/// 文件超过 [`MAX_LOG_BYTES`] 时改名为 `app.log.1`（覆盖旧备份）。
/// Windows 上 rename 不能覆盖已存在文件，所以先删旧备份；错误静默忽略。
fn rotate_if_needed(file: &std::path::Path) {
    if let Ok(meta) = std::fs::metadata(file) {
        if meta.len() > MAX_LOG_BYTES {
            let bak = file.with_extension("log.1"); // app.log → app.log.1
            let _ = std::fs::remove_file(&bak);
            let _ = std::fs::rename(file, &bak);
        }
    }
}

/* ---------------- API Key 加密（DPAPI） ---------------- */

/// 写入配置的密文：{ v:1, data: base64(DPAPI 密文) }
/// 与 Electron safeStorage 的 v1 格式互通，旧配置可直接解开。
///
/// 入参为空串或 DPAPI 调用失败时返回 `None`（调用方不要用它覆盖已有密文）；
/// 密文绑定当前 Windows 用户，换机器/换用户都解不开。
pub fn encrypt_key(text: &str) -> Option<Value> {
    if text.is_empty() {
        return None;
    }
    let blob = dpapi_protect(text.as_bytes())?;
    Some(json!({
        "v": 1,
        "data": base64::engine::general_purpose::STANDARD.encode(blob),
    }))
}

/// 解密配置里的 API Key，兼容两种历史格式：
/// - `v:1`：Windows DPAPI 密文（Electron `safeStorage` 同格式，部分版本带 `v10` 前缀）；
/// - `v:2`：纯 Node 工具（`tools/silo-config.js`）用 AES-256-GCM 写的密文。
///
/// 任何失败（字段缺失、base64 非法、换机器、`.keyring` 丢失）都返回空串，
/// 由用户重新填写，不向调用方区分具体原因。
pub fn decrypt_key(obj: &Value) -> String {
    let data = match obj.get("data").and_then(|v| v.as_str()) {
        Some(d) => d,
        None => return String::new(),
    };
    let raw = match base64::engine::general_purpose::STANDARD.decode(data.trim()) {
        Ok(b) => b,
        Err(_) => return String::new(),
    };
    match obj.get("v").and_then(|v| v.as_i64()).unwrap_or(0) {
        1 => {
            // Electron 在 Windows 上直接存 DPAPI 密文；部分版本带 v10 前缀。
            // 密文本身前 3 字节也可能恰好是 `v10`，所以先要求剥离后仍有足够长度，
            // 且去掉前缀解不开时再按原始字节重试，避免误截断真正的密文。
            let blob = match raw.len() {
                n if n > 3 + 16 && raw.starts_with(b"v10") => {
                    dpapi_unprotect(&raw[3..]).or_else(|| dpapi_unprotect(&raw))
                }
                _ => dpapi_unprotect(&raw),
            };
            blob.and_then(|b| String::from_utf8(b).ok())
                .unwrap_or_default()
        }
        2 => aes_decrypt(&raw).unwrap_or_default(),
        _ => String::new(),
    }
}

/// 纯 Node 环境（tools/silo-config.js）写入的 AES-256-GCM：
/// base64(iv[12] || tag[16] || ciphertext)，密钥在 data/.keyring
///
/// aes-gcm 要求的载荷是 `ciphertext || tag`，所以这里把 tag 挪到密文末尾；
/// 返回 `None` 表示长度不足、密钥缺失、认证失败或明文不是 UTF-8。
fn aes_decrypt(raw: &[u8]) -> Option<String> {
    use aes_gcm::aead::Aead;
    use aes_gcm::{Aes256Gcm, KeyInit, Nonce};

    if raw.len() < 28 {
        return None;
    }
    let key = local_keyring()?;
    let cipher = Aes256Gcm::new_from_slice(&key).ok()?;
    let nonce = Nonce::from_slice(&raw[0..12]);
    // aes-gcm 的载荷是 ciphertext || tag
    let mut sealed = Vec::with_capacity(raw.len() - 12);
    sealed.extend_from_slice(&raw[28..]);
    sealed.extend_from_slice(&raw[12..28]);
    let plain = cipher.decrypt(nonce, sealed.as_slice()).ok()?;
    String::from_utf8(plain).ok()
}

/// 读取 AES 密钥文件 `<data>/.keyring`，只有长度正好 32 字节才有效。
/// 缺失或长度不对返回 `None`；不会现场生成新密钥，避免悄悄让旧密文失效。
fn local_keyring() -> Option<Vec<u8>> {
    let file = paths::data_dir().join(".keyring");
    if let Ok(buf) = std::fs::read(&file) {
        if buf.len() == 32 {
            return Some(buf);
        }
    }
    None
}

/// 调用 Windows DPAPI（当前用户范围）加密任意字节；失败返回 `None`。
/// 输出缓冲区来自系统堆，复制后必须 `LocalFree`。
#[cfg(windows)]
fn dpapi_protect(data: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};

    let mut input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(&mut input, None, None, None, None, 0, &mut out).ok()?;
        let slice = std::slice::from_raw_parts(out.pbData, out.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(HLOCAL(out.pbData as *mut _));
        Some(result)
    }
}

/// 调用 Windows DPAPI 解密 [`dpapi_protect`] 的输出；用户不匹配或数据损坏时返回 `None`。
#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};

    let mut input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&mut input, None, None, None, None, 0, &mut out).ok()?;
        let slice = std::slice::from_raw_parts(out.pbData, out.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(HLOCAL(out.pbData as *mut _));
        Some(result)
    }
}

/// 非 Windows 平台没有 DPAPI：始终返回 `None`，因此 [`encrypt_key`] 也写不出密文。
#[cfg(not(windows))]
fn dpapi_protect(_data: &[u8]) -> Option<Vec<u8>> {
    None
}

/// 非 Windows 平台的空实现；`v:2`（AES）分支仍可用。
#[cfg(not(windows))]
fn dpapi_unprotect(_data: &[u8]) -> Option<Vec<u8>> {
    None
}
