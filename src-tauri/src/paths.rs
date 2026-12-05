use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write-probe");
    let ok = std::fs::write(&probe, b"1").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

fn resolve() -> PathBuf {
    if let Ok(dir) = std::env::var("SILO_DATA") {
        if !dir.trim().is_empty() {
            let p = PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
    }

    // 开发构建：项目根目录的 data/
    if cfg!(debug_assertions) {
        let project = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(|p| p.join("data"))
            .unwrap_or_else(|| PathBuf::from("data"));
        if writable(&project) {
            return project;
        }
    }

    // 打包后：优先 exe 同级 data/（便携），不可写时回退 %APPDATA%\Silo\data
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join("data");
            if writable(&portable) {
                return portable;
            }
        }
    }
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    let fallback = PathBuf::from(appdata).join("Silo").join("data");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

pub fn data_dir() -> PathBuf {
    DATA_DIR.get_or_init(resolve).clone()
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn sessions_path() -> PathBuf {
    data_dir().join("sessions.json")
}

pub fn images_dir() -> PathBuf {
    data_dir().join("images")
}

pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

pub fn window_state_path() -> PathBuf {
    data_dir().join("window.json")
}
