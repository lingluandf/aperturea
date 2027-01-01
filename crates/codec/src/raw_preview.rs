//! Zero-copy embedded high-resolution JPEG preview extractors for camera RAW containers:
//! - TIFF / IFD family (NEF, NRW, ARW, SR2, SRF, CR2, DNG, ORF, ORI, RW2, PEF, RWL, 3FR, FFF, IIQ, SRW, KDC, ERF, MRW, RAW)
//! - Canon CR3 (ISOBMFF / MP4 Box container)
//! - Fujifilm RAF (proprietary header with full embedded camera JPEG)

use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use memmap2::Mmap;

use crate::CodecError;

const MAX_IFD_DEPTH: usize = 16;
const MAX_IFD_ENTRIES: usize = 512;
const MAX_IFD_CHAIN: usize = 64;
const MAX_TOTAL_IFDS: usize = 512;
const MAX_BOX_COUNT: usize = 512;
const MAX_JPEG_SEGMENTS: usize = 256;
const MIN_SHORT_SIDE: u32 = 1000;

static EXPORT_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ContainerOrientation {
    #[default]
    Normal,
    FlipH,
    Rotate180,
    FlipV,
    Transpose,
    Rotate90,
    Transverse,
    Rotate270,
}

impl ContainerOrientation {
    pub fn from_exif(val: u16) -> Self {
        match val {
            2 => Self::FlipH,
            3 => Self::Rotate180,
            4 => Self::FlipV,
            5 => Self::Transpose,
            6 => Self::Rotate90,
            7 => Self::Transverse,
            8 => Self::Rotate270,
            _ => Self::Normal,
        }
    }

    pub fn to_transform(self) -> lumaview_core::state::TransformState {
        use lumaview_core::state::TransformState;
        match self {
            Self::Normal => TransformState::default(),
            Self::FlipH => TransformState {
                quarter_turns: 0,
                flip_h: true,
                flip_v: false,
            },
            Self::Rotate180 => TransformState {
                quarter_turns: 2,
                flip_h: false,
                flip_v: false,
            },
            Self::FlipV => TransformState {
                quarter_turns: 0,
                flip_h: false,
                flip_v: true,
            },
            Self::Transpose => TransformState {
                quarter_turns: 1,
                flip_h: true,
                flip_v: false,
            },
            Self::Rotate90 => TransformState {
                quarter_turns: 1,
                flip_h: false,
                flip_v: false,
            },
            Self::Transverse => TransformState {
                quarter_turns: 3,
                flip_h: true,
                flip_v: false,
            },
            Self::Rotate270 => TransformState {
                quarter_turns: 3,
                flip_h: false,
                flip_v: false,
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct RawPreviewExtraction {
    pub jpeg_bytes: Vec<u8>,
    pub jpeg_dims: (u32, u32),
    pub orientation: ContainerOrientation,
    pub exif_in_jpeg: bool,
}

#[derive(Clone, Copy, Debug)]
struct JpegCandidate {
    offset: usize,
    len: usize,
    width: u32,
    height: u32,
}

/// A sensor frame can have a valid orientation even when there is no usable preview.
/// An explicit Orientation=1 takes precedence over a conflicting JPEG tag.
struct RawLayout {
    preview: Option<JpegCandidate>,
    orientation: Option<ContainerOrientation>,
}

impl JpegCandidate {
    fn bytes(self, data: &[u8]) -> &[u8] {
        &data[self.offset..self.offset + self.len]
    }
}

pub(crate) fn sensor_orientation(data: &[u8], ext: &str, fallback: u16) -> ContainerOrientation {
    // Reuse rawler's mapping. Do not copy or decode a multi-megabyte preview for its EXIF.
    let fallback = ContainerOrientation::from_exif(fallback);
    if let Some(orientation) = parse_tiff_orientation_only(data) {
        return orientation;
    }
    let Ok(layout) = inspect_raw(data, ext) else {
        return fallback;
    };
    layout
        .orientation
        .or_else(|| crate::raster::jpeg_orientation_tag(layout.preview?.bytes(data)))
        .unwrap_or(fallback)
}

pub fn extract_embedded_preview(path: &Path) -> Result<RawPreviewExtraction, CodecError> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if meta.len() < 16 {
        return Err(CodecError::MalformedContainer("文件过小".into()));
    }
    // SAFETY: read-only mapping of an immutable camera RAW file on local storage.
    let mmap = unsafe { Mmap::map(&file)? };
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    extract_embedded_preview_bytes(&mmap, &ext)
}

pub fn extract_embedded_preview_bytes(
    data: &[u8],
    ext: &str,
) -> Result<RawPreviewExtraction, CodecError> {
    let layout = inspect_raw(data, ext)?;
    let preview = layout.preview.ok_or(CodecError::NoEmbeddedPreview)?;
    Ok(RawPreviewExtraction {
        jpeg_bytes: preview.bytes(data).to_vec(),
        jpeg_dims: (preview.width, preview.height),
        orientation: layout.orientation.unwrap_or_default(),
        exif_in_jpeg: layout.orientation.is_none(),
    })
}

fn inspect_raw(data: &[u8], ext: &str) -> Result<RawLayout, CodecError> {
    if data.len() < 16 {
        return Err(CodecError::MalformedContainer("容器头部被截断".into()));
    }
    let ext_lower = ext.trim_start_matches('.').to_ascii_lowercase();

    // 1. Fujifilm RAF
    if ext_lower == "raf" || data.starts_with(b"FUJIFILMCCD-RAW ") {
        return parse_raf(data);
    }

    // 2. Canon CR3 (ISOBMFF)
    if ext_lower == "cr3" || (data.len() >= 12 && &data[4..8] == b"ftyp" && &data[8..11] == b"crx")
    {
        return parse_cr3(data);
    }

    // 3. TIFF/IFD family (NEF, ARW, CR2, DNG, ORF, RW2, PEF, RWL, 3FR, IIQ, etc.)
    parse_tiff_container(data)
}

fn parse_raf(data: &[u8]) -> Result<RawLayout, CodecError> {
    if data.len() < 0x60 || !data.starts_with(b"FUJIFILMCCD-RAW ") {
        return Err(CodecError::MalformedContainer(
            "无效的富士 RAF 文件头".into(),
        ));
    }
    let offset = u32::from_be_bytes(data[0x54..0x58].try_into().unwrap()) as usize;
    let len = u32::from_be_bytes(data[0x58..0x5C].try_into().unwrap()) as usize;
    let end = offset
        .checked_add(len)
        .ok_or_else(|| CodecError::MalformedContainer("RAF JPEG 偏移溢出".into()))?;
    if len < 32 || end > data.len() {
        return Err(CodecError::MalformedContainer("RAF JPEG 范围越界".into()));
    }
    let slice = &data[offset..end];
    let (width, height) = parse_jpeg_dimensions(slice)
        .ok_or_else(|| CodecError::MalformedContainer("RAF 内嵌数据不是有效 JPEG".into()))?;
    Ok(RawLayout {
        preview: Some(JpegCandidate {
            offset,
            len,
            width,
            height,
        }),
        orientation: None, // RAF carries orientation in the embedded JPEG.
    })
}

fn parse_cr3(data: &[u8]) -> Result<RawLayout, CodecError> {
    let mut candidates = Vec::new();
    let mut orientation = None;
    let mut box_count = 0usize;
    let mut cmt_blocks = Vec::new();

    walk_isobmff_boxes(
        data,
        0,
        data.len(),
        0,
        &mut box_count,
        &mut candidates,
        &mut orientation,
        &mut cmt_blocks,
    )?;

    Ok(RawLayout {
        preview: pick_best_candidate(&candidates),
        orientation,
    })
}

/// Extract Canon CR3 `CMT1` (IFD0) and `CMT2` (ExifIFD) raw TIFF blocks from a CR3 container.
pub fn extract_cr3_cmt_blocks(path: &Path) -> Vec<Vec<u8>> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    if meta.len() < 16 {
        return Vec::new();
    }
    let Ok(mmap) = (unsafe { Mmap::map(&file) }) else {
        return Vec::new();
    };
    let data: &[u8] = &mmap;
    if !(data.len() >= 12 && &data[4..8] == b"ftyp" && &data[8..11] == b"crx") {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    let mut orientation = None;
    let mut box_count = 0usize;
    let mut cmt_blocks = Vec::new();
    let _ = walk_isobmff_boxes(
        data,
        0,
        data.len(),
        0,
        &mut box_count,
        &mut candidates,
        &mut orientation,
        &mut cmt_blocks,
    );
    cmt_blocks
}

const CANON_PRVW_UUID: [u8; 16] = [
    0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16,
];
const CANON_META_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];

#[allow(clippy::too_many_arguments)]
fn walk_isobmff_boxes(
    data: &[u8],
    start: usize,
    end: usize,
    depth: usize,
    box_count: &mut usize,
    candidates: &mut Vec<JpegCandidate>,
    orientation: &mut Option<ContainerOrientation>,
    cmt_blocks: &mut Vec<Vec<u8>>,
) -> Result<(), CodecError> {
    if depth > MAX_IFD_DEPTH {
        return Ok(());
    }
    let mut pos = start;
    while pos + 8 <= end {
        *box_count += 1;
        if *box_count > MAX_BOX_COUNT {
            return Err(CodecError::MalformedContainer(
                "CR3 Box 数量超出安全限制".into(),
            ));
        }
        let size32 = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as u64;
        let box_type = &data[pos + 4..pos + 8];
        let (box_size, header_len) = if size32 == 1 {
            if pos + 16 > end {
                return Err(CodecError::MalformedContainer("CR3 64位 Box 截断".into()));
            }
            let size64 = u64::from_be_bytes(data[pos + 8..pos + 16].try_into().unwrap());
            (size64 as usize, 16usize)
        } else if size32 == 0 {
            if pos == start && box_type == b"ftyp" {
                return Err(CodecError::MalformedContainer(
                    "无效的 CR3 ftyp Box 长度 0".into(),
                ));
            }
            (end - pos, 8usize)
        } else {
            (size32 as usize, 8usize)
        };

        if box_size < header_len || pos.saturating_add(box_size) > end {
            return Err(CodecError::MalformedContainer("CR3 Box 边界越界".into()));
        }

        let payload_start = pos + header_len;
        let box_end = pos + box_size;

        match box_type {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
                walk_isobmff_boxes(
                    data,
                    payload_start,
                    box_end,
                    depth + 1,
                    box_count,
                    candidates,
                    orientation,
                    cmt_blocks,
                )?;
            }
            b"uuid" if payload_start + 16 <= box_end => {
                let uuid = &data[payload_start..payload_start + 16];
                if uuid == CANON_PRVW_UUID {
                    // Canon PRVW UUID contains an 8-byte padding header before child PRVW box
                    if payload_start + 24 <= box_end {
                        walk_isobmff_boxes(
                            data,
                            payload_start + 24,
                            box_end,
                            depth + 1,
                            box_count,
                            candidates,
                            orientation,
                            cmt_blocks,
                        )?;
                    }
                } else if uuid == CANON_META_UUID {
                    walk_isobmff_boxes(
                        data,
                        payload_start + 16,
                        box_end,
                        depth + 1,
                        box_count,
                        candidates,
                        orientation,
                        cmt_blocks,
                    )?;
                }
            }
            b"PRVW" | b"THMB" => {
                // Scan payload header for JPEG SOI (0xFF 0xD8)
                let slice = &data[payload_start..box_end];
                if let Some(rel_soi) = find_jpeg_soi(slice, 64) {
                    let jpg_slice = &slice[rel_soi..];
                    if let Some((w, h)) = parse_jpeg_dimensions(jpg_slice) {
                        candidates.push(JpegCandidate {
                            offset: payload_start + rel_soi,
                            len: jpg_slice.len(),
                            width: w,
                            height: h,
                        });
                    }
                }
            }
            b"CMT1" => {
                let slice = &data[payload_start..box_end];
                if let Some(ori) = parse_tiff_orientation_only(slice) {
                    *orientation = Some(ori);
                }
                if slice.len() <= 256 * 1024 {
                    cmt_blocks.push(slice.to_vec());
                }
            }
            b"CMT2" => {
                let slice = &data[payload_start..box_end];
                if slice.len() <= 256 * 1024 {
                    cmt_blocks.push(slice.to_vec());
                }
            }
            _ => {}
        }

        pos = box_end;
    }
    Ok(())
}

fn find_jpeg_soi(slice: &[u8], max_scan: usize) -> Option<usize> {
    let limit = slice.len().min(max_scan);
    (0..limit.saturating_sub(2))
        .find(|&i| slice[i] == 0xFF && slice[i + 1] == 0xD8 && slice[i + 2] == 0xFF)
}

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        match self {
            Endian::Little => u16::from_le_bytes([b[0], b[1]]),
            Endian::Big => u16::from_be_bytes([b[0], b[1]]),
        }
    }

    fn u32(self, b: &[u8]) -> u32 {
        match self {
            Endian::Little => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Endian::Big => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        }
    }
}

fn parse_tiff_header(data: &[u8]) -> Option<(Endian, usize)> {
    if data.len() < 8 {
        return None;
    }
    let endian = match &data[0..2] {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => return None,
    };
    let magic = endian.u16(&data[2..4]);
    // 42 = standard TIFF/NEF/ARW/CR2/DNG, 0x4F52 = Olympus ORF, 0x0055 = Panasonic RW2
    if !matches!(magic, 42 | 0x4F52 | 0x5352 | 0x0055) {
        return None;
    }
    let ifd0 = endian.u32(&data[4..8]) as usize;
    if ifd0 < 8 || ifd0 >= data.len() {
        return None;
    }
    Some((endian, ifd0))
}

fn orientation_entry(endian: Endian, entry: &[u8]) -> Option<ContainerOrientation> {
    if endian.u32(&entry[4..8]) != 1 {
        return None;
    }
    let value = match endian.u16(&entry[2..4]) {
        3 => endian.u16(&entry[8..10]),
        4 => u16::try_from(endian.u32(&entry[8..12])).ok()?,
        _ => return None,
    };
    (1..=8)
        .contains(&value)
        .then(|| ContainerOrientation::from_exif(value))
}

fn parse_tiff_orientation_only(data: &[u8]) -> Option<ContainerOrientation> {
    let (endian, ifd0) = parse_tiff_header(data)?;
    if ifd0 + 2 > data.len() {
        return None;
    }
    let count = (endian.u16(&data[ifd0..ifd0 + 2]) as usize).min(MAX_IFD_ENTRIES);
    for i in 0..count {
        let off = ifd0 + 2 + i * 12;
        if off + 12 > data.len() {
            break;
        }
        let tag = endian.u16(&data[off..off + 2]);
        if tag == 0x0112
            && let Some(ori) = orientation_entry(endian, &data[off..off + 12])
        {
            return Some(ori);
        }
    }
    None
}

fn parse_tiff_container(data: &[u8]) -> Result<RawLayout, CodecError> {
    let (endian, first_ifd) = parse_tiff_header(data)
        .ok_or_else(|| CodecError::MalformedContainer("无法识别 TIFF/RAW 文件头".into()))?;

    let mut visited = HashSet::new();
    let mut total_visits = 0usize;
    let mut candidates = Vec::new();
    let mut orientation = None;

    walk_ifd_chain(
        data,
        0,
        endian,
        first_ifd,
        0,
        &mut visited,
        &mut total_visits,
        &mut candidates,
        &mut orientation,
    )?;

    Ok(RawLayout {
        preview: pick_best_candidate(&candidates),
        orientation,
    })
}

#[allow(clippy::too_many_arguments)]
fn walk_ifd_chain(
    data: &[u8],
    base_offset: usize,
    endian: Endian,
    start_offset: usize,
    depth: usize,
    visited: &mut HashSet<usize>,
    total_visits: &mut usize,
    candidates: &mut Vec<JpegCandidate>,
    orientation: &mut Option<ContainerOrientation>,
) -> Result<(), CodecError> {
    if depth > MAX_IFD_DEPTH {
        return Ok(());
    }
    let mut current = start_offset;
    let mut chain_steps = 0usize;

    while current >= 8 && current + 2 <= data.len() {
        *total_visits += 1;
        if *total_visits > MAX_TOTAL_IFDS {
            return Err(CodecError::MalformedContainer(
                "TIFF IFD 访问总数超出安全限制".into(),
            ));
        }
        chain_steps += 1;
        if chain_steps > MAX_IFD_CHAIN {
            return Err(CodecError::MalformedContainer("TIFF IFD 链过长".into()));
        }
        let global_off = base_offset.saturating_add(current);
        if !visited.insert(global_off) {
            return Err(CodecError::MalformedContainer(
                "检测到循环 TIFF IFD 偏移".into(),
            ));
        }

        let entry_count = endian.u16(&data[current..current + 2]) as usize;
        if entry_count > MAX_IFD_ENTRIES {
            return Err(CodecError::MalformedContainer("TIFF IFD 条目数超限".into()));
        }
        let entries_end = current + 2 + entry_count * 12;
        if entries_end + 4 > data.len() {
            return Err(CodecError::MalformedContainer("TIFF IFD 截断".into()));
        }

        let mut jpg_offset: Option<usize> = None;
        let mut jpg_len: Option<usize> = None;
        let mut strip_offset: Option<usize> = None;
        let mut strip_len: Option<usize> = None;
        let mut sub_ifds: Vec<usize> = Vec::new();

        for i in 0..entry_count {
            let e = current + 2 + i * 12;
            let tag = endian.u16(&data[e..e + 2]);
            let count = endian.u32(&data[e + 4..e + 8]) as usize;
            let val_off = endian.u32(&data[e + 8..e + 12]) as usize;

            match tag {
                0x0112 if orientation.is_none() => {
                    *orientation = orientation_entry(endian, &data[e..e + 12]);
                }
                0x0201 => jpg_offset = Some(val_off),
                0x0202 => jpg_len = Some(val_off),
                0x0111 if count == 1 => strip_offset = Some(val_off),
                0x0117 if count == 1 => strip_len = Some(val_off),
                // Panasonic RW2 JpgFromRaw (0x002E) inline/offset byte array
                0x002E if count > 1024 && val_off.saturating_add(count) <= data.len() => {
                    maybe_push_jpeg(data, val_off, count, candidates);
                }
                // SubIFDs (0x014A)
                0x014A => {
                    if count == 1 {
                        sub_ifds.push(val_off);
                    } else if count <= 16 && val_off.saturating_add(count * 4) <= data.len() {
                        for k in 0..count {
                            let s =
                                endian.u32(&data[val_off + k * 4..val_off + k * 4 + 4]) as usize;
                            sub_ifds.push(s);
                        }
                    }
                }
                // ExifIFD (0x8769) - may contain Nikon/Olympus preview pointers or MakerNote
                0x8769 => {
                    sub_ifds.push(val_off);
                }
                // MakerNote (0x927C): check Nikon Type-3 MakerNote embedded TIFF for PreviewIFD (0x0011)
                0x927C if count > 18 && val_off.saturating_add(count) <= data.len() => {
                    let mn = &data[val_off..val_off + count];
                    if mn.starts_with(b"Nikon\0") && mn.len() > 18 {
                        let inner = &mn[10..];
                        let inner_base = base_offset.saturating_add(val_off).saturating_add(10);
                        if let Some((n_endian, n_ifd)) = parse_tiff_header(inner) {
                            let mut n_candidates = Vec::new();
                            let mut dummy_ori = Some(ContainerOrientation::Normal);
                            walk_ifd_chain(
                                inner,
                                inner_base,
                                n_endian,
                                n_ifd,
                                depth + 1,
                                visited,
                                total_visits,
                                &mut n_candidates,
                                &mut dummy_ori,
                            )?;
                            for c in n_candidates {
                                candidates.push(JpegCandidate {
                                    offset: val_off + 10 + c.offset,
                                    len: c.len,
                                    width: c.width,
                                    height: c.height,
                                });
                            }
                        }
                    }
                }
                // Nikon PreviewIFD tag (0x0011) inside MakerNote TIFF
                0x0011 if depth > 0 && count == 1 => {
                    sub_ifds.push(val_off);
                }
                _ => {}
            }
        }

        if let (Some(off), Some(len)) = (jpg_offset, jpg_len) {
            maybe_push_jpeg(data, off, len, candidates);
        }
        if let (Some(off), Some(len)) = (strip_offset, strip_len) {
            maybe_push_jpeg(data, off, len, candidates);
        }

        for sub in sub_ifds {
            let global_sub = base_offset.saturating_add(sub);
            if sub >= 8 && sub < data.len() && !visited.contains(&global_sub) {
                match walk_ifd_chain(
                    data,
                    base_offset,
                    endian,
                    sub,
                    depth + 1,
                    visited,
                    total_visits,
                    candidates,
                    orientation,
                ) {
                    Ok(()) => {}
                    Err(e) if *total_visits > MAX_TOTAL_IFDS => return Err(e),
                    Err(_) => {}
                }
            }
        }

        let next_ifd = endian.u32(&data[entries_end..entries_end + 4]) as usize;
        if next_ifd == 0 {
            break;
        }
        current = next_ifd;
    }

    Ok(())
}

fn maybe_push_jpeg(data: &[u8], offset: usize, len: usize, candidates: &mut Vec<JpegCandidate>) {
    let Some(end) = offset.checked_add(len) else {
        return;
    };
    if len < 32 || end > data.len() {
        return;
    }
    let slice = &data[offset..end];
    if let Some((w, h)) = parse_jpeg_dimensions(slice) {
        candidates.push(JpegCandidate {
            offset,
            len,
            width: w,
            height: h,
        });
    }
}

/// Fast bounded scan of JPEG SOF markers to read (width, height) without decoding entropy data.
pub fn parse_jpeg_dimensions(jpeg: &[u8]) -> Option<(u32, u32)> {
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return None;
    }
    let mut pos = 2usize;
    let mut segments = 0usize;
    while pos + 4 <= jpeg.len() && segments < MAX_JPEG_SEGMENTS {
        segments += 1;
        while pos < jpeg.len() && jpeg[pos] != 0xFF {
            pos += 1;
        }
        while pos < jpeg.len() && jpeg[pos] == 0xFF {
            pos += 1;
        }
        if pos >= jpeg.len() {
            break;
        }
        let marker = jpeg[pos];
        pos += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            continue;
        }
        if pos + 2 > jpeg.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([jpeg[pos], jpeg[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > jpeg.len() {
            break;
        }
        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15
        if matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        ) && seg_len >= 7
        {
            let h = u16::from_be_bytes([jpeg[pos + 3], jpeg[pos + 4]]) as u32;
            let w = u16::from_be_bytes([jpeg[pos + 5], jpeg[pos + 6]]) as u32;
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
        pos += seg_len;
    }
    None
}

/// Prefer the largest embedded JPEG preview with short_side >= 1000px (avoiding 160x120 thumbnails),
/// falling back to the largest available candidate when none exceeds 1000px.
fn pick_best_candidate(candidates: &[JpegCandidate]) -> Option<JpegCandidate> {
    if candidates.is_empty() {
        return None;
    }
    let qualifying = candidates
        .iter()
        .filter(|c| c.width.min(c.height) >= MIN_SHORT_SIDE)
        .max_by_key(|c| (c.width as u64) * (c.height as u64));
    if let Some(best) = qualifying {
        return Some(*best);
    }
    candidates
        .iter()
        .max_by_key(|c| (c.width as u64) * (c.height as u64))
        .copied()
}

/// Extract embedded high-res JPEG from a standalone RAW file into a unique per-export
/// subdirectory `<temp_dir>/exp_<pid>_<nanos>_<seq>/<stem>.jpg` using atomic write+rename,
/// preventing same-stem collisions while Explorer performs asynchronous `CF_HDROP` copies.
pub fn export_embedded_jpg_to_temp(
    raw_path: &Path,
    temp_dir: &Path,
) -> Result<PathBuf, CodecError> {
    let seq = EXPORT_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let unique_dir = temp_dir.join(format!("exp_{}_{}_{}", std::process::id(), nanos, seq));
    fs::create_dir_all(&unique_dir)?;

    let extracted = extract_embedded_preview(raw_path)?;
    let stem = raw_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("preview");
    let dest = unique_dir.join(format!("{stem}.jpg"));
    let part = unique_dir.join(format!("{stem}.jpg.part"));

    if extracted.exif_in_jpeg
        || (extracted.orientation == ContainerOrientation::Normal
            && crate::raster::read_jpeg_exif_orientation(&extracted.jpeg_bytes)
                == ContainerOrientation::Normal)
    {
        fs::write(&part, &extracted.jpeg_bytes)?;
        fs::rename(&part, &dest)?;
        return Ok(dest);
    }

    // Apply outer RAW container orientation and re-encode high-quality JPEG (q=95) atomically
    let dyn_img =
        image::load_from_memory_with_format(&extracted.jpeg_bytes, image::ImageFormat::Jpeg)
            .map_err(|e| CodecError::DecodeFailed(e.to_string()))?;
    let oriented = match extracted.orientation {
        ContainerOrientation::Normal => dyn_img,
        ContainerOrientation::FlipH => dyn_img.fliph(),
        ContainerOrientation::Rotate180 => dyn_img.rotate180(),
        ContainerOrientation::FlipV => dyn_img.flipv(),
        ContainerOrientation::Transpose => dyn_img.rotate90().fliph(),
        ContainerOrientation::Rotate90 => dyn_img.rotate90(),
        ContainerOrientation::Transverse => dyn_img.rotate270().fliph(),
        ContainerOrientation::Rotate270 => dyn_img.rotate270(),
    };
    let rgb = oriented.into_rgb8();
    {
        use std::io::{BufWriter, Write};
        let out = File::create(&part)?;
        let mut writer = BufWriter::with_capacity(256 * 1024, out);
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, 95);
        encoder
            .encode(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|e| {
                let _ = fs::remove_file(&part);
                CodecError::DecodeFailed(e.to_string())
            })?;
        writer.flush().map_err(|e| {
            let _ = fs::remove_file(&part);
            CodecError::Io(e)
        })?;
    }
    fs::rename(&part, &dest)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensor_reads_ifd0_even_without_preview_and_keeps_decoder_fallback() {
        // Orientation=8 in a big-endian TIFF with no JPEG.
        let mut tiff = *b"MM\x00\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x08\0\0\0\0\0\0";
        assert_eq!(
            sensor_orientation(&tiff, "nef", 1),
            ContainerOrientation::Rotate270
        );
        let mut cr3 = (8 + tiff.len() as u32).to_be_bytes().to_vec();
        cr3.extend_from_slice(b"CMT1");
        cr3.extend_from_slice(&tiff);
        assert_eq!(
            sensor_orientation(&cr3, "cr3", 1),
            ContainerOrientation::Rotate270
        );
        tiff[19] = 1;
        assert_eq!(
            sensor_orientation(&tiff, "dng", 6),
            ContainerOrientation::Normal
        );
        tiff[19] = 0;
        assert_eq!(
            sensor_orientation(&tiff, "dng", 6),
            ContainerOrientation::Rotate90
        );
        assert_eq!(
            sensor_orientation(&[], "raf", 3),
            ContainerOrientation::Rotate180
        );
    }

    #[test]
    fn sensor_reads_raf_jpeg_exif_without_decoding_pixels() {
        // A header-only JPEG. APP1 contains Orientation=6. No entropy-coded image data.
        let mut jpg = b"\xff\xd8\xff\xe1\x00\x22Exif\0\0".to_vec();
        jpg.extend_from_slice(
            b"II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0",
        );
        jpg.extend_from_slice(b"\xff\xc0\0\x0b\x08\0\x18\0\x20\x01\x01\x11\0\xff\xd9");
        let mut raf = vec![0u8; 0x94];
        raf[..16].copy_from_slice(b"FUJIFILMCCD-RAW ");
        raf[0x54..0x58].copy_from_slice(&0x94u32.to_be_bytes());
        raf[0x58..0x5c].copy_from_slice(&(jpg.len() as u32).to_be_bytes());
        raf.extend_from_slice(&jpg);
        assert_eq!(
            sensor_orientation(&raf, "RAF", 1),
            ContainerOrientation::Rotate90
        );
    }
}
