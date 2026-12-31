//! 外置前端资源：便携版 exe 同级若存在 `renderer\` 且指纹与当前 exe 一致，
//! 就优先从磁盘读取页面资源，而不是使用编译期内嵌的那一份。
//!
//! 用途：`build-frontend.bat` 只构建并同步 `src\renderer`，不重新编译 Rust。
//! 指纹（exe 大小 + 最后修改时间）写在 `renderer\.silo-frontend`：完整打包
//! 替换 exe 后指纹不再匹配，自动回落到内嵌资源，避免旧的外置前端盖过新 exe。

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use tauri::utils::assets::{AssetKey, AssetsIter, CspHash};
use tauri::{Assets, Runtime};

/// 记录 exe 指纹的文件名（位于外置前端目录内）
pub const STAMP_FILE: &str = ".silo-frontend";

/// 生成 exe 指纹：`<字节数>:<最后修改时间（Unix 毫秒）>`；取不到元数据时返回 None。
fn exe_stamp(exe: &Path) -> Option<String> {
    let meta = std::fs::metadata(exe).ok()?;
    let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    Some(format!("{}:{}", meta.len(), mtime))
}

/// 按给定 exe 路径解析外置前端目录（[`external_dir`] 的可测试内核）。
///
/// 条件：exe 同级 `renderer\` 存在、含 `index.html`，且指纹文件与 exe 当前指纹一致；
/// 任一不满足返回 None。
fn resolve_external(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?.join("renderer");
    if !dir.join("index.html").is_file() {
        return None;
    }
    let stamp = std::fs::read_to_string(dir.join(STAMP_FILE)).ok()?;
    let current = exe_stamp(exe)?;
    (stamp.trim() == current).then_some(dir)
}

/// 解析当前进程可用的外置前端目录；没有或不匹配时返回 None（使用内嵌资源）。
pub fn external_dir() -> Option<PathBuf> {
    resolve_external(&std::env::current_exe().ok()?)
}

/// 把资源键（如 `/app.js`）映射到外置目录内的文件并读取。
///
/// 只接受纯相对路径分段：空段、`.`、`..`、反斜杠、冒号一律拒绝，避免越出目录。
fn read_disk(dir: &Path, key: &AssetKey) -> Option<Vec<u8>> {
    let rel = key.as_ref().trim_start_matches('/');
    if rel.is_empty() {
        return None;
    }
    let mut path = dir.to_path_buf();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') || seg.contains(':') {
            return None;
        }
        path.push(seg);
    }
    if path.is_file() {
        std::fs::read(&path).ok()
    } else {
        None
    }
}

/// 优先磁盘、缺失时回落到内嵌资源的 [`Assets`] 实现。
///
/// `iter` / `csp_hashes` 直接委托内嵌资源：本应用 CSP 为 `null`，不依赖资源哈希。
pub struct FrontendAssets<R: Runtime> {
    disk: Option<PathBuf>,
    embedded: Box<dyn Assets<R>>,
}

impl<R: Runtime> FrontendAssets<R> {
    /// 用内嵌资源作为回落，外加给定的外置目录（None 时与内嵌行为完全一致）。
    pub fn new(embedded: Box<dyn Assets<R>>, disk: Option<PathBuf>) -> Self {
        Self { disk, embedded }
    }
}

impl<R: Runtime> Assets<R> for FrontendAssets<R> {
    fn setup(&self, app: &tauri::App<R>) {
        self.embedded.setup(app);
    }

    fn get(&self, key: &AssetKey) -> Option<Cow<'_, [u8]>> {
        if let Some(dir) = &self.disk {
            if let Some(bytes) = read_disk(dir, key) {
                return Some(Cow::Owned(bytes));
            }
        }
        self.embedded.get(key)
    }

    fn iter(&self) -> Box<AssetsIter<'_>> {
        self.embedded.iter()
    }

    fn csp_hashes(&self, html_path: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
        self.embedded.csp_hashes(html_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 独立临时目录；用完即删。
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("silo-frontend-{tag}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 指纹匹配且 index.html 存在才启用外置目录；指纹过期或缺入口页都回落内嵌。
    #[test]
    fn external_dir_requires_matching_stamp() {
        let tmp = TempDir::new("stamp");
        let exe = tmp.0.join("Silo.exe");
        std::fs::write(&exe, b"fake-exe").unwrap();
        let renderer = tmp.0.join("renderer");
        std::fs::create_dir_all(&renderer).unwrap();

        let stamp = renderer.join(STAMP_FILE);
        std::fs::write(renderer.join("index.html"), "<html></html>").unwrap();
        std::fs::write(&stamp, exe_stamp(&exe).unwrap()).unwrap();
        assert_eq!(resolve_external(&exe), Some(renderer.clone()));

        // 完整打包替换 exe 后指纹对不上
        std::fs::write(&stamp, "1:1").unwrap();
        assert_eq!(resolve_external(&exe), None);

        // 指纹匹配但缺入口页
        std::fs::write(&stamp, exe_stamp(&exe).unwrap()).unwrap();
        std::fs::remove_file(renderer.join("index.html")).unwrap();
        assert_eq!(resolve_external(&exe), None);
    }

    /// 资源键只能映射到目录内的普通相对路径，`..`、反斜杠、盘符一律拒绝。
    #[test]
    fn read_disk_blocks_path_traversal() {
        let tmp = TempDir::new("traversal");
        let dir = tmp.0.join("renderer");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(tmp.0.join("secret.txt"), "secret").unwrap();
        std::fs::write(dir.join("app.js"), "console.log(1)").unwrap();

        assert_eq!(read_disk(&dir, &AssetKey::from("app.js")), Some(b"console.log(1)".to_vec()));
        assert_eq!(read_disk(&dir, &AssetKey::from("../secret.txt")), None);
        assert_eq!(read_disk(&dir, &AssetKey::from("a/../../secret.txt")), None);
        assert_eq!(read_disk(&dir, &AssetKey::from("a\\b.js")), None);
        assert_eq!(read_disk(&dir, &AssetKey::from("C:/Windows/win.ini")), None);
        assert_eq!(read_disk(&dir, &AssetKey::from("missing.js")), None);
    }
}
