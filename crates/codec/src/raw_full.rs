//! True RAW sensor decoding trait & pure-Rust `rawler` implementation.

use std::path::Path;
use std::sync::Arc;

use rawler::imgop::develop::RawDevelop;

use crate::raster::{apply_orientation_to_frame, resize_bgra_frame};
use crate::raw_preview::ContainerOrientation;
use crate::{CodecError, ColorSpaceInfo, DecodeSource, DecodedFrame};

pub trait RawFullDecoder: Send + Sync {
    fn decode_sensor(&self, path: &Path, max_edge: Option<u32>) -> Result<DecodedFrame, CodecError>;
}

pub struct RawlerDecoder;

impl RawFullDecoder for RawlerDecoder {
    fn decode_sensor(&self, path: &Path, max_edge: Option<u32>) -> Result<DecodedFrame, CodecError> {
        let raw_image = rawler::decode_file(path)
            .map_err(|e| CodecError::UnsupportedRawSensor(e.to_string()))?;
        let orientation = ContainerOrientation::from_exif(raw_image.orientation.to_u16());

        let develop = RawDevelop::default();
        let intermediate = develop
            .develop_intermediate(&raw_image)
            .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
        let dyn_img = intermediate
            .to_dynamic_image()
            .ok_or_else(|| CodecError::DecodeFailed("rawler 输出图像转换失败".into()))?;

        let rgba = dyn_img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let mut bgra = rgba.into_raw();
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }

        let mut frame = DecodedFrame {
            width: w,
            height: h,
            orig_width: w,
            orig_height: h,
            bgra_pixels: Arc::new(bgra),
            source: DecodeSource::RawFullSensor,
            color_space: ColorSpaceInfo::Srgb,
        };
        frame = apply_orientation_to_frame(frame, orientation);
        if let Some(limit) = max_edge {
            frame = resize_bgra_frame(frame, limit)?;
        }
        Ok(frame)
    }
}

pub fn decode_true_raw(path: &Path, max_edge: Option<u32>) -> Result<DecodedFrame, CodecError> {
    RawlerDecoder.decode_sensor(path, max_edge)
}
