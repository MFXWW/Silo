use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use base64::Engine;
use serde_json::{json, Value};

use crate::paths;

static QUIET: AtomicBool = AtomicBool::new(false);

/// 命令行模式下关掉 stdout 日志，避免污染工具输出（文件日志照写）
pub fn set_quiet(v: bool) {
    QUIET.store(v, Ordering::Relaxed);
}

/// 应用日志：data/app.log（GUI 子系统看不到 stdout，出问题只能看这个文件）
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

static LOG_READY: OnceLock<()> = OnceLock::new();

fn append_log_line(line: &str) {
    let dir = paths::data_dir();
    let file = dir.join("app.log");
    LOG_READY.get_or_init(|| {
        if let Ok(meta) = std::fs::metadata(&file) {
            if meta.len() > 512 * 1024 {
                let _ = std::fs::write(&file, b"");
            }
        }
    });
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .and_then(|mut f| {
            use std::io::Write;
            writeln!(f, "{}", line)
        });
}

/* ---------------- API Key 加密（DPAPI） ---------------- */

/// 写入配置的密文：{ v:1, data: base64(DPAPI 密文) }
/// 与 Electron safeStorage 的 v1 格式互通，旧配置可直接解开。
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

/// 解密失败一律返回空串（换机器 / 文件损坏），由用户重新填写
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
            // Electron 在 Windows 上直接存 DPAPI 密文；部分版本带 v10 前缀
            let blob = raw.strip_prefix(b"v10".as_slice()).unwrap_or(&raw);
            dpapi_unprotect(blob)
                .and_then(|b| String::from_utf8(b).ok())
                .unwrap_or_default()
        }
        2 => aes_decrypt(&raw).unwrap_or_default(),
        _ => String::new(),
    }
}

/// 纯 Node 环境（tools/silo-config.js）写入的 AES-256-GCM：
/// base64(iv[12] || tag[16] || ciphertext)，密钥在 data/.keyring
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

fn local_keyring() -> Option<Vec<u8>> {
    let file = paths::data_dir().join(".keyring");
    if let Ok(buf) = std::fs::read(&file) {
        if buf.len() == 32 {
            return Some(buf);
        }
    }
    None
}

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

#[cfg(not(windows))]
fn dpapi_protect(_data: &[u8]) -> Option<Vec<u8>> {
    None
}

#[cfg(not(windows))]
fn dpapi_unprotect(_data: &[u8]) -> Option<Vec<u8>> {
    None
}

/// 供其它模块引用，避免未使用告警
#[allow(dead_code)]
pub fn config_exists() -> bool {
    Path::new(&paths::config_path()).exists()
}
