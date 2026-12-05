//! API Key 加密存储：Windows 上即 DPAPI（密文与当前系统账户绑定）。
//! 具体实现在 logger 模块里，这里只保留对外入口。
#[allow(unused_imports)]
pub use crate::logger::{decrypt_key, encrypt_key};
