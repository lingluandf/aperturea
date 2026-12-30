//! EXIF & pure-Rust best-effort camera MakerNotes metadata extraction.

use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::Path;

use exif::{In, Tag, Value};
use lumaview_core::formats::{CameraBrandHint, brand_from_make, classify_path};
use serde::{Deserialize, Serialize};

use crate::raw_preview::{extract_cr3_cmt_blocks, extract_embedded_preview};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorRecipe {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PhotoMetadata {
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub lens_model: Option<String>,
    pub focal_length_mm: Option<String>,
    pub focal_length_35mm: Option<u32>,
    pub aperture: Option<String>,
    pub shutter_speed: Option<String>,
    pub iso: Option<u32>,
    pub exposure_bias: Option<String>,
    pub metering_mode: Option<String>,
    pub date_taken: Option<String>,
    pub color_space: Option<String>,
    pub color_recipe: Option<ColorRecipe>,
    pub brand: String,
    pub file_size_bytes: u64,
}

impl PhotoMetadata {
    pub fn compact_telemetry(&self) -> String {
        let mut parts = Vec::new();
        if let Some(make) = &self.camera_make {
            parts.push(make.clone());
        } else if !self.brand.is_empty() && self.brand != "Generic" {
            parts.push(self.brand.clone());
        }
        if let Some(f) = &self.focal_length_mm {
            parts.push(f.clone());
        }
        if let Some(ap) = &self.aperture {
            parts.push(ap.clone());
        }
        if let Some(sh) = &self.shutter_speed {
            parts.push(sh.clone());
        }
        if let Some(iso) = self.iso {
            parts.push(format!("ISO {iso}"));
        }
        parts.join(" · ")
    }
}

pub fn extract_metadata(path: &Path) -> PhotoMetadata {
    let mut meta = PhotoMetadata::default();
    if let Ok(m) = std::fs::metadata(path) {
        meta.file_size_bytes = m.len();
    }
    let hint_brand = classify_path(path)
        .map(|i| i.brand)
        .unwrap_or(CameraBrandHint::Generic);

    // Try reading container EXIF directly first (covers JPG, TIFF, NEF, ARW, CR2, DNG, ORF, RW2, PEF)
    // Tuple is (Exif, allow_tiff_ctx_fallback_for_cr3_cmt2)
    let mut exif_blocks: Vec<(exif::Exif, bool)> = Vec::new();
    if let Some(e) = File::open(path).ok().and_then(|f| {
        let mut reader = BufReader::new(f);
        exif::Reader::new().read_from_container(&mut reader).ok()
    }) {
        exif_blocks.push((e, false));
    }

    // For Canon CR3, EXIF metadata lives in CMT1 (IFD0) and CMT2 (standalone ExifIFD TIFF)
    if exif_blocks.is_empty() {
        for raw_tiff in extract_cr3_cmt_blocks(path) {
            if let Ok(e) = exif::Reader::new().read_raw(raw_tiff) {
                exif_blocks.push((e, true));
            }
        }
    }

    // For Fujifilm RAF (or fallback), EXIF sits inside the embedded preview JPEG
    if exif_blocks.is_empty()
        && let Ok(extracted) = extract_embedded_preview(path)
    {
        let mut cursor = Cursor::new(extracted.jpeg_bytes);
        if let Ok(e) = exif::Reader::new().read_from_container(&mut cursor) {
            exif_blocks.push((e, false));
        }
    }

    let mut brand = hint_brand;

    for (e, allow_tag_num_fallback) in exif_blocks {
        let get_field = |tag: Tag| -> Option<&exif::Field> {
            e.get_field(tag, In::PRIMARY).or_else(|| {
                if allow_tag_num_fallback {
                    e.fields()
                        .find(|f| f.ifd_num == In::PRIMARY && f.tag.number() == tag.number())
                } else {
                    None
                }
            })
        };
        let get_str = |tag: Tag| -> Option<String> {
            let f = get_field(tag)?;
            let s = f.display_value().to_string();
            let trimmed = s.trim().trim_matches('"').trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };

        if meta.camera_make.is_none() {
            meta.camera_make = get_str(Tag::Make);
        }
        if meta.camera_model.is_none() {
            meta.camera_model = get_str(Tag::Model);
        }
        if meta.lens_model.is_none() {
            meta.lens_model = get_str(Tag::LensModel);
        }
        if meta.date_taken.is_none() {
            meta.date_taken = get_str(Tag::DateTimeOriginal).or_else(|| get_str(Tag::DateTime));
        }

        if let Some(make) = &meta.camera_make {
            let detected = brand_from_make(make);
            if detected != CameraBrandHint::Generic {
                brand = detected;
            }
        }

        if meta.focal_length_mm.is_none()
            && let Some(f) = get_field(Tag::FocalLength)
            && let Value::Rational(v) = &f.value && let Some(r) = v.first() && r.denom > 0 {
                let mm = r.num as f64 / r.denom as f64;
                meta.focal_length_mm = Some(if (mm - mm.round()).abs() < 0.05 {
                    format!("{}mm", mm.round() as i64)
                } else {
                    format!("{mm:.1}mm")
                });
            }

        if meta.focal_length_35mm.is_none() {
            meta.focal_length_35mm = get_field(Tag::FocalLengthIn35mmFilm)
                .and_then(|f| f.value.get_uint(0));
        }

        if meta.aperture.is_none()
            && let Some(f) = get_field(Tag::FNumber)
            && let Value::Rational(v) = &f.value && let Some(r) = v.first() && r.denom > 0 {
                let fn_val = r.num as f64 / r.denom as f64;
                meta.aperture = Some(format!("f/{fn_val:.1}").replace(".0", ""));
            }

        if meta.shutter_speed.is_none()
            && let Some(f) = get_field(Tag::ExposureTime)
            && let Value::Rational(v) = &f.value && let Some(r) = v.first() && r.denom > 0 && r.num > 0 {
                let secs = r.num as f64 / r.denom as f64;
                meta.shutter_speed = Some(if secs >= 0.5 {
                    format!("{secs:.1}s").replace(".0s", "s")
                } else {
                    format!("1/{}s", (1.0 / secs).round() as u32)
                });
            }

        if meta.iso.is_none() {
            meta.iso = get_field(Tag::PhotographicSensitivity)
                .and_then(|f| f.value.get_uint(0));
        }

        if meta.exposure_bias.is_none()
            && let Some(f) = get_field(Tag::ExposureBiasValue)
            && let Value::SRational(v) = &f.value && let Some(r) = v.first() && r.denom != 0 {
                let ev = r.num as f64 / r.denom as f64;
                meta.exposure_bias = Some(if ev.abs() < 0.01 {
                    "0 EV".into()
                } else {
                    format!("{ev:+.1} EV")
                });
            }

        if meta.metering_mode.is_none() {
            meta.metering_mode = get_str(Tag::MeteringMode);
        }
        if meta.color_space.is_none() {
            meta.color_space = get_str(Tag::ColorSpace);
        }

        // Best-effort pure-Rust MakerNote parsing for vendor color recipes
        if meta.color_recipe.is_none()
            && let Some(mn_field) = get_field(Tag::MakerNote)
            && let Value::Undefined(bytes, _) = &mn_field.value
        {
            meta.color_recipe = parse_maker_note_recipe(brand, bytes);
        }
    }

    meta.brand = format!("{brand:?}");
    meta
}

fn parse_maker_note_recipe(brand: CameraBrandHint, bytes: &[u8]) -> Option<ColorRecipe> {
    match brand {
        CameraBrandHint::Fujifilm => parse_fujifilm_recipe(bytes),
        CameraBrandHint::Nikon => parse_nikon_picture_control(bytes),
        CameraBrandHint::Sony => parse_sony_creative_look(bytes),
        CameraBrandHint::Canon => parse_canon_picture_style(bytes),
        _ => None,
    }
}

fn parse_fujifilm_recipe(bytes: &[u8]) -> Option<ColorRecipe> {
    if bytes.len() < 16 || !bytes.starts_with(b"FUJIFILM") {
        return None;
    }
    let ifd_off = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
    if ifd_off + 2 > bytes.len() {
        return None;
    }
    let count = (u16::from_le_bytes(bytes[ifd_off..ifd_off + 2].try_into().ok()?) as usize).min(256);
    let mut film_mode: Option<u16> = None;
    let mut mono_mode: Option<u16> = None;

    for i in 0..count {
        let e = ifd_off + 2 + i * 12;
        if e + 12 > bytes.len() {
            break;
        }
        let tag = u16::from_le_bytes([bytes[e], bytes[e + 1]]);
        let val = u16::from_le_bytes([bytes[e + 8], bytes[e + 9]]);
        match tag {
            0x1401 => film_mode = Some(val),
            0x1003 => mono_mode = Some(val),
            _ => {}
        }
    }

    let name = match film_mode {
        Some(0x0000) => "Provia / Standard",
        Some(0x0100) => "Studio Portrait",
        Some(0x0200) => "Velvia / Vivid",
        Some(0x0300) => "Astia / Soft",
        Some(0x0500) => "Pro Neg. Std",
        Some(0x0501) => "Pro Neg. Hi",
        Some(0x0600) => "Classic Chrome",
        Some(0x0700) => "Eterna / Cinema",
        Some(0x0800) => "Classic Negative",
        Some(0x0900) => "Eterna Bleach Bypass",
        Some(0x0A00) => "Nostalgic Neg.",
        Some(0x0B00) => "Reala Ace",
        _ => match mono_mode {
            Some(0x0300) => "Monochrome",
            Some(0x0301) => "Monochrome + Ye",
            Some(0x0302) => "Monochrome + R",
            Some(0x0303) => "Monochrome + G",
            Some(0x0500) => "Acros",
            Some(0x0501) => "Acros + Ye",
            Some(0x0502) => "Acros + R",
            Some(0x0503) => "Acros + G",
            _ => return None,
        },
    };
    Some(ColorRecipe {
        label: "胶片模拟".into(),
        value: name.into(),
    })
}

fn parse_nikon_picture_control(bytes: &[u8]) -> Option<ColorRecipe> {
    // Look for known unencrypted PictureControl ASCII strings inside Nikon MakerNote
    let known = [
        "RICH TONE PORTRAIT",
        "DEEP TONE MONOCHROME",
        "FLAT MONOCHROME",
        "STANDARD",
        "NEUTRAL",
        "VIVID",
        "MONOCHROME",
        "PORTRAIT",
        "LANDSCAPE",
        "FLAT",
    ];
    let text = String::from_utf8_lossy(bytes);
    for k in known {
        if text.contains(k) {
            return Some(ColorRecipe {
                label: "优化校准".into(),
                value: k.to_owned(),
            });
        }
    }
    None
}

fn parse_sony_creative_look(bytes: &[u8]) -> Option<ColorRecipe> {
    let known = [
        "Standard", "Vivid", "Neutral", "Clear", "Deep", "Light", "Portrait", "Landscape",
        "Sunset", "Night", "Autumn", "B&W", "Sepia", "ST", "PT", "NT", "VV", "VV2", "FL", "IN",
        "SH", "BW",
    ];
    // Scan ASCII tags in Sony MakerNote if unencrypted
    if bytes.len() < 16 {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    for k in known.iter().take(14) {
        if text.contains(k) {
            return Some(ColorRecipe {
                label: "创意外观".into(),
                value: (*k).to_owned(),
            });
        }
    }
    None
}

fn parse_canon_picture_style(bytes: &[u8]) -> Option<ColorRecipe> {
    let known = [
        "Standard",
        "Portrait",
        "Landscape",
        "Fine Detail",
        "Neutral",
        "Faithful",
        "Monochrome",
    ];
    let text = String::from_utf8_lossy(bytes);
    for k in known {
        if text.contains(k) {
            return Some(ColorRecipe {
                label: "照片风格".into(),
                value: k.to_owned(),
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::PhotoMetadata;

    #[test]
    fn compact_telemetry_prefers_exif_make_and_falls_back_to_brand() {
        let mut metadata = PhotoMetadata {
            camera_make: Some("NIKON CORPORATION".into()),
            aperture: Some("f/2.8".into()),
            iso: Some(400),
            ..Default::default()
        };
        assert_eq!(metadata.compact_telemetry(), "NIKON CORPORATION · f/2.8 · ISO 400");

        metadata.camera_make = None;
        metadata.brand = "Sony".into();
        assert_eq!(metadata.compact_telemetry(), "Sony · f/2.8 · ISO 400");
    }
}
