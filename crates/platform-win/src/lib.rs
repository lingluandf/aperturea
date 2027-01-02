//! LumaView Windows native platform integration:
//! - OLE COM outbound file drag-out copy (`DoDragDrop` + `CF_HDROP`, strictly `DROPEFFECT_COPY`)
//! - Compliant `HKCU`/`HKLM` Open With & RegisteredApplications + `ms-settings:defaultapps`
//! - External photo editor discovery & safe launching
//! - Primary monitor ICC profile, Recycle Bin, Reveal in Explorer, and atomic batch rename
//! - Single-instance Win32 Named Pipe forwarding

pub mod associations;
pub mod cursor;
pub mod display;
pub mod drag;
pub mod editors;
pub mod http;
pub mod update;
pub mod npu_ort;
pub mod single_instance;
pub mod window_icon;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("Windows API 调用失败: {0}")]
    Win32(String),
    #[error("文件重命名冲突: 目标已存在 ({0})")]
    RenameConflict(String),
    #[error("无可操作文件")]
    EmptyTargets,
}
