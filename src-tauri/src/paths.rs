//! 数据目录解析：应用所有持久化文件（配置、会话、图片、日志、窗口状态）的根。
//!
//! 解析优先级（先命中先用）：
//! 1. 环境变量 `SILO_DATA`（去空白后非空即用，目录不存在会尝试创建）；
//! 2. debug 构建：项目根 `data/`（`src-tauri` 的上一级），便于开发时直接查看数据；
//! 3. 打包后：exe 同级 `data/`（便携版，整个目录可随 U 盘搬走）；
//! 4. 兜底 `%APPDATA%\Silo\data`。
//!
//! 结果由 [`data_dir`] 在进程内缓存一次：启动后再改 `SILO_DATA` 不会生效。
//! 注意返回的路径不一定已存在，调用方写文件前需自行创建目录。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 进程级缓存：首次调用 [`data_dir`] 时解析一次，之后不再重算
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// 判断目录是否可写：先递归创建目录，再写探针文件 `.write-probe` 后删除。
///
/// 副作用：会在目标目录短暂留下探针文件；若创建成功但写失败，空目录会残留。
/// 只用于挑选数据目录，不要用它对用户路径做权限校验。
fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write-probe");
    let ok = std::fs::write(&probe, b"1").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// 按模块说明里的优先级解析数据目录；不做缓存，缓存由 [`data_dir`] 负责。
///
/// `SILO_DATA` 分支只尽力 `create_dir_all`，失败也照样返回该路径；
/// 若最终回退到 `%APPDATA%`，同样只尽力创建。
fn resolve() -> PathBuf {
    // 1) 显式覆盖：测试、便携部署、多实例隔离都靠它
    if let Ok(dir) = std::env::var("SILO_DATA") {
        if !dir.trim().is_empty() {
            let p = PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
    }

    // 2) 开发构建：项目根目录的 data/（`CARGO_MANIFEST_DIR` 指向 src-tauri）
    if cfg!(debug_assertions) {
        let project = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(|p| p.join("data"))
            .unwrap_or_else(|| PathBuf::from("data"));
        if writable(&project) {
            return project;
        }
    }

    // 3) 打包后：优先 exe 同级 data/（便携），不可写时回退 %APPDATA%\Silo\data
    //    装在 Program Files 等受保护目录时 exe 同级通常不可写，会走兜底分支。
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

/// 取数据目录，首次调用时解析并缓存（见模块说明）。
///
/// 每次调用都克隆一份 `PathBuf`，调用方可以自由移动；目录本身不保证已创建。
/// 所有 `*_path` 辅助函数都基于它，测试里可用 `SILO_DATA` 隔离真实数据。
pub fn data_dir() -> PathBuf {
    DATA_DIR.get_or_init(resolve).clone()
}

/// `config.json`：模型 API 配置、工作区、开关项（读写见 `config.rs`）
pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

/// `sessions.json`：会话/任务列表及消息历史（读写见 `store.rs` 模块说明）
pub fn sessions_path() -> PathBuf {
    data_dir().join("sessions.json")
}

/// `images/`：聊天图片附件目录，文件名形如 `<hex>.<ext>`，历史里只存文件名
pub fn images_dir() -> PathBuf {
    data_dir().join("images")
}

/// `logs/`：按会话的 JSONL 审计日志（`<sessionId>.jsonl`，写入见 `agent/state.rs`）
pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

/// `window.json`：窗口位置/尺寸，启动时由 `window::initial_bounds` 读取套用
pub fn window_state_path() -> PathBuf {
    data_dir().join("window.json")
}
