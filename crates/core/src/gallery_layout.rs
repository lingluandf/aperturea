//! Pure, GPUI-independent gallery layout geometry, virtualization math, anchor-preserving
//! resize scroll calculation, justified aspect-ratio row packing, and thumbnail tier selection.

use std::ops::Range;

use crate::scanner::PhotoEntry;

/// Discrete thumbnail size steps (logical px) for smooth snapping and keyboard/wheel stepping.
pub const GALLERY_SIZE_STEPS: [u32; 8] = [72, 96, 128, 160, 200, 256, 320, 400];
pub const GALLERY_MIN_SIZE: u32 = 72;
pub const GALLERY_MAX_SIZE: u32 = 400;
pub const GALLERY_DEFAULT_SIZE: u32 = 160;

/// Supported decoded thumbnail resolution tiers (longest edge in physical px).
pub const THUMB_TIERS: [u32; 3] = [128, 256, 512];

/// Fast-scroll velocity threshold (logical px/s) above which the gallery prefers lower-res
/// cached thumbnails and defers high-res decoding until motion settles.
pub const GALLERY_FAST_SCROLL_SPEED: f32 = 1800.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GalleryFilter {
    #[default]
    All,
    Photos,
    Raw,
    Video,
}

impl GalleryFilter {
    pub const ALL_VARIANTS: [Self; 4] = [Self::All, Self::Photos, Self::Raw, Self::Video];

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Photos => "图片",
            Self::Raw => "RAW",
            Self::Video => "视频",
        }
    }

    pub fn matches(self, entry: &PhotoEntry) -> bool {
        match self {
            Self::All => true,
            Self::Photos => !entry.is_video(),
            Self::Raw => entry.has_raw(),
            Self::Video => entry.is_video(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridNavDir {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

/// Clamps any thumbnail size to the supported gallery range (`72..=400` logical px).
pub fn clamp_thumb_size(px: u32) -> u32 {
    px.clamp(GALLERY_MIN_SIZE, GALLERY_MAX_SIZE)
}

/// Snaps a continuous slider/pinch thumbnail size to the nearest discrete step.
pub fn snap_thumb_size_step(px: f32) -> u32 {
    let clamped = px.clamp(GALLERY_MIN_SIZE as f32, GALLERY_MAX_SIZE as f32);
    GALLERY_SIZE_STEPS
        .iter()
        .copied()
        .min_by(|a, b| {
            let da = (*a as f32 - clamped).abs();
            let db = (*b as f32 - clamped).abs();
            da.total_cmp(&db)
        })
        .unwrap_or(GALLERY_DEFAULT_SIZE)
}

/// Steps up or down through `GALLERY_SIZE_STEPS` cleanly (for `Ctrl+`/`Ctrl-`/`Ctrl+Wheel`).
pub fn step_thumb_size(current: u32, delta_steps: isize) -> u32 {
    let snapped = snap_thumb_size_step(current as f32);
    let idx = GALLERY_SIZE_STEPS
        .iter()
        .position(|&s| s == snapped)
        .unwrap_or(3) as isize;
    let next = (idx + delta_steps).clamp(0, (GALLERY_SIZE_STEPS.len() - 1) as isize) as usize;
    GALLERY_SIZE_STEPS[next]
}

/// Maps thumbnail size (`72..=400`) onto slider ratio `0.0..=1.0` using a perceptual log scale
/// so fine adjustments at small sizes feel equally smooth as adjustments at large sizes.
pub fn thumb_size_to_slider_t(px: f32) -> f32 {
    let min_ln = (GALLERY_MIN_SIZE as f32).ln();
    let max_ln = (GALLERY_MAX_SIZE as f32).ln();
    let c = px.clamp(GALLERY_MIN_SIZE as f32, GALLERY_MAX_SIZE as f32);
    ((c.ln() - min_ln) / (max_ln - min_ln)).clamp(0.0, 1.0)
}

/// Inverse of `thumb_size_to_slider_t`.
pub fn slider_t_to_thumb_size(t: f32) -> f32 {
    let min_ln = (GALLERY_MIN_SIZE as f32).ln();
    let max_ln = (GALLERY_MAX_SIZE as f32).ln();
    (min_ln + t.clamp(0.0, 1.0) * (max_ln - min_ln)).exp()
}

/// Scales card spacing and corner radius dynamically with thumbnail size:
/// small tiles stay dense (`3px` gap, `4px` radius), large tiles breathe (`14px` gap, `11px` radius).
pub fn dynamic_gap_and_radius(cell_px: f32) -> (f32, f32) {
    let t = ((cell_px - GALLERY_MIN_SIZE as f32) / (GALLERY_MAX_SIZE as f32 - GALLERY_MIN_SIZE as f32))
        .clamp(0.0, 1.0);
    let gap = (3.0 + t * 11.0).round();
    let radius = (4.0 + t * 7.0).round();
    (gap, radius)
}

/// Selects the smallest decoded thumbnail tier (`128`, `256`, or `512`) that covers
/// `display_px * dpi_scale`, dropping to `128` while scrolling rapidly.
pub fn select_thumb_tier(display_px: f32, dpi_scale: f32, fast_scrolling: bool) -> u32 {
    if fast_scrolling {
        return THUMB_TIERS[0];
    }
    let needed = (display_px.max(1.0) * dpi_scale.clamp(1.0, 3.0)).ceil() as u32;
    for &tier in &THUMB_TIERS {
        if tier >= needed {
            return tier;
        }
    }
    *THUMB_TIERS.last().unwrap()
}

/// Computes velocity-adaptive overscan row count:
/// - Stationary / gentle browsing: 1 row (minimal DOM & decode overhead)
/// - Moderate scrolling: 2 rows
/// - Rapid fling / scrollbar drag: 3–4 rows to eliminate visual pop-in
pub fn dynamic_overscan_rows(scroll_speed_px_per_sec: f32) -> usize {
    let speed = scroll_speed_px_per_sec.abs();
    if speed < 120.0 {
        1
    } else if speed < 900.0 {
        2
    } else if speed < 2400.0 {
        3
    } else {
        4
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemRect {
    pub index: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl ItemRect {
    pub fn center_x(&self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn center_y(&self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn intersects(&self, min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> bool {
        self.x < max_x && (self.x + self.w) > min_x && self.y < max_y && (self.y + self.h) > min_y
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SquareGridMetrics {
    pub item_count: usize,
    pub cols: usize,
    pub rows: usize,
    pub cell_w: f32,
    pub cell_h: f32,
    pub gap: f32,
    pub radius: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub total_height: f32,
}

impl SquareGridMetrics {
    pub fn compute(item_count: usize, viewport_w: f32, target_cell_px: f32) -> Self {
        let clamped_target =
            target_cell_px.clamp(GALLERY_MIN_SIZE as f32, GALLERY_MAX_SIZE as f32);
        let (gap, radius) = dynamic_gap_and_radius(clamped_target);
        let pad_x = (gap + 6.0).clamp(10.0, 20.0);
        let pad_y = (gap + 4.0).clamp(8.0, 18.0);
        let usable_w = (viewport_w - pad_x * 2.0).max(GALLERY_MIN_SIZE as f32);

        let cols = (((usable_w + gap) / (clamped_target + gap)).floor() as usize).max(1);
        let cell_w = ((usable_w - gap * (cols.saturating_sub(1) as f32)) / cols as f32)
            .max(48.0);
        let cell_h = cell_w;

        let rows = if item_count == 0 {
            0
        } else {
            item_count.div_ceil(cols)
        };
        let total_height = if rows == 0 {
            pad_y * 2.0
        } else {
            pad_y * 2.0 + rows as f32 * cell_h + (rows.saturating_sub(1) as f32) * gap
        };

        Self {
            item_count,
            cols,
            rows,
            cell_w,
            cell_h,
            gap,
            radius,
            pad_x,
            pad_y,
            total_height,
        }
    }

    pub fn row_pitch(&self) -> f32 {
        self.cell_h + self.gap
    }

    pub fn max_scroll(&self, viewport_h: f32) -> f32 {
        (self.total_height - viewport_h.max(1.0)).max(0.0)
    }

    pub fn visible_row_range(
        &self,
        scroll_y: f32,
        viewport_h: f32,
        overscan_rows: usize,
    ) -> Range<usize> {
        if self.rows == 0 {
            return 0..0;
        }
        let pitch = self.row_pitch().max(1.0);
        let clamped_scroll = scroll_y.clamp(0.0, self.max_scroll(viewport_h));
        let first_vis = ((clamped_scroll - self.pad_y) / pitch)
            .floor()
            .max(0.0) as usize;
        let last_vis = (((clamped_scroll + viewport_h.max(1.0) - self.pad_y) / pitch)
            .ceil()
            .max(0.0) as usize)
            .min(self.rows);
        let start = first_vis.saturating_sub(overscan_rows).min(self.rows);
        let end = (last_vis + overscan_rows).min(self.rows);
        start..end
    }

    pub fn visible_item_range(
        &self,
        scroll_y: f32,
        viewport_h: f32,
        overscan_rows: usize,
    ) -> Range<usize> {
        if self.item_count == 0 {
            return 0..0;
        }
        let row_range = self.visible_row_range(scroll_y, viewport_h, overscan_rows);
        let start = (row_range.start * self.cols).min(self.item_count);
        let end = (row_range.end * self.cols).min(self.item_count);
        start..end
    }

    pub fn item_rect(&self, index: usize) -> ItemRect {
        let row = index / self.cols;
        let col = index % self.cols;
        ItemRect {
            index,
            x: self.pad_x + col as f32 * (self.cell_w + self.gap),
            y: self.pad_y + row as f32 * (self.cell_h + self.gap),
            w: self.cell_w,
            h: self.cell_h,
        }
    }

    pub fn hit_test(&self, x: f32, y_in_content: f32) -> Option<usize> {
        if self.item_count == 0 || x < self.pad_x || y_in_content < self.pad_y {
            return None;
        }
        let pitch_x = self.cell_w + self.gap;
        let pitch_y = self.cell_h + self.gap;
        let rel_x = x - self.pad_x;
        let rel_y = y_in_content - self.pad_y;
        let col = (rel_x / pitch_x).floor() as usize;
        let row = (rel_y / pitch_y).floor() as usize;
        if col >= self.cols || row >= self.rows {
            return None;
        }
        let local_x = rel_x - col as f32 * pitch_x;
        let local_y = rel_y - row as f32 * pitch_y;
        if local_x > self.cell_w || local_y > self.cell_h {
            return None;
        }
        let idx = row * self.cols + col;
        (idx < self.item_count).then_some(idx)
    }

    pub fn items_in_rect(&self, min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> Vec<usize> {
        if self.item_count == 0 || max_x <= min_x || max_y <= min_y {
            return Vec::new();
        }
        let pitch_y = self.row_pitch().max(1.0);
        let first_row = ((min_y - self.pad_y) / pitch_y).floor().max(0.0) as usize;
        let last_row = (((max_y - self.pad_y) / pitch_y).ceil().max(0.0) as usize).min(self.rows);
        let mut out = Vec::new();
        for row in first_row..last_row {
            let start = row * self.cols;
            let end = (start + self.cols).min(self.item_count);
            for idx in start..end {
                if self.item_rect(idx).intersects(min_x, min_y, max_x, max_y) {
                    out.push(idx);
                }
            }
        }
        out
    }

    pub fn navigate(&self, current: usize, dir: GridNavDir, viewport_h: f32) -> usize {
        if self.item_count == 0 {
            return 0;
        }
        let cur = current.min(self.item_count - 1);
        let page_rows = ((viewport_h / self.row_pitch().max(1.0)).floor() as usize).max(1);
        match dir {
            GridNavDir::Left => cur.saturating_sub(1),
            GridNavDir::Right => (cur + 1).min(self.item_count - 1),
            GridNavDir::Up => cur.saturating_sub(self.cols),
            GridNavDir::Down => (cur + self.cols).min(self.item_count - 1),
            GridNavDir::PageUp => cur.saturating_sub(page_rows * self.cols),
            GridNavDir::PageDown => (cur + page_rows * self.cols).min(self.item_count - 1),
            GridNavDir::Home => 0,
            GridNavDir::End => self.item_count - 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JustifiedRow {
    pub start: usize,
    pub end: usize,
    pub y: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JustifiedLayout {
    pub rows: Vec<JustifiedRow>,
    pub items: Vec<ItemRect>,
    pub total_height: f32,
    pub gap: f32,
    pub radius: f32,
    pub pad_x: f32,
    pub pad_y: f32,
}

impl JustifiedLayout {
    /// Packs variable aspect-ratio items into balanced full-width rows (Google Photos style).
    /// Aspect ratios are clamped to `[0.35, 3.2]` so extreme panoramas or tall strips never break rows.
    pub fn compute(aspect_ratios: &[f32], viewport_w: f32, target_row_h: f32) -> Self {
        let clamped_target =
            target_row_h.clamp(GALLERY_MIN_SIZE as f32, GALLERY_MAX_SIZE as f32);
        let (gap, radius) = dynamic_gap_and_radius(clamped_target);
        let pad_x = (gap + 6.0).clamp(10.0, 20.0);
        let pad_y = (gap + 4.0).clamp(8.0, 18.0);
        let usable_w = (viewport_w - pad_x * 2.0).max(GALLERY_MIN_SIZE as f32);

        let n = aspect_ratios.len();
        if n == 0 {
            return Self {
                rows: Vec::new(),
                items: Vec::new(),
                total_height: pad_y * 2.0,
                gap,
                radius,
                pad_x,
                pad_y,
            };
        }

        let mut rows = Vec::with_capacity((n / 4).max(1));
        let mut items = Vec::with_capacity(n);
        let mut y = pad_y;
        let mut row_start = 0usize;
        let mut sum_ar = 0.0f32;

        for (i, &raw_ar) in aspect_ratios.iter().enumerate() {
            let ar = if raw_ar.is_finite() && raw_ar > 0.0 {
                raw_ar.clamp(0.35, 3.2)
            } else {
                1.5
            };
            sum_ar += ar;
            let count = i - row_start + 1;
            let gaps_w = gap * (count.saturating_sub(1) as f32);
            let natural_w = sum_ar * clamped_target + gaps_w;

            let is_last = i + 1 == n;
            if natural_w >= usable_w || is_last {
                let row_h = if !is_last || natural_w >= usable_w * 0.78 {
                    let avail_for_images = (usable_w - gaps_w).max(24.0);
                    (avail_for_images / sum_ar.max(0.1))
                        .clamp(clamped_target * 0.62, clamped_target * 1.48)
                } else {
                    clamped_target
                };

                let mut x = pad_x;
                for (k, &item_raw_ar) in aspect_ratios[row_start..=i].iter().enumerate() {
                    let item_ar = if item_raw_ar.is_finite() && item_raw_ar > 0.0 {
                        item_raw_ar.clamp(0.35, 3.2)
                    } else {
                        1.5
                    };
                    let idx = row_start + k;
                    let w = if (!is_last || natural_w >= usable_w * 0.78) && idx == i {
                        (pad_x + usable_w - x).max(24.0)
                    } else {
                        (row_h * item_ar).max(24.0)
                    };
                    items.push(ItemRect {
                        index: idx,
                        x,
                        y,
                        w,
                        h: row_h,
                    });
                    x += w + gap;
                }
                rows.push(JustifiedRow {
                    start: row_start,
                    end: i + 1,
                    y,
                    height: row_h,
                });
                y += row_h + gap;
                row_start = i + 1;
                sum_ar = 0.0;
            }
        }

        let total_height = (y - gap + pad_y).max(pad_y * 2.0);
        Self {
            rows,
            items,
            total_height,
            gap,
            radius,
            pad_x,
            pad_y,
        }
    }

    pub fn max_scroll(&self, viewport_h: f32) -> f32 {
        (self.total_height - viewport_h.max(1.0)).max(0.0)
    }

    pub fn visible_row_range(
        &self,
        scroll_y: f32,
        viewport_h: f32,
        overscan_rows: usize,
    ) -> Range<usize> {
        if self.rows.is_empty() {
            return 0..0;
        }
        let clamped_scroll = scroll_y.clamp(0.0, self.max_scroll(viewport_h));
        let bottom = clamped_scroll + viewport_h.max(1.0);
        // Binary search first row whose bottom edge is > clamped_scroll
        let first_vis = self
            .rows
            .partition_point(|r| r.y + r.height <= clamped_scroll);
        // Binary search first row whose top edge is >= bottom
        let last_vis = self.rows.partition_point(|r| r.y < bottom);
        let start = first_vis.saturating_sub(overscan_rows).min(self.rows.len());
        let end = (last_vis + overscan_rows).min(self.rows.len());
        start..end
    }

    pub fn visible_item_range(
        &self,
        scroll_y: f32,
        viewport_h: f32,
        overscan_rows: usize,
    ) -> Range<usize> {
        let rr = self.visible_row_range(scroll_y, viewport_h, overscan_rows);
        if rr.is_empty() {
            return 0..0;
        }
        self.rows[rr.start].start..self.rows[rr.end - 1].end
    }

    pub fn item_rect(&self, index: usize) -> ItemRect {
        self.items[index]
    }

    pub fn hit_test(&self, x: f32, y_in_content: f32) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        let row_idx = self.rows.partition_point(|r| r.y + r.height <= y_in_content);
        let row = self.rows.get(row_idx)?;
        if y_in_content < row.y || y_in_content > row.y + row.height {
            return None;
        }
        for (offset, r) in self.items[row.start..row.end].iter().enumerate() {
            if x >= r.x && x <= r.x + r.w {
                return Some(row.start + offset);
            }
        }
        None
    }

    pub fn items_in_rect(&self, min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> Vec<usize> {
        if self.rows.is_empty() || max_x <= min_x || max_y <= min_y {
            return Vec::new();
        }
        let first_row = self.rows.partition_point(|r| r.y + r.height <= min_y);
        let last_row = self.rows.partition_point(|r| r.y < max_y);
        let mut out = Vec::new();
        for row in &self.rows[first_row..last_row] {
            for (offset, item) in self.items[row.start..row.end].iter().enumerate() {
                if item.intersects(min_x, min_y, max_x, max_y) {
                    out.push(row.start + offset);
                }
            }
        }
        out
    }

    pub fn navigate(&self, current: usize, dir: GridNavDir, viewport_h: f32) -> usize {
        let n = self.items.len();
        if n == 0 {
            return 0;
        }
        let cur = current.min(n - 1);
        match dir {
            GridNavDir::Left => cur.saturating_sub(1),
            GridNavDir::Right => (cur + 1).min(n - 1),
            GridNavDir::Home => 0,
            GridNavDir::End => n - 1,
            GridNavDir::Up | GridNavDir::Down | GridNavDir::PageUp | GridNavDir::PageDown => {
                let cur_rect = self.items[cur];
                let cur_cx = cur_rect.center_x();
                let cur_row = self.rows.partition_point(|r| r.end <= cur);
                let target_row = match dir {
                    GridNavDir::Up => cur_row.saturating_sub(1),
                    GridNavDir::Down => (cur_row + 1).min(self.rows.len() - 1),
                    GridNavDir::PageUp => {
                        let target_y = (cur_rect.y - viewport_h).max(0.0);
                        self.rows
                            .partition_point(|r| r.y + r.height <= target_y)
                            .min(self.rows.len() - 1)
                    }
                    GridNavDir::PageDown => {
                        let target_y = cur_rect.y + viewport_h;
                        self.rows
                            .partition_point(|r| r.y < target_y)
                            .saturating_sub(1)
                            .min(self.rows.len() - 1)
                    }
                    _ => cur_row,
                };
                let row = &self.rows[target_row];
                (row.start..row.end)
                    .min_by(|&a, &b| {
                        let da = (self.items[a].center_x() - cur_cx).abs();
                        let db = (self.items[b].center_x() - cur_cx).abs();
                        da.total_cmp(&db)
                    })
                    .unwrap_or(cur)
            }
        }
    }
}

/// Staggered equal-width waterfall layout (Masonry / Eagle / Pinterest style):
/// Every photo preserves its exact original aspect ratio with zero 1:1 cropping, placed
/// greedily into the shortest column for tight, balanced staggered alignment.
#[derive(Clone, Debug, PartialEq)]
pub struct MasonryLayout {
    pub cols: usize,
    pub col_w: f32,
    pub gap: f32,
    pub radius: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub total_height: f32,
    /// Per-column item indices sorted strictly ascending by `y` for O(log(N/C)) virtualization.
    pub columns: Vec<Vec<usize>>,
    pub items: Vec<ItemRect>,
    /// Maps each item index to `(col_index, pos_in_col)` for O(1) vertical keyboard navigation.
    item_col_pos: Vec<(usize, usize)>,
}

impl MasonryLayout {
    pub fn compute(aspect_ratios: &[f32], viewport_w: f32, target_col_w: f32) -> Self {
        let clamped_target =
            target_col_w.clamp(GALLERY_MIN_SIZE as f32, GALLERY_MAX_SIZE as f32);
        let (gap, radius) = dynamic_gap_and_radius(clamped_target);
        let pad_x = (gap + 6.0).clamp(10.0, 20.0);
        let pad_y = (gap + 4.0).clamp(8.0, 18.0);
        let usable_w = (viewport_w - pad_x * 2.0).max(GALLERY_MIN_SIZE as f32);

        let cols = (((usable_w + gap) / (clamped_target + gap)).floor() as usize).max(1);
        let col_w = ((usable_w - gap * (cols.saturating_sub(1) as f32)) / cols as f32).max(48.0);

        let n = aspect_ratios.len();
        if n == 0 {
            return Self {
                cols,
                col_w,
                gap,
                radius,
                pad_x,
                pad_y,
                total_height: pad_y * 2.0,
                columns: vec![Vec::new(); cols],
                items: Vec::new(),
                item_col_pos: Vec::new(),
            };
        }

        let mut col_heights = vec![pad_y; cols];
        let mut columns = vec![Vec::with_capacity(n / cols + 2); cols];
        let mut items = Vec::with_capacity(n);
        let mut item_col_pos = Vec::with_capacity(n);

        for (idx, &raw_ar) in aspect_ratios.iter().enumerate() {
            // Preserve true photographic aspect ratios (portrait 9:16..4:5, square 1:1, landscape 4:3..21:9)
            // while safely clamping extreme synthetic strips so a single tall screenshot never breaks layout.
            let ar = if raw_ar.is_finite() && raw_ar > 0.0 {
                raw_ar.clamp(0.32, 3.2)
            } else {
                1.5
            };
            let h = (col_w / ar).clamp(col_w * 0.31, col_w * 2.8);

            // Pick the shortest column (ties break left-to-right for natural reading order)
            let mut best_col = 0usize;
            let mut best_y = col_heights[0];
            for (c, &cy) in col_heights.iter().enumerate().skip(1) {
                if cy + 0.5 < best_y {
                    best_y = cy;
                    best_col = c;
                }
            }

            let x = pad_x + best_col as f32 * (col_w + gap);
            let y = col_heights[best_col];
            let pos_in_col = columns[best_col].len();
            columns[best_col].push(idx);
            item_col_pos.push((best_col, pos_in_col));
            items.push(ItemRect {
                index: idx,
                x,
                y,
                w: col_w,
                h,
            });
            col_heights[best_col] = y + h + gap;
        }

        let max_col_bottom = col_heights
            .into_iter()
            .fold(pad_y, f32::max);
        let total_height = (max_col_bottom - gap + pad_y).max(pad_y * 2.0);

        Self {
            cols,
            col_w,
            gap,
            radius,
            pad_x,
            pad_y,
            total_height,
            columns,
            items,
            item_col_pos,
        }
    }

    pub fn max_scroll(&self, viewport_h: f32) -> f32 {
        (self.total_height - viewport_h.max(1.0)).max(0.0)
    }

    pub fn visible_items(
        &self,
        scroll_y: f32,
        viewport_h: f32,
        overscan_rows: usize,
    ) -> Vec<usize> {
        if self.items.is_empty() {
            return Vec::new();
        }
        let clamped_scroll = scroll_y.clamp(0.0, self.max_scroll(viewport_h));
        let overscan_px = (overscan_rows as f32) * (self.col_w + self.gap);
        let min_y = (clamped_scroll - overscan_px).max(0.0);
        let max_y = clamped_scroll + viewport_h.max(1.0) + overscan_px;

        let mut out = Vec::with_capacity(64);
        for col in &self.columns {
            if col.is_empty() {
                continue;
            }
            let first = col.partition_point(|&idx| {
                let r = self.items[idx];
                r.y + r.h <= min_y
            });
            let last = col.partition_point(|&idx| self.items[idx].y < max_y);
            out.extend_from_slice(&col[first..last]);
        }
        out.sort_unstable();
        out
    }

    pub fn item_rect(&self, index: usize) -> ItemRect {
        self.items[index]
    }

    pub fn hit_test(&self, x: f32, y_in_content: f32) -> Option<usize> {
        if self.items.is_empty() || x < self.pad_x || y_in_content < self.pad_y {
            return None;
        }
        let pitch_x = self.col_w + self.gap;
        let rel_x = x - self.pad_x;
        let col_idx = (rel_x / pitch_x).floor() as usize;
        if col_idx >= self.cols {
            return None;
        }
        let local_x = rel_x - col_idx as f32 * pitch_x;
        if local_x > self.col_w {
            return None;
        }
        let col = &self.columns[col_idx];
        let pos = col.partition_point(|&idx| {
            let r = self.items[idx];
            r.y + r.h <= y_in_content
        });
        let &idx = col.get(pos)?;
        let r = self.items[idx];
        (y_in_content >= r.y && y_in_content <= r.y + r.h).then_some(idx)
    }

    pub fn items_in_rect(&self, min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> Vec<usize> {
        if self.items.is_empty() || max_x <= min_x || max_y <= min_y {
            return Vec::new();
        }
        let pitch_x = (self.col_w + self.gap).max(1.0);
        let first_col = ((min_x - self.pad_x) / pitch_x).floor().max(0.0) as usize;
        let last_col = (((max_x - self.pad_x) / pitch_x).ceil().max(0.0) as usize).min(self.cols);
        let mut out = Vec::new();
        for col in &self.columns[first_col..last_col] {
            let first = col.partition_point(|&idx| {
                let r = self.items[idx];
                r.y + r.h <= min_y
            });
            let last = col.partition_point(|&idx| self.items[idx].y < max_y);
            for &idx in &col[first..last] {
                if self.items[idx].intersects(min_x, min_y, max_x, max_y) {
                    out.push(idx);
                }
            }
        }
        out.sort_unstable();
        out
    }

    pub fn navigate(&self, current: usize, dir: GridNavDir, viewport_h: f32) -> usize {
        let n = self.items.len();
        if n == 0 {
            return 0;
        }
        let cur = current.min(n - 1);
        let (col_idx, pos) = self.item_col_pos[cur];
        let cur_rect = self.items[cur];
        match dir {
            GridNavDir::Home => 0,
            GridNavDir::End => n - 1,
            GridNavDir::Up => {
                if pos > 0 {
                    self.columns[col_idx][pos - 1]
                } else {
                    cur
                }
            }
            GridNavDir::Down => {
                if pos + 1 < self.columns[col_idx].len() {
                    self.columns[col_idx][pos + 1]
                } else {
                    cur
                }
            }
            GridNavDir::Left => {
                if col_idx == 0 {
                    return cur.saturating_sub(1);
                }
                self.nearest_in_column(col_idx - 1, cur_rect.center_y())
                    .unwrap_or(cur)
            }
            GridNavDir::Right => {
                if col_idx + 1 >= self.cols {
                    return (cur + 1).min(n - 1);
                }
                self.nearest_in_column(col_idx + 1, cur_rect.center_y())
                    .unwrap_or(cur)
            }
            GridNavDir::PageUp => {
                let target_y = (cur_rect.center_y() - viewport_h).max(0.0);
                self.nearest_in_column(col_idx, target_y).unwrap_or(0)
            }
            GridNavDir::PageDown => {
                let target_y = cur_rect.center_y() + viewport_h;
                self.nearest_in_column(col_idx, target_y).unwrap_or(n - 1)
            }
        }
    }

    fn nearest_in_column(&self, col_idx: usize, target_y: f32) -> Option<usize> {
        let col = self.columns.get(col_idx)?;
        if col.is_empty() {
            return None;
        }
        let pos = col.partition_point(|&idx| self.items[idx].center_y() < target_y);
        let cand_a = pos.checked_sub(1).map(|p| col[p]);
        let cand_b = col.get(pos).copied();
        match (cand_a, cand_b) {
            (Some(a), Some(b)) => {
                let da = (self.items[a].center_y() - target_y).abs();
                let db = (self.items[b].center_y() - target_y).abs();
                Some(if da <= db { a } else { b })
            }
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

/// Unified gallery layout facade supporting Staggered Masonry (default), Justified Aspect-Ratio
/// rows, and classic Square Grid.
#[derive(Clone, Debug, PartialEq)]
pub enum GalleryLayout {
    Masonry(MasonryLayout),
    Justified(JustifiedLayout),
    Square(SquareGridMetrics),
}

impl GalleryLayout {
    pub fn item_count(&self) -> usize {
        match self {
            Self::Masonry(m) => m.items.len(),
            Self::Justified(j) => j.items.len(),
            Self::Square(g) => g.item_count,
        }
    }

    pub fn total_height(&self) -> f32 {
        match self {
            Self::Masonry(m) => m.total_height,
            Self::Justified(j) => j.total_height,
            Self::Square(g) => g.total_height,
        }
    }

    pub fn radius(&self) -> f32 {
        match self {
            Self::Masonry(m) => m.radius,
            Self::Justified(j) => j.radius,
            Self::Square(g) => g.radius,
        }
    }

    pub fn gap(&self) -> f32 {
        match self {
            Self::Masonry(m) => m.gap,
            Self::Justified(j) => j.gap,
            Self::Square(g) => g.gap,
        }
    }

    pub fn max_scroll(&self, viewport_h: f32) -> f32 {
        match self {
            Self::Masonry(m) => m.max_scroll(viewport_h),
            Self::Justified(j) => j.max_scroll(viewport_h),
            Self::Square(g) => g.max_scroll(viewport_h),
        }
    }

    pub fn visible_items(
        &self,
        scroll_y: f32,
        viewport_h: f32,
        overscan_rows: usize,
    ) -> Vec<usize> {
        match self {
            Self::Masonry(m) => m.visible_items(scroll_y, viewport_h, overscan_rows),
            Self::Justified(j) => j
                .visible_item_range(scroll_y, viewport_h, overscan_rows)
                .collect(),
            Self::Square(g) => g
                .visible_item_range(scroll_y, viewport_h, overscan_rows)
                .collect(),
        }
    }

    pub fn visible_item_range(
        &self,
        scroll_y: f32,
        viewport_h: f32,
        overscan_rows: usize,
    ) -> Range<usize> {
        match self {
            Self::Masonry(m) => {
                let vis = m.visible_items(scroll_y, viewport_h, overscan_rows);
                match (vis.first(), vis.last()) {
                    (Some(&first), Some(&last)) => first..(last + 1),
                    _ => 0..0,
                }
            }
            Self::Justified(j) => j.visible_item_range(scroll_y, viewport_h, overscan_rows),
            Self::Square(g) => g.visible_item_range(scroll_y, viewport_h, overscan_rows),
        }
    }

    pub fn item_rect(&self, index: usize) -> ItemRect {
        match self {
            Self::Masonry(m) => m.item_rect(index),
            Self::Justified(j) => j.item_rect(index),
            Self::Square(g) => g.item_rect(index),
        }
    }

    pub fn hit_test(&self, x: f32, y_in_content: f32) -> Option<usize> {
        match self {
            Self::Masonry(m) => m.hit_test(x, y_in_content),
            Self::Justified(j) => j.hit_test(x, y_in_content),
            Self::Square(g) => g.hit_test(x, y_in_content),
        }
    }

    pub fn items_in_rect(&self, min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> Vec<usize> {
        match self {
            Self::Masonry(m) => m.items_in_rect(min_x, min_y, max_x, max_y),
            Self::Justified(j) => j.items_in_rect(min_x, min_y, max_x, max_y),
            Self::Square(g) => g.items_in_rect(min_x, min_y, max_x, max_y),
        }
    }

    pub fn navigate(&self, current: usize, dir: GridNavDir, viewport_h: f32) -> usize {
        match self {
            Self::Masonry(m) => m.navigate(current, dir, viewport_h),
            Self::Justified(j) => j.navigate(current, dir, viewport_h),
            Self::Square(g) => g.navigate(current, dir, viewport_h),
        }
    }

    /// Computes a new vertical scroll offset after resizing thumbnails or the window so that
    /// `anchor_index` remains at the exact same viewport-relative Y coordinate (`anchor_screen_y`).
    pub fn anchor_scroll_after_resize(
        &self,
        anchor_index: usize,
        anchor_screen_y: f32,
        viewport_h: f32,
    ) -> f32 {
        let count = self.item_count();
        if count == 0 {
            return 0.0;
        }
        let rect = self.item_rect(anchor_index.min(count - 1));
        let desired = rect.center_y() - anchor_screen_y;
        desired.clamp(0.0, self.max_scroll(viewport_h))
    }

    /// Minimal scroll adjustment to ensure `index` is comfortably visible inside the viewport.
    pub fn scroll_for_index_visible(
        &self,
        index: usize,
        current_scroll: f32,
        viewport_h: f32,
        margin: f32,
    ) -> f32 {
        let count = self.item_count();
        if count == 0 {
            return 0.0;
        }
        let rect = self.item_rect(index.min(count - 1));
        let max_s = self.max_scroll(viewport_h);
        let top_limit = current_scroll + margin;
        let bottom_limit = current_scroll + viewport_h - margin;
        if rect.y < top_limit {
            (rect.y - margin).clamp(0.0, max_s)
        } else if rect.y + rect.h > bottom_limit {
            (rect.y + rect.h - viewport_h + margin).clamp(0.0, max_s)
        } else {
            current_scroll.clamp(0.0, max_s)
        }
    }

    /// Scrolls so `index` sits centered vertically inside the viewport (used when returning from Viewer).
    pub fn scroll_to_center_index(&self, index: usize, viewport_h: f32) -> f32 {
        let count = self.item_count();
        if count == 0 {
            return 0.0;
        }
        let rect = self.item_rect(index.min(count - 1));
        (rect.center_y() - viewport_h * 0.5).clamp(0.0, self.max_scroll(viewport_h))
    }

    /// Computes directional prefetch indices ahead and behind the current visible slice
    /// without wrapping past album ends.
    pub fn compute_prefetch_indices(
        &self,
        scroll_y: f32,
        viewport_h: f32,
        scroll_direction: isize,
        overscan_rows: usize,
    ) -> Vec<usize> {
        let count = self.item_count();
        if count == 0 {
            return Vec::new();
        }
        let vis = self.visible_item_range(scroll_y, viewport_h, overscan_rows);
        if vis.is_empty() {
            return Vec::new();
        }
        let screens_ahead = 3.0;
        let screens_behind = 1.0;
        let (forward_range, backward_range) = if scroll_direction >= 0 {
            let fwd_end = self
                .visible_item_range(scroll_y + viewport_h, viewport_h * screens_ahead, 1)
                .end;
            let bwd_start = self
                .visible_item_range(
                    (scroll_y - viewport_h * screens_behind).max(0.0),
                    viewport_h * screens_behind,
                    1,
                )
                .start;
            (vis.end..fwd_end.min(count), bwd_start..vis.start)
        } else {
            let fwd_start = self
                .visible_item_range(
                    (scroll_y - viewport_h * screens_ahead).max(0.0),
                    viewport_h * screens_ahead,
                    1,
                )
                .start;
            let bwd_end = self
                .visible_item_range(scroll_y + viewport_h, viewport_h * screens_behind, 1)
                .end;
            (fwd_start..vis.start, vis.end..bwd_end.min(count))
        };

        let mut out = Vec::with_capacity(
            (forward_range.len() + backward_range.len()).min(180),
        );
        if scroll_direction >= 0 {
            out.extend(forward_range.take(140));
            out.extend(backward_range.rev().take(40));
        } else {
            out.extend(forward_range.rev().take(140));
            out.extend(backward_range.take(40));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_clamping_snapping_and_stepping() {
        assert_eq!(clamp_thumb_size(12), 72);
        assert_eq!(clamp_thumb_size(999), 400);
        assert_eq!(snap_thumb_size_step(70.0), 72);
        assert_eq!(snap_thumb_size_step(155.0), 160);
        assert_eq!(snap_thumb_size_step(380.0), 400);
        assert_eq!(step_thumb_size(160, 1), 200);
        assert_eq!(step_thumb_size(160, -1), 128);
        assert_eq!(step_thumb_size(72, -3), 72);
        assert_eq!(step_thumb_size(400, 3), 400);

        for &s in &GALLERY_SIZE_STEPS {
            let t = thumb_size_to_slider_t(s as f32);
            let rt = slider_t_to_thumb_size(t);
            assert!((rt - s as f32).abs() < 0.05);
        }
    }

    #[test]
    fn thumb_tier_and_overscan_adaptation() {
        assert_eq!(select_thumb_tier(96.0, 1.0, false), 128);
        assert_eq!(select_thumb_tier(160.0, 1.25, false), 256);
        assert_eq!(select_thumb_tier(256.0, 1.5, false), 512);
        assert_eq!(select_thumb_tier(400.0, 2.0, false), 512);
        assert_eq!(select_thumb_tier(320.0, 2.0, true), 128);

        assert_eq!(dynamic_overscan_rows(0.0), 1);
        assert_eq!(dynamic_overscan_rows(500.0), 2);
        assert_eq!(dynamic_overscan_rows(1500.0), 3);
        assert_eq!(dynamic_overscan_rows(3500.0), 4);
    }

    #[test]
    fn square_grid_5000_items_virtualization_and_bounds() {
        let grid = SquareGridMetrics::compute(5_000, 1280.0, 160.0);
        assert!(grid.cols >= 6 && grid.cols <= 8);
        assert_eq!(grid.rows, 5_000usize.div_ceil(grid.cols));

        // Top of list: only a tiny bounded slice is materialized
        let top_vis = grid.visible_item_range(0.0, 720.0, 2);
        assert_eq!(top_vis.start, 0);
        assert!(top_vis.len() < 80, "expected bounded virtualization, got {}", top_vis.len());

        // Middle of list
        let mid_scroll = grid.max_scroll(720.0) * 0.5;
        let mid_vis = grid.visible_item_range(mid_scroll, 720.0, 2);
        assert!(mid_vis.start > 2000 && mid_vis.end < 3000);
        assert!(mid_vis.len() < 90);

        // Bottom of list
        let bot_vis = grid.visible_item_range(grid.max_scroll(720.0) + 500.0, 720.0, 2);
        assert_eq!(bot_vis.end, 5_000);
        assert!(bot_vis.len() < 80);

        // Hit-test exact center of first, middle, and last items
        for idx in [0, grid.cols, 2499, 4999] {
            let r = grid.item_rect(idx);
            assert_eq!(grid.hit_test(r.center_x(), r.center_y()), Some(idx));
        }
        // Gutter hit-test returns None
        let r0 = grid.item_rect(0);
        assert_eq!(grid.hit_test(r0.x + r0.w + grid.gap * 0.5, r0.center_y()), None);
    }

    #[test]
    fn anchor_scroll_keeps_target_photo_stationary_across_zoom_resize() {
        let old_layout = GalleryLayout::Square(SquareGridMetrics::compute(2_000, 1280.0, 128.0));
        let new_layout = GalleryLayout::Square(SquareGridMetrics::compute(2_000, 1280.0, 256.0));
        let old_scroll = 1800.0;
        let anchor_idx = 640;
        let anchor_screen_y = old_layout.item_rect(anchor_idx).center_y() - old_scroll;

        let new_scroll = new_layout.anchor_scroll_after_resize(anchor_idx, anchor_screen_y, 720.0);
        let new_screen_y = new_layout.item_rect(anchor_idx).center_y() - new_scroll;
        assert!(
            (new_screen_y - anchor_screen_y).abs() < 1.0,
            "anchor drifted: before={anchor_screen_y}, after={new_screen_y}"
        );
    }

    #[test]
    fn justified_layout_5000_items_preserves_ratios_and_virtualizes() {
        let ratios: Vec<f32> = (0..5_000)
            .map(|i| match i % 4 {
                0 => 1.5,
                1 => 0.67,
                2 => 1.77,
                _ => 1.0,
            })
            .collect();
        let justified = JustifiedLayout::compute(&ratios, 1280.0, 180.0);
        assert_eq!(justified.items.len(), 5_000);
        assert!(justified.rows.len() > 400);

        let mid_scroll = justified.max_scroll(720.0) * 0.5;
        let vis = justified.visible_item_range(mid_scroll, 720.0, 2);
        assert!(vis.len() > 10 && vis.len() < 100);

        // Hit-test & vertical navigation stay coherent
        let probe = vis.start + 3;
        let r = justified.item_rect(probe);
        assert_eq!(justified.hit_test(r.center_x(), r.center_y()), Some(probe));
        let down = justified.navigate(probe, GridNavDir::Down, 720.0);
        assert!(down > probe);
        let up = justified.navigate(down, GridNavDir::Up, 720.0);
        assert!(up < down);
    }

    #[test]
    fn marquee_selection_and_keyboard_navigation_handle_edges() {
        let grid = SquareGridMetrics::compute(25, 1000.0, 160.0);
        let r0 = grid.item_rect(0);
        let r1 = grid.item_rect(1);
        let picked = grid.items_in_rect(r0.x + 2.0, r0.y + 2.0, r1.x + 10.0, r1.y + 10.0);
        assert_eq!(picked, vec![0, 1]);

        assert_eq!(grid.navigate(0, GridNavDir::Left, 600.0), 0);
        assert_eq!(grid.navigate(0, GridNavDir::Up, 600.0), 0);
        assert_eq!(grid.navigate(24, GridNavDir::Right, 600.0), 24);
        assert_eq!(grid.navigate(24, GridNavDir::End, 600.0), 24);
        assert_eq!(grid.navigate(24, GridNavDir::Home, 600.0), 0);
    }

    #[test]
    fn masonry_layout_5000_items_preserves_original_aspect_ratios_and_balances_columns() {
        let ratios: Vec<f32> = (0..5_000)
            .map(|i| match i % 5 {
                0 => 1.5,   // 3:2 landscape
                1 => 0.667, // 2:3 portrait
                2 => 1.778, // 16:9 wide
                3 => 0.75,  // 3:4 portrait
                _ => 1.0,   // 1:1 square
            })
            .collect();
        let masonry = MasonryLayout::compute(&ratios, 1280.0, 200.0);
        assert_eq!(masonry.items.len(), 5_000);
        assert!(masonry.cols >= 5 && masonry.cols <= 7);

        // Every single photo keeps its true aspect ratio (zero 1:1 cropping!)
        for (i, &expected_ar) in ratios.iter().take(20).enumerate() {
            let r = masonry.item_rect(i);
            let actual_ar = r.w / r.h;
            assert!(
                (actual_ar - expected_ar).abs() < 0.02,
                "item {i}: expected ar={expected_ar}, got {actual_ar}"
            );
        }

        // Virtualized visible slice stays strictly bounded even at midpoint of 5,000 photos
        let mid_scroll = masonry.max_scroll(720.0) * 0.5;
        let vis = masonry.visible_items(mid_scroll, 720.0, 2);
        assert!(vis.len() > 10 && vis.len() < 90, "got {} visible items", vis.len());

        // Hit-test & 4-way navigation stay consistent across staggered columns
        let probe = vis[vis.len() / 2];
        let r = masonry.item_rect(probe);
        assert_eq!(masonry.hit_test(r.center_x(), r.center_y()), Some(probe));
        let down = masonry.navigate(probe, GridNavDir::Down, 720.0);
        assert!(masonry.item_rect(down).y > r.y);
        let up = masonry.navigate(down, GridNavDir::Up, 720.0);
        assert_eq!(up, probe);
    }
}
