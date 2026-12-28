//! Real-time RGB/Luma histogram, Laplacian sharpness score, Focus Peaking & Highlight/Shadow clipping overlays.

use serde::{Deserialize, Serialize};

use crate::DecodedFrame;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistogramData {
    pub r: Vec<u32>,
    pub g: Vec<u32>,
    pub b: Vec<u32>,
    pub luma: Vec<u32>,
    pub max_bin: u32,
}

impl Default for HistogramData {
    fn default() -> Self {
        Self {
            r: vec![0; 256],
            g: vec![0; 256],
            b: vec![0; 256],
            luma: vec![0; 256],
            max_bin: 1,
        }
    }
}

pub fn compute_histogram(frame: &DecodedFrame) -> HistogramData {
    let mut r = vec![0u32; 256];
    let mut g = vec![0u32; 256];
    let mut b = vec![0u32; 256];
    let mut luma = vec![0u32; 256];

    // Sample stride keeps histogram computation < 1ms even on 4K buffers
    let total_px = (frame.width as usize) * (frame.height as usize);
    let stride = (total_px / 200_000).max(1);

    for px in frame.bgra_pixels.chunks_exact(4).step_by(stride) {
        let bv = px[0] as usize;
        let gv = px[1] as usize;
        let rv = px[2] as usize;
        let lv = ((rv * 77 + gv * 150 + bv * 29) >> 8).min(255);
        r[rv] += 1;
        g[gv] += 1;
        b[bv] += 1;
        luma[lv] += 1;
    }

    let max_bin = r
        .iter()
        .chain(g.iter())
        .chain(b.iter())
        .chain(luma.iter())
        .copied()
        .max()
        .unwrap_or(1)
        .max(1);

    HistogramData {
        r,
        g,
        b,
        luma,
        max_bin,
    }
}

/// Computes a fast normalized Laplacian variance sharpness score (`0.0..100.0+`).
pub fn compute_sharpness_score(frame: &DecodedFrame) -> f32 {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w < 3 || h < 3 {
        return 0.0;
    }
    let step = ((w.max(h)) / 512).max(1);
    let px = &frame.bgra_pixels;
    let luma_at = |x: usize, y: usize| -> f32 {
        let i = (y * w + x) * 4;
        0.114 * px[i] as f32 + 0.587 * px[i + 1] as f32 + 0.299 * px[i + 2] as f32
    };

    let mut sum = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut count = 0u64;

    let mut y = 1;
    while y + 1 < h {
        let mut x = 1;
        while x + 1 < w {
            let lap = (luma_at(x - 1, y)
                + luma_at(x + 1, y)
                + luma_at(x, y - 1)
                + luma_at(x, y + 1)
                - 4.0 * luma_at(x, y)) as f64;
            sum += lap;
            sum_sq += lap * lap;
            count += 1;
            x += step;
        }
        y += step;
    }
    if count == 0 {
        return 0.0;
    }
    let mean = sum / count as f64;
    let var = (sum_sq / count as f64 - mean * mean).max(0.0);
    (var.sqrt() as f32).min(100.0)
}

/// Builds a BGRA8 focus-peaking edge overlay highlighting crisp in-focus regions.
pub fn build_focus_peaking_overlay(
    frame: &DecodedFrame,
    sensitivity: f32,
    bgra_color: [u8; 4],
) -> Vec<u8> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let mut out = vec![0u8; w * h * 4];
    if w < 3 || h < 3 {
        return out;
    }
    let threshold = (1.0 - sensitivity.clamp(0.1, 0.95)) * 140.0 + 18.0;
    let src = &frame.bgra_pixels;

    let mut gray = vec![0f32; w * h];
    for (i, c) in src.chunks_exact(4).enumerate() {
        gray[i] = 0.114 * c[0] as f32 + 0.587 * c[1] as f32 + 0.299 * c[2] as f32;
    }

    for y in 1..h - 1 {
        let row = y * w;
        for x in 1..w - 1 {
            let idx = row + x;
            let gx = (gray[idx + 1] - gray[idx - 1]).abs();
            let gy = (gray[idx + w] - gray[idx - w]).abs();
            let lap = (gray[idx - 1] + gray[idx + 1] + gray[idx - w] + gray[idx + w]
                - 4.0 * gray[idx])
                .abs();
            if gx + gy + lap * 0.5 > threshold {
                let o = idx * 4;
                out[o..o + 4].copy_from_slice(&bgra_color);
            }
        }
    }
    out
}

/// Builds a BGRA8 highlight/shadow clipping mask (blown white -> translucent red, crushed black -> translucent blue).
pub fn build_clipping_overlay(frame: &DecodedFrame) -> Vec<u8> {
    let mut out = vec![0u8; frame.bgra_pixels.len()];
    for (src, dst) in frame
        .bgra_pixels
        .chunks_exact(4)
        .zip(out.chunks_exact_mut(4))
    {
        let (b, g, r) = (src[0], src[1], src[2]);
        if r >= 253 && g >= 253 && b >= 253 {
            // Blown highlight -> bright red (BGRA)
            dst.copy_from_slice(&[35, 35, 245, 195]);
        } else if r <= 2 && g <= 2 && b <= 2 {
            // Crushed shadow -> electric blue (BGRA)
            dst.copy_from_slice(&[245, 130, 35, 195]);
        }
    }
    out
}
