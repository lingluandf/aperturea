//! Supported camera RAW and standard/modern image format registry.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FormatKind {
    CameraRaw,
    StandardRaster,
    ModernVector,
    ModernHeif,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CameraBrandHint {
    Generic,
    Nikon,
    Sony,
    Canon,
    Fujifilm,
    Leica,
    Olympus,
    Panasonic,
    Pentax,
    Hasselblad,
    PhaseOne,
    Samsung,
    Kodak,
    Epson,
    Minolta,
    Sigma,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatInfo {
    pub ext: &'static str,
    pub label: &'static str,
    pub kind: FormatKind,
    pub brand: CameraBrandHint,
}

pub const RAW_FORMATS: &[FormatInfo] = &[
    FormatInfo { ext: "nef", label: "NEF", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Nikon },
    FormatInfo { ext: "nrw", label: "NRW", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Nikon },
    FormatInfo { ext: "arw", label: "ARW", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Sony },
    FormatInfo { ext: "sr2", label: "SR2", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Sony },
    FormatInfo { ext: "srf", label: "SRF", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Sony },
    FormatInfo { ext: "cr3", label: "CR3", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Canon },
    FormatInfo { ext: "cr2", label: "CR2", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Canon },
    FormatInfo { ext: "crw", label: "CRW", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Canon },
    FormatInfo { ext: "raf", label: "RAF", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Fujifilm },
    FormatInfo { ext: "dng", label: "DNG", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "raw", label: "RAW", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "rwl", label: "RWL", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Leica },
    FormatInfo { ext: "orf", label: "ORF", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Olympus },
    FormatInfo { ext: "ori", label: "ORI", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Olympus },
    FormatInfo { ext: "rw2", label: "RW2", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Panasonic },
    FormatInfo { ext: "pef", label: "PEF", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Pentax },
    FormatInfo { ext: "3fr", label: "3FR", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Hasselblad },
    FormatInfo { ext: "fff", label: "FFF", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Hasselblad },
    FormatInfo { ext: "iiq", label: "IIQ", kind: FormatKind::CameraRaw, brand: CameraBrandHint::PhaseOne },
    FormatInfo { ext: "srw", label: "SRW", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Samsung },
    FormatInfo { ext: "kdc", label: "KDC", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Kodak },
    FormatInfo { ext: "erf", label: "ERF", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Epson },
    FormatInfo { ext: "mrw", label: "MRW", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Minolta },
    FormatInfo { ext: "x3f", label: "X3F", kind: FormatKind::CameraRaw, brand: CameraBrandHint::Sigma },
];

pub const STANDARD_FORMATS: &[FormatInfo] = &[
    FormatInfo { ext: "jpg", label: "JPG", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "jpeg", label: "JPG", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "png", label: "PNG", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "webp", label: "WEBP", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "gif", label: "GIF", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "bmp", label: "BMP", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "tif", label: "TIFF", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "tiff", label: "TIFF", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "ico", label: "ICO", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "qoi", label: "QOI", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "tga", label: "TGA", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "jxl", label: "JXL", kind: FormatKind::StandardRaster, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "svg", label: "SVG", kind: FormatKind::ModernVector, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "heic", label: "HEIC", kind: FormatKind::ModernHeif, brand: CameraBrandHint::Generic },
    FormatInfo { ext: "hif", label: "HIF", kind: FormatKind::ModernHeif, brand: CameraBrandHint::Sony },
];

const RAW_EXT_LIST: &[&str] = &[
    "nef", "nrw", "arw", "sr2", "srf", "cr3", "cr2", "crw", "raf", "dng", "raw", "rwl",
    "orf", "ori", "rw2", "pef", "3fr", "fff", "iiq", "srw", "kdc", "erf", "mrw", "x3f",
];

const COMMON_EXT_LIST: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff", "jxl", "svg", "heic", "hif",
];

const ALL_EXT_LIST: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff", "ico", "qoi", "tga", "jxl", "svg",
    "heic", "hif", "nef", "nrw", "arw", "sr2", "srf", "cr3", "cr2", "crw", "raf", "dng", "raw",
    "rwl", "orf", "ori", "rw2", "pef", "3fr", "fff", "iiq", "srw", "kdc", "erf", "mrw", "x3f",
];

pub fn classify_extension(ext: &str) -> Option<FormatInfo> {
    let lower = ext.trim_start_matches('.').to_ascii_lowercase();
    RAW_FORMATS
        .iter()
        .chain(STANDARD_FORMATS.iter())
        .find(|f| f.ext == lower)
        .copied()
}

pub fn classify_path(path: &std::path::Path) -> Option<FormatInfo> {
    let ext = path.extension()?.to_str()?;
    classify_extension(ext)
}

pub fn is_jpeg_extension(ext: &str) -> bool {
    matches!(ext.trim_start_matches('.').to_ascii_lowercase().as_str(), "jpg" | "jpeg")
}

pub fn raw_extensions() -> &'static [&'static str] {
    RAW_EXT_LIST
}

pub fn common_image_extensions() -> &'static [&'static str] {
    COMMON_EXT_LIST
}

pub fn all_supported_extensions() -> &'static [&'static str] {
    ALL_EXT_LIST
}

pub fn brand_from_make(make: &str) -> CameraBrandHint {
    let u = make.to_ascii_uppercase();
    if u.contains("NIKON") {
        CameraBrandHint::Nikon
    } else if u.contains("SONY") {
        CameraBrandHint::Sony
    } else if u.contains("CANON") {
        CameraBrandHint::Canon
    } else if u.contains("FUJI") {
        CameraBrandHint::Fujifilm
    } else if u.contains("LEICA") {
        CameraBrandHint::Leica
    } else if u.contains("OLYMPUS") || u.contains("OM DIGITAL") {
        CameraBrandHint::Olympus
    } else if u.contains("PANASONIC") || u.contains("LUMIX") {
        CameraBrandHint::Panasonic
    } else if u.contains("PENTAX") || u.contains("RICOH") {
        CameraBrandHint::Pentax
    } else if u.contains("HASSELBLAD") {
        CameraBrandHint::Hasselblad
    } else if u.contains("PHASE ONE") {
        CameraBrandHint::PhaseOne
    } else {
        CameraBrandHint::Generic
    }
}
