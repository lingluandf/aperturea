//! True RAW sensor decoding trait & pure-Rust `rawler` implementation.

use std::path::Path;
use std::sync::Arc;

use rawler::imgop::develop::{Intermediate, RawDevelop};
use rawler::rawsource::RawSource;

use crate::raster::{apply_orientation_to_frame, resize_bgra_frame};
use crate::raw_preview::sensor_orientation;
use crate::{CodecError, ColorSpaceInfo, DecodeSource, DecodedFrame};

pub trait RawFullDecoder: Send + Sync {
    fn decode_sensor(&self, path: &Path, max_edge: Option<u32>)
    -> Result<DecodedFrame, CodecError>;
}

pub struct RawlerDecoder;

impl RawFullDecoder for RawlerDecoder {
    fn decode_sensor(
        &self,
        path: &Path,
        max_edge: Option<u32>,
    ) -> Result<DecodedFrame, CodecError> {
        let source = RawSource::new(path)?;
        let raw_image = rawler::decode(&source, &Default::default())
            .map_err(|e| CodecError::UnsupportedRawSensor(e.to_string()))?;
        // rawler 0.8 leaves most cameras at Normal even for a portrait IFD0.
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let orientation = sensor_orientation(source.buf(), ext, raw_image.orientation.to_u16());
        drop(source);

        let develop = RawDevelop::default();
        let intermediate = develop
            .develop_intermediate(&raw_image)
            .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
        drop(raw_image);
        let frame = developed_frame(intermediate)?;
        let frame = resize_bgra_frame(frame, max_edge.unwrap_or_default())?;
        Ok(apply_orientation_to_frame(frame, orientation))
    }
}

// Match rawler's f32 -> u16 truncation and image's u16 -> u8 rounding exactly.
// Converting directly avoids a flattened f32 copy and a full 16-bit image.
fn channel(value: f32) -> u8 {
    let sample = (value * f32::from(u16::MAX)) as u16;
    ((u32::from(sample) + 128) / 257) as u8
}

fn developed_frame(image: Intermediate) -> Result<DecodedFrame, CodecError> {
    let dim = image.dim();
    let invalid = || CodecError::DecodeFailed("rawler 输出图像尺寸无效".into());
    let w = u32::try_from(dim.w).map_err(|_| invalid())?;
    let h = u32::try_from(dim.h).map_err(|_| invalid())?;
    let count = dim.w.checked_mul(dim.h).filter(|&n| n > 0).ok_or_else(invalid)?;
    let bgra: Vec<[u8; 4]> = match image {
        Intermediate::Monochrome(pixels) if pixels.data.len() == count => pixels.data.iter()
            .map(|&l| { let v = channel(l); [v, v, v, 255] }).collect(),
        Intermediate::ThreeColor(pixels) if pixels.data.len() == count => pixels.data.iter()
            .map(|&[r, g, b]| [channel(b), channel(g), channel(r), 255]).collect(),
        Intermediate::FourColor(pixels) if pixels.data.len() == count => pixels.data.iter()
            .map(|&[r, g, b, a]| [channel(b), channel(g), channel(r), channel(a)]).collect(),
        _ => return Err(invalid()),
    };

        Ok(DecodedFrame {
            width: w,
            height: h,
            orig_width: w,
            orig_height: h,
            bgra_pixels: Arc::new(bgra.into_flattened()),
            source: DecodeSource::RawFullSensor,
            color_space: ColorSpaceInfo::Srgb,
        })
}

pub fn decode_true_raw(path: &Path, max_edge: Option<u32>) -> Result<DecodedFrame, CodecError> {
    RawlerDecoder.decode_sensor(path, max_edge)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rawler::pixarray::{Color2D, PixF32};

    #[test]
    fn direct_bgra_matches_rawler_and_image_at_every_16_bit_level() {
        let samples: Vec<_> = (0..=u16::MAX).map(|n| f32::from(n) / 65535.0).collect();
        let rgb = samples.iter().map(|&v| [v, 1.0 - v, v * 0.3]).collect();
        let rgba = vec![[1.25, -0.25, 0.5001, 0.75], [0.0, f32::NAN, 0.5, 0.0]];
        for image in [
            Intermediate::Monochrome(PixF32::new_with(samples, 256, 256)),
            Intermediate::ThreeColor(Color2D::new_with(rgb, 256, 256)),
            Intermediate::FourColor(Color2D::new_with(rgba, 2, 1)),
        ] {
            let reference = image.clone().to_dynamic_image().unwrap().into_rgba8();
            let frame = developed_frame(image).unwrap();
            assert_eq!((frame.width, frame.height), reference.dimensions());
            assert_eq!(frame.byte_len(), reference.len());
            for (actual, expected) in frame.bgra_pixels.as_chunks::<4>().0.iter().zip(reference.pixels()) {
                let [r, g, b, a] = expected.0;
                assert_eq!(*actual, [b, g, r, a]);
            }
        }
    }
}
