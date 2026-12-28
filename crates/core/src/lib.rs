//! Shared values for the ResearchDesk domain. No database, window or network dependencies.
#![forbid(unsafe_code)]
mod evidence;
mod identity;
mod locale;
mod model;
mod proposal;

pub use evidence::*;
pub use identity::*;
pub use locale::Language;
pub use model::*;
pub use proposal::*;

pub type Result<T, E = DeskError> = std::result::Result<T, E>;

/// Errors are suitable for the desktop status strip. Do not include request bodies or keys.
#[derive(Debug, thiserror::Error)]
pub enum DeskError {
    #[error("{prefix}{0}", prefix = crate::tr!("Invalid input: ", "格式错误："))]
    Invalid(String),
    #[error("{prefix}{0}", prefix = crate::tr!("Conflict: ", "发生冲突："))]
    Conflict(String),
    #[error("{prefix}{0}", prefix = crate::tr!("Access denied: ", "未获授权："))]
    Denied(String),
    #[error("{prefix}{0}", prefix = crate::tr!("Not found: ", "未找到："))]
    Missing(String),
    #[error("{prefix}{0}", prefix = crate::tr!("Unavailable: ", "暂不可用："))]
    Unavailable(String),
    #[error("{prefix}{0}", prefix = crate::tr!("Invalid response: ", "响应不符合协议："))]
    Protocol(String),
    #[error("{}", crate::tr!("Task cancelled", "任务已取消"))]
    Cancelled,
    #[error("{prefix}{0}", prefix = crate::tr!("I/O error: ", "读写失败："))]
    Io(#[from] std::io::Error),
}
impl From<serde_json::Error> for DeskError {
    fn from(error: serde_json::Error) -> Self {
        Self::Invalid(crate::trf!(
            "Invalid JSON at line {}, column {}",
            "JSON 第 {} 行、第 {} 列内容无效",
            error.line(),
            error.column()
        ))
    }
}
