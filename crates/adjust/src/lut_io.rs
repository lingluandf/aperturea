//! Standard Adobe `.cube` (1D & 3D), RawTherapee HaldCLUT `.png`, and compact binary `LVFLUT01`
//! 3D LUT loader with tetrahedral interpolation and mtime-keyed external file caching.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use parking_lot::Mutex;

/// A normalized sRGB-in / sRGB-out 3D LUT stored in `[R_slow, G_mid, B_fast]` layout
/// for cache-friendly tetrahedral interpolation.
#[derive(Clone, Debug)]
pub struct RgbCubeLut {
    pub title: String,
    pub size: usize,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    /// Length = `size * size * size`, indexed as `(r * size + g) * size + b`.
    pub table: Vec<[f32; 3]>,
}

impl RgbCubeLut {
    pub fn identity(size: usize) -> Self {
        let size = size.clamp(2, 65);
        let inv = 1.0 / (size - 1) as f32;
        let mut table = Vec::with_capacity(size * size * size);
        for ri in 0..size {
            let r = ri as f32 * inv;
            for gi in 0..size {
                let g = gi as f32 * inv;
                for bi in 0..size {
                    let b = bi as f32 * inv;
                    table.push([r, g, b]);
                }
            }
        }
        Self {
            title: "Identity".to_string(),
            size,
            domain_min: [0.0; 3],
            domain_max: [1.0; 3],
            table,
        }
    }

    /// Evaluates `[r, g, b]` (0..=1) via exact tetrahedral interpolation.
    #[inline]
    pub fn sample_srgb(&self, rgb: [f32; 3]) -> [f32; 3] {
        let n = self.size;
        if n < 2 || self.table.len() != n * n * n {
            return rgb;
        }
        let norm = |v: f32, lo: f32, hi: f32| -> f32 {
            let span = (hi - lo).max(1e-5);
            ((v - lo) / span).clamp(0.0, 1.0)
        };
        let max_f = (n - 1) as f32;
        let sr = norm(rgb[0], self.domain_min[0], self.domain_max[0]) * max_f;
        let sg = norm(rgb[1], self.domain_min[1], self.domain_max[1]) * max_f;
        let sb = norm(rgb[2], self.domain_min[2], self.domain_max[2]) * max_f;

        let r_lo = (sr.floor() as usize).min(n - 1);
        let g_lo = (sg.floor() as usize).min(n - 1);
        let b_lo = (sb.floor() as usize).min(n - 1);
        let r_hi = (r_lo + 1).min(n - 1);
        let g_hi = (g_lo + 1).min(n - 1);
        let b_hi = (b_lo + 1).min(n - 1);

        let fr = sr - r_lo as f32;
        let fg = sg - g_lo as f32;
        let fb = sb - b_lo as f32;

        let stride_g = n;
        let stride_r = n * n;
        let r0 = r_lo * stride_r;
        let r1 = r_hi * stride_r;
        let g0 = g_lo * stride_g;
        let g1 = g_hi * stride_g;
        let b0 = b_lo;
        let b1 = b_hi;

        let c000 = self.table[r0 + g0 + b0];
        let c111 = self.table[r1 + g1 + b1];

        let (c1, c2, w1, w2, w3) = if fr >= fg {
            if fg >= fb {
                (self.table[r1 + g0 + b0], self.table[r1 + g1 + b0], fr - fg, fg - fb, fb)
            } else if fr >= fb {
                (self.table[r1 + g0 + b0], self.table[r1 + g0 + b1], fr - fb, fb - fg, fg)
            } else {
                (self.table[r0 + g0 + b1], self.table[r1 + g0 + b1], fb - fr, fr - fg, fg)
            }
        } else if fb > fg {
            (self.table[r0 + g0 + b1], self.table[r0 + g1 + b1], fb - fg, fg - fr, fr)
        } else if fb > fr {
            (self.table[r0 + g1 + b0], self.table[r0 + g1 + b1], fg - fb, fb - fr, fr)
        } else {
            (self.table[r0 + g1 + b0], self.table[r1 + g1 + b0], fg - fr, fr - fb, fb)
        };

        let w0 = 1.0 - w1 - w2 - w3;
        [
            (w0 * c000[0] + w1 * c1[0] + w2 * c2[0] + w3 * c111[0]).clamp(0.0, 1.0),
            (w0 * c000[1] + w1 * c1[1] + w2 * c2[1] + w3 * c111[1]).clamp(0.0, 1.0),
            (w0 * c000[2] + w1 * c1[2] + w2 * c2[2] + w3 * c111[2]).clamp(0.0, 1.0),
        ]
    }
}

/// Parses an Adobe `.cube` file (supports `LUT_3D_SIZE` 2..=65 and `LUT_1D_SIZE`).
/// Standard `.cube` orders entries with Red fastest, Green middle, Blue slowest;
/// this converts them into `[R_slow, G_mid, B_fast]` for fast tetrahedral sampling.
pub fn parse_cube_str(content: &str, fallback_title: &str) -> Result<RgbCubeLut, String> {
    let mut title = fallback_title.to_string();
    let mut size_3d: usize = 0;
    let mut size_1d: usize = 0;
    let mut domain_min = [0.0f32; 3];
    let mut domain_max = [1.0f32; 3];
    let mut entries: Vec<[f32; 3]> = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("TITLE") {
            let t = rest.trim().trim_matches('"').trim();
            if !t.is_empty() {
                title = t.to_string();
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("LUT_3D_SIZE") {
            size_3d = rest
                .trim()
                .parse::<usize>()
                .map_err(|_| "LUT_3D_SIZE 解析失败".to_string())?;
            if !(2..=129).contains(&size_3d) {
                return Err(format!("不支持的 LUT_3D_SIZE: {size_3d}"));
            }
            entries.reserve(size_3d * size_3d * size_3d);
            continue;
        }
        if let Some(rest) = line.strip_prefix("LUT_1D_SIZE") {
            size_1d = rest
                .trim()
                .parse::<usize>()
                .map_err(|_| "LUT_1D_SIZE 解析失败".to_string())?;
            continue;
        }
        if let Some(rest) = line.strip_prefix("DOMAIN_MIN") {
            let nums: Vec<f32> = rest
                .split_whitespace()
                .filter_map(|s| s.parse::<f32>().ok())
                .collect();
            if nums.len() >= 3 {
                domain_min = [nums[0], nums[1], nums[2]];
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("DOMAIN_MAX") {
            let nums: Vec<f32> = rest
                .split_whitespace()
                .filter_map(|s| s.parse::<f32>().ok())
                .collect();
            if nums.len() >= 3 {
                domain_max = [nums[0], nums[1], nums[2]];
            }
            continue;
        }

        // Data row: 3 floats
        let mut iter = line.split_whitespace();
        if let (Some(a), Some(b), Some(c)) = (iter.next(), iter.next(), iter.next())
            && let (Ok(r), Ok(g), Ok(bl)) = (a.parse::<f32>(), b.parse::<f32>(), c.parse::<f32>())
        {
            entries.push([r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), bl.clamp(0.0, 1.0)]);
        }
    }

    if size_3d >= 2 {
        let expected = size_3d * size_3d * size_3d;
        if entries.len() < expected {
            return Err(format!(
                ".cube 3D 数据不足: 期望 {expected} 行，实际 {} 行",
                entries.len()
            ));
        }
        let mut table = vec![[0.0f32; 3]; expected];
        // Adobe .cube order: b slowest, g middle, r fastest -> convert to (r, g, b)
        for bi in 0..size_3d {
            for gi in 0..size_3d {
                for ri in 0..size_3d {
                    let src_idx = (bi * size_3d + gi) * size_3d + ri;
                    let dst_idx = (ri * size_3d + gi) * size_3d + bi;
                    table[dst_idx] = entries[src_idx];
                }
            }
        }
        return Ok(RgbCubeLut {
            title,
            size: size_3d,
            domain_min,
            domain_max,
            table,
        });
    }

    if size_1d >= 2 && entries.len() >= size_1d {
        // Lift 1D curve LUT into a 33³ 3D LUT for unified pipeline handling
        const TARGET: usize = 33;
        let sample_1d = |u: f32, ch: usize| -> f32 {
            let s = u.clamp(0.0, 1.0) * (size_1d - 1) as f32;
            let lo = (s.floor() as usize).min(size_1d - 1);
            let hi = (lo + 1).min(size_1d - 1);
            let t = s - lo as f32;
            entries[lo][ch] * (1.0 - t) + entries[hi][ch] * t
        };
        let mut table = vec![[0.0f32; 3]; TARGET * TARGET * TARGET];
        let inv = 1.0 / (TARGET - 1) as f32;
        for ri in 0..TARGET {
            let r = sample_1d(ri as f32 * inv, 0);
            for gi in 0..TARGET {
                let g = sample_1d(gi as f32 * inv, 1);
                for bi in 0..TARGET {
                    let b = sample_1d(bi as f32 * inv, 2);
                    table[(ri * TARGET + gi) * TARGET + bi] = [r, g, b];
                }
            }
        }
        return Ok(RgbCubeLut {
            title,
            size: TARGET,
            domain_min,
            domain_max,
            table,
        });
    }

    Err("未找到有效的 LUT_3D_SIZE 或 LUT_1D_SIZE 声明".to_string())
}

/// Loads a RawTherapee-style HaldCLUT `.png` image (square `L³ × L³`, e.g., level 8 = `512×512`,
/// level 12 = `1728×1728`) and resamples cleanly into a 33³ `RgbCubeLut`.
pub fn load_hald_clut_file(path: &Path) -> Result<RgbCubeLut, String> {
    let img = image::open(path)
        .map_err(|e| format!("无法读取 HaldCLUT 图片: {e}"))?
        .to_rgb8();
    let (w, h) = img.dimensions();
    if w != h || w < 8 {
        return Err(format!("无效的 HaldCLUT 尺寸 ({w}×{h})，必须为 L³×L³ 正方形"));
    }
    let level = (w as f64).cbrt().round() as u32;
    if level < 2 || level * level * level != w {
        return Err(format!(
            "HaldCLUT 边长 {w} 不是整数立方（常见为 512 / 1728）"
        ));
    }
    let cube_dim = (level * level) as usize; // e.g., level 8 -> 64, level 12 -> 144
    let raw = img.as_raw();
    let width = w as usize;

    // Resample to 33³ cleanly using nearest-exact or trilinear sampling on the HaldCLUT grid
    const TARGET: usize = 33;
    let mut table = vec![[0.0f32; 3]; TARGET * TARGET * TARGET];
    let inv_t = 1.0 / (TARGET - 1) as f32;
    let max_c = (cube_dim - 1) as f32;

    let read_hald = |ri: usize, gi: usize, bi: usize| -> [f32; 3] {
        // HaldCLUT standard order: pixel index = r + g * cube_dim + b * cube_dim * cube_dim
        let linear_idx = ri + gi * cube_dim + bi * cube_dim * cube_dim;
        let px = linear_idx % width;
        let py = linear_idx / width;
        let off = (py * width + px) * 3;
        [
            raw[off] as f32 * (1.0 / 255.0),
            raw[off + 1] as f32 * (1.0 / 255.0),
            raw[off + 2] as f32 * (1.0 / 255.0),
        ]
    };

    for ri in 0..TARGET {
        let sr = ri as f32 * inv_t * max_c;
        let r0 = (sr.floor() as usize).min(cube_dim - 1);
        let r1 = (r0 + 1).min(cube_dim - 1);
        let fr = sr - r0 as f32;
        for gi in 0..TARGET {
            let sg = gi as f32 * inv_t * max_c;
            let g0 = (sg.floor() as usize).min(cube_dim - 1);
            let g1 = (g0 + 1).min(cube_dim - 1);
            let fg = sg - g0 as f32;
            for bi in 0..TARGET {
                let sb = bi as f32 * inv_t * max_c;
                let b0 = (sb.floor() as usize).min(cube_dim - 1);
                let b1 = (b0 + 1).min(cube_dim - 1);
                let fb = sb - b0 as f32;

                let c000 = read_hald(r0, g0, b0);
                let c100 = read_hald(r1, g0, b0);
                let c010 = read_hald(r0, g1, b0);
                let c110 = read_hald(r1, g1, b0);
                let c001 = read_hald(r0, g0, b1);
                let c101 = read_hald(r1, g0, b1);
                let c011 = read_hald(r0, g1, b1);
                let c111 = read_hald(r1, g1, b1);

                let mut out = [0.0f32; 3];
                for c in 0..3 {
                    let c00 = c000[c] * (1.0 - fr) + c100[c] * fr;
                    let c10 = c010[c] * (1.0 - fr) + c110[c] * fr;
                    let c01 = c001[c] * (1.0 - fr) + c101[c] * fr;
                    let c11 = c011[c] * (1.0 - fr) + c111[c] * fr;
                    let c0 = c00 * (1.0 - fg) + c10 * fg;
                    let c1 = c01 * (1.0 - fg) + c11 * fg;
                    out[c] = (c0 * (1.0 - fb) + c1 * fb).clamp(0.0, 1.0);
                }
                table[(ri * TARGET + gi) * TARGET + bi] = out;
            }
        }
    }

    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("HaldCLUT")
        .to_string();
    Ok(RgbCubeLut {
        title,
        size: TARGET,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
        table,
    })
}

/// Decodes our compact binary `LVFLUT01` bundle embedded via `include_bytes!`.
pub fn load_packed_luts(bytes: &[u8]) -> HashMap<String, Arc<RgbCubeLut>> {
    let mut map = HashMap::new();
    if bytes.len() < 16 || &bytes[0..8] != b"LVFLUT01" {
        return map;
    }
    let count = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let dim = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    let n_triples = dim * dim * dim;
    let entry_bytes = n_triples * 3 * 2;
    let mut pos = 16usize;
    let inv_u16 = 1.0 / 65535.0;

    for _ in 0..count {
        if pos + 2 > bytes.len() {
            break;
        }
        let id_len = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        pos += 2;
        if pos + id_len + entry_bytes > bytes.len() {
            break;
        }
        let id = String::from_utf8_lossy(&bytes[pos..pos + id_len]).into_owned();
        pos += id_len;
        let raw = &bytes[pos..pos + entry_bytes];
        pos += entry_bytes;

        let mut table = Vec::with_capacity(n_triples);
        for chunk in raw.as_chunks::<6>().0 {
            let r = u16::from_le_bytes([chunk[0], chunk[1]]) as f32 * inv_u16;
            let g = u16::from_le_bytes([chunk[2], chunk[3]]) as f32 * inv_u16;
            let b = u16::from_le_bytes([chunk[4], chunk[5]]) as f32 * inv_u16;
            table.push([r, g, b]);
        }
        let title = id.clone();
        map.insert(
            id,
            Arc::new(RgbCubeLut {
                title,
                size: dim,
                domain_min: [0.0; 3],
                domain_max: [1.0; 3],
                table,
            }),
        );
    }
    map
}

#[derive(Clone)]
struct CachedExternalLut {
    mtime: Option<SystemTime>,
    len: u64,
    lut: Arc<RgbCubeLut>,
}

fn external_lut_cache() -> &'static Mutex<HashMap<PathBuf, CachedExternalLut>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedExternalLut>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Loads an external `.cube` or HaldCLUT `.png` file with mtime-aware in-memory caching.
pub fn load_external_lut_cached(path: &Path) -> Result<Arc<RgbCubeLut>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("无法访问 LUT 文件: {e}"))?;
    let mtime = meta.modified().ok();
    let len = meta.len();

    {
        let cache = external_lut_cache().lock();
        if let Some(hit) = cache.get(path)
            && hit.mtime == mtime
            && hit.len == len
        {
            return Ok(hit.lut.clone());
        }
    }

    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let parsed = if ext == "cube" {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("读取 .cube 文件失败: {e}"))?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Custom LUT");
        parse_cube_str(&text, stem)?
    } else if ext == "png" {
        load_hald_clut_file(path)?
    } else {
        return Err(format!("不支持的外部 LUT 格式: .{ext}（仅支持 .cube / HaldCLUT .png）"));
    };

    let arc = Arc::new(parsed);
    let mut cache = external_lut_cache().lock();
    if cache.len() >= 64 {
        cache.clear();
    }
    cache.insert(
        path.to_path_buf(),
        CachedExternalLut {
            mtime,
            len,
            lut: arc.clone(),
        },
    );
    Ok(arc)
}

#[derive(Clone, Debug)]
pub struct CustomLutEntry {
    pub id: String,
    pub display_name: String,
    pub path: PathBuf,
}

/// Scans a user custom LUT directory (e.g. `%APPDATA%\LumaView\luts\`) for `.cube` & `.png` HaldCLUTs.
pub fn scan_custom_luts_in_dir(dir: &Path) -> Vec<CustomLutEntry> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if ext != "cube" && ext != "png" {
            continue;
        }
        let display_name = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Custom LUT")
            .to_string();
        let id = format!("custom:{}", p.to_string_lossy());
        out.push(CustomLutEntry {
            id,
            display_name,
            path: p,
        });
    }
    out.sort_by_key(|a| a.display_name.to_lowercase());
    out
}
