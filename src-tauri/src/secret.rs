//! API Key 加密存储：Windows 上即 DPAPI（密文与当前系统账户绑定）。
//!
//! 作用：配置里的密钥不以明文落盘，而是存成 `{ v: 1, data: base64(密文) }`；
//! 换机器或换系统账户后密文解不开，由用户重新填写。
//! 具体实现（DPAPI / AES-256-GCM 解密）在 `logger` 模块，这里只保留对外入口，
//! 让 `config` / `provider` 不必直接依赖 logger。
//!
//! 对外两个入口：
//! - `encrypt_key(&str) -> Option<Value>`：明文 → `{v,data}`；空串或加密失败返回 None；
//! - `decrypt_key(&Value) -> String`：密文 → 明文；解不开（换机器 / 数据损坏）返回空串。
#[allow(unused_imports)]
pub use crate::logger::{decrypt_key, encrypt_key};
