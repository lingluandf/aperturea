//! LumaView dual-path RAW & raster decoder, EXIF/MakerNotes metadata, analysis, and SIMD transforms.

pub mod analyze;
pub mod metadata;
pub mod raster;
pub mod raw_full;
pub mod raw_preview;
pub mod transform;
pub mod wic;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("文件读取失败: {0}")]
    Io(#[from] std::io::Error),
    #[error("容器格式损坏或超出安全边界: {0}")]
    MalformedContainer(String),
    #[error("该 RAW 文件不含有效内嵌高清预览")]
    NoEmbeddedPreview,
    #[error("图像解码失败: {0}")]
    DecodeFailed(String),
    #[error("当前纯 Rust 引擎暂不支持此机型的传感器解包: {0}")]
    UnsupportedRawSensor(String),
    #[error("系统未安装微软商店 HEIF/HEVC 视频扩展，无法硬件解码此 HEIC/HIF 文件")]
    MissingSystemHevcCodec,
    #[error("色彩管理转换失败: {0}")]
    ColorManagement(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DecodeMode {
    FastPreview,
    TrueRaw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DecodeSource {
    Raster,
    RawEmbeddedJpg,
    RawFullSensor,
    RawPreviewOnlyFallback,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorSpaceInfo {
    Srgb,
    DisplayP3,
    AdobeRgb,
    CustomIcc(String),
}

/// Decoded image buffer in native Windows/GPUI `BGRA8` pixel layout (zero channel swizzle on upload).
#[derive(Clone, Debug)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub orig_width: u32,
    pub orig_height: u32,
    pub bgra_pixels: Arc<Vec<u8>>,
    pub source: DecodeSource,
    pub color_space: ColorSpaceInfo,
}

impl DecodedFrame {
    pub fn byte_len(&self) -> usize {
        self.bgra_pixels.len()
    }
}
