//! Pure, unit-tested UI interaction primitives:
//! - Safe GPUI `RenderImage` texture retirement queue (prevents VRAM leaks & 2-Up/crossfade use-after-drop)
//! - Bounded thumbnail atlas
//! - 8px outbound drag threshold & zoom slider math
//! - UTF-8 / UTF-16 CJK IME text editing buffer (for GPUI `EntityInputHandler`)
//! - Modal shortcut guard, cursor-anchored zoom & pan bounds clamping, and responsive submenu flip-left layout.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

/// Queues retired `Arc<T>` GPU texture handles and only yields them for `window.drop_image`
/// once `Arc::strong_count == 1` (no other pane, crossfade, or cache holds a reference).
pub struct TextureRetirementQueue<T> {
    pending: Vec<Arc<T>>,
}

impl<T> Default for TextureRetirementQueue<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> TextureRetirementQueue<T> {
    pub fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    pub fn retire(&mut self, handle: Arc<T>) {
        let ptr = Arc::as_ptr(&handle);
        if self.pending.iter().any(|h| Arc::as_ptr(h) == ptr) {
            // Duplicate retirement of an already-tracked handle: drop this extra clone now
            // so the single tracked handle reaches strong_count == 1 cleanly.
            drop(handle);
            return;
        }
        self.pending.push(handle);
    }

    pub fn retire_opt(&mut self, handle: Option<Arc<T>>) {
        if let Some(h) = handle {
            self.retire(h);
        }
    }

    /// Returns all handles whose only remaining reference is this queue (`strong_count == 1`).
    pub fn drain_ready_to_drop(&mut self) -> Vec<Arc<T>> {
        let mut ready = Vec::new();
        let mut still_shared = Vec::new();
        for h in self.pending.drain(..) {
            if Arc::strong_count(&h) == 1 {
                ready.push(h);
            } else {
                still_shared.push(h);
            }
        }
        self.pending = still_shared;
        ready
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

/// Bounded LRU map of GPU thumbnail textures so large folders never exhaust texture atlas VRAM.
pub struct BoundedThumbAtlas<T> {
    entries: HashMap<PathBuf, Arc<T>>,
    order: VecDeque<PathBuf>,
    capacity: usize,
}

impl<T> BoundedThumbAtlas<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, path: &PathBuf) -> Option<&Arc<T>> {
        self.entries.get(path)
    }

    pub fn remove(&mut self, path: &PathBuf) -> Option<Arc<T>> {
        let handle = self.entries.remove(path)?;
        self.order.retain(|p| p != path);
        Some(handle)
    }

    /// Inserts a thumbnail texture and returns any replaced or LRU-evicted handle for safe GPU retirement.
    pub fn insert(&mut self, path: PathBuf, handle: Arc<T>) -> Option<Arc<T>> {
        let mut evicted = self.entries.insert(path.clone(), handle);
        if evicted.is_some() {
            self.order.retain(|p| p != &path);
        }
        self.order.push_back(path);

        if self.entries.len() > self.capacity
            && let Some(oldest) = self.order.pop_front()
            && let Some(old_handle) = self.entries.remove(&oldest)
        {
            evicted = Some(old_handle);
        }
        evicted
    }

    pub fn clear(&mut self) -> Vec<Arc<T>> {
        self.order.clear();
        self.entries.drain().map(|(_, v)| v).collect()
    }
}

/// Enforces the spec's `>= 8px` pointer travel threshold before launching Windows OLE drag-out copy.
pub fn exceeds_drag_threshold(origin: (f32, f32), current: (f32, f32)) -> bool {
    let dx = current.0 - origin.0;
    let dy = current.1 - origin.1;
    (dx * dx + dy * dy).sqrt() >= 8.0
}

pub fn zoom_to_slider_t(zoom: f32) -> f32 {
    let clamped = zoom.clamp(0.05, 4.0);
    ((clamped.ln() - 0.05f32.ln()) / (4.0f32.ln() - 0.05f32.ln())).clamp(0.0, 1.0)
}

pub fn slider_x_to_zoom(pointer_x: f32, track_left: f32, track_width: f32) -> f32 {
    let w = track_width.max(1.0);
    let local = ((pointer_x - track_left) / w).clamp(0.0, 1.0);
    (0.05f32.ln() + local * (4.0f32.ln() - 0.05f32.ln())).exp()
}

/// Maps a pointer X coordinate over the painted video timeline track (`[track_left, track_left + track_width]`)
/// onto a clamped millisecond timestamp in `0..=duration_ms`.
pub fn video_track_x_to_timestamp_ms(
    pointer_x: f32,
    track_left: f32,
    track_width: f32,
    duration_ms: u64,
) -> u64 {
    if duration_ms == 0 {
        return 0;
    }
    let w = track_width.max(1.0);
    let ratio = ((pointer_x - track_left) / w).clamp(0.0, 1.0);
    ((duration_ms as f64) * (ratio as f64)).round() as u64
}

/// Returns true when an open Settings or First-Run modal must swallow canvas shortcuts (allowing only Escape).
pub fn should_block_canvas_shortcut(
    settings_open: bool,
    first_run_open: bool,
    key: &str,
) -> bool {
    (settings_open || first_run_open) && key != "escape"
}

/// Adjusts `(pan_x, pan_y)` when zooming from `old_zoom` to `new_zoom` so the image pixel under
/// `cursor_from_center` stays anchored under the mouse pointer.
pub fn compute_cursor_zoom_pan(
    pan: (f32, f32),
    cursor_from_center: (f32, f32),
    old_zoom: f32,
    new_zoom: f32,
) -> (f32, f32) {
    let ratio = new_zoom / old_zoom.max(0.001);
    let nx = pan.0 * ratio + cursor_from_center.0 * (1.0 - ratio);
    let ny = pan.1 * ratio + cursor_from_center.1 * (1.0 - ratio);
    (nx, ny)
}

/// Clamps pan offset so a zoomed image stays smoothly within viewport bounds.
pub fn clamp_pan_offset(
    pan: (f32, f32),
    disp_size: (f32, f32),
    viewport_size: (f32, f32),
) -> (f32, f32) {
    let max_x = ((disp_size.0 - viewport_size.0) * 0.5).max(0.0);
    let max_y = ((disp_size.1 - viewport_size.1) * 0.5).max(0.0);
    (pan.0.clamp(-max_x, max_x), pan.1.clamp(-max_y, max_y))
}

/// Industry-standard geometric wheel zoom factor per physical mouse-wheel detent (`1.25x`),
/// matching ImageGlass / qView / JPEGView / Lightroom / Windows Photos ergonomics.
pub const WHEEL_ZOOM_BASE: f32 = 1.25;
pub const MAX_ZOOM_FACTOR: f32 = 16.0;

/// Normalizes a scroll wheel / touchpad delta into detent notches:
/// - Windows discrete wheel emits `Lines(±3.0)` per physical notch (`SPI_GETWHEELSCROLLLINES = 3`),
///   while Precision Touchpads emit small fractional `Lines` or `Pixels`.
pub fn normalize_wheel_lines_to_notches(lines_y: f32) -> f32 {
    (lines_y / 3.0).clamp(-3.0, 3.0)
}

pub fn normalize_wheel_pixels_to_notches(pixels_y: f32) -> f32 {
    (pixels_y / 100.0).clamp(-3.0, 3.0)
}

/// Computes the next target zoom factor from `old_target` (never the lagging animated value!)
/// using continuous exponential scaling `1.25^notches`, with a clean magnetic snap onto
/// `fit_zoom` when zooming out from above fit.
/// Returns `(new_target_zoom, snap_to_fit)`.
pub fn compute_wheel_zoom_target(
    old_target: f32,
    fit_zoom: f32,
    notches: f32,
    min_zoom: f32,
    max_zoom: f32,
) -> (f32, bool) {
    let factor = WHEEL_ZOOM_BASE.powf(notches);
    let raw = (old_target * factor).clamp(min_zoom, max_zoom);
    // Magnetic snap to exact Fit-to-Window when zooming OUT across fit from above
    if notches < 0.0
        && old_target > fit_zoom * 1.02
        && raw <= fit_zoom * 1.04
        && raw >= fit_zoom * 0.72
    {
        return (fit_zoom, true);
    }
    (raw, false)
}

/// Computes strict 1:1 cursor-locked pan position clamped to viewport bounds,
/// and returns an adjusted `(drag_origin, drag_pan_start)` so reversing direction
/// after hitting an image edge responds immediately with zero dead-zone.
pub fn compute_clamped_pan_drag(
    pointer: (f32, f32),
    drag_origin: (f32, f32),
    drag_pan_start: (f32, f32),
    disp_size: (f32, f32),
    viewport_size: (f32, f32),
) -> ((f32, f32), (f32, f32), (f32, f32)) {
    let raw = (
        drag_pan_start.0 + (pointer.0 - drag_origin.0),
        drag_pan_start.1 + (pointer.1 - drag_origin.1),
    );
    let clamped = clamp_pan_offset(raw, disp_size, viewport_size);
    let mut new_origin = drag_origin;
    let mut new_start = drag_pan_start;
    if (clamped.0 - raw.0).abs() > 0.01 {
        new_origin.0 = pointer.0;
        new_start.0 = clamped.0;
    }
    if (clamped.1 - raw.1).abs() > 0.01 {
        new_origin.1 = pointer.1;
        new_start.1 = clamped.1;
    }
    (clamped, new_origin, new_start)
}

/// Computes clamped primary menu X anchor and whether the secondary submenu must flip to the left side.
pub fn compute_submenu_layout(
    desired_x: f32,
    primary_w: f32,
    submenu_w: f32,
    viewport_w: f32,
) -> (f32, bool) {
    let primary_x = desired_x
        .min((viewport_w - primary_w - 8.0).max(8.0))
        .max(8.0);
    let flip_left = primary_x + primary_w + 6.0 + submenu_w > viewport_w - 8.0;
    (primary_x, flip_left)
}

/// UTF-8 + UTF-16 CJK/IME-aware text buffer backing the F2 Rename modal and GPUI `EntityInputHandler`.
#[derive(Clone, Debug, Default)]
pub struct RenameTextBuffer {
    text: String,
    cursor_byte: usize,
    marked_byte_range: Option<Range<usize>>,
}

impl RenameTextBuffer {
    pub fn new(initial: impl Into<String>) -> Self {
        let text = initial.into();
        let cursor_byte = text.len();
        Self {
            text,
            cursor_byte,
            marked_byte_range: None,
        }
    }

    pub fn set_text(&mut self, initial: impl Into<String>) {
        self.text = initial.into();
        self.cursor_byte = self.text.len();
        self.marked_byte_range = None;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor_byte(&self) -> usize {
        self.cursor_byte.min(self.text.len())
    }

    pub fn utf16_len(&self) -> usize {
        self.text.encode_utf16().count()
    }

    pub fn byte_to_utf16(&self, byte_idx: usize) -> usize {
        let clamped = self.clamp_char_boundary(byte_idx);
        self.text[..clamped].encode_utf16().count()
    }

    pub fn utf16_to_byte(&self, utf16_idx: usize) -> usize {
        let mut units = 0usize;
        for (byte_i, ch) in self.text.char_indices() {
            if units >= utf16_idx {
                return byte_i;
            }
            units += ch.len_utf16();
        }
        self.text.len()
    }

    fn clamp_char_boundary(&self, byte_idx: usize) -> usize {
        let mut i = byte_idx.min(self.text.len());
        while i > 0 && !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    pub fn selected_utf16_range(&self) -> Range<usize> {
        let pos = self.byte_to_utf16(self.cursor_byte);
        pos..pos
    }

    pub fn set_selected_utf16_range(&mut self, range_utf16: Range<usize>) {
        self.cursor_byte = self.utf16_to_byte(range_utf16.end);
    }

    pub fn marked_utf16_range(&self) -> Option<Range<usize>> {
        self.marked_byte_range
            .as_ref()
            .map(|r| self.byte_to_utf16(r.start)..self.byte_to_utf16(r.end))
    }

    pub fn unmark(&mut self) {
        self.marked_byte_range = None;
    }

    pub fn text_for_utf16_range(&self, range_utf16: Range<usize>) -> (String, Range<usize>) {
        let start_b = self.utf16_to_byte(range_utf16.start);
        let end_b = self.utf16_to_byte(range_utf16.end).max(start_b);
        let adj = self.byte_to_utf16(start_b)..self.byte_to_utf16(end_b);
        (self.text[start_b..end_b].to_owned(), adj)
    }

    pub fn replace_text_utf16(&mut self, range_utf16: Option<Range<usize>>, new_text: &str) {
        let clean: String = new_text.chars().filter(|c| !c.is_control()).collect();
        let replace_bytes = if let Some(r) = range_utf16 {
            let s = self.utf16_to_byte(r.start);
            let e = self.utf16_to_byte(r.end).max(s);
            s..e
        } else if let Some(marked) = self.marked_byte_range.take() {
            let s = self.clamp_char_boundary(marked.start);
            let e = self.clamp_char_boundary(marked.end).max(s);
            s..e
        } else {
            let c = self.cursor_byte();
            c..c
        };
        self.marked_byte_range = None;
        self.text.replace_range(replace_bytes.clone(), &clean);
        self.cursor_byte = replace_bytes.start + clean.len();
    }

    pub fn replace_and_mark_utf16(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_utf16: Option<Range<usize>>,
    ) {
        let replace_bytes = if let Some(r) = range_utf16 {
            let s = self.utf16_to_byte(r.start);
            let e = self.utf16_to_byte(r.end).max(s);
            s..e
        } else if let Some(marked) = self.marked_byte_range.take() {
            let s = self.clamp_char_boundary(marked.start);
            let e = self.clamp_char_boundary(marked.end).max(s);
            s..e
        } else {
            let c = self.cursor_byte();
            c..c
        };

        self.text.replace_range(replace_bytes.clone(), new_text);
        let mark_start = replace_bytes.start;
        let mark_end = mark_start + new_text.len();
        if new_text.is_empty() {
            self.marked_byte_range = None;
            self.cursor_byte = mark_start;
        } else {
            self.marked_byte_range = Some(mark_start..mark_end);
            if let Some(sel) = new_selected_utf16 {
                let mark_start_u16 = self.byte_to_utf16(mark_start);
                self.cursor_byte = self.utf16_to_byte(mark_start_u16 + sel.end);
            } else {
                self.cursor_byte = mark_end;
            }
        }
    }

    pub fn insert_str(&mut self, s: &str) {
        self.replace_text_utf16(None, s);
    }

    pub fn move_left(&mut self) {
        let c = self.cursor_byte();
        if let Some((prev_i, _)) = self.text[..c].char_indices().next_back() {
            self.cursor_byte = prev_i;
        }
    }

    pub fn move_right(&mut self) {
        let c = self.cursor_byte();
        if let Some(ch) = self.text[c..].chars().next() {
            self.cursor_byte = c + ch.len_utf8();
        }
    }

    pub fn move_home(&mut self) {
        self.cursor_byte = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor_byte = self.text.len();
    }

    pub fn backspace(&mut self) {
        self.marked_byte_range = None;
        let c = self.cursor_byte();
        if let Some((prev_i, _)) = self.text[..c].char_indices().next_back() {
            self.text.replace_range(prev_i..c, "");
            self.cursor_byte = prev_i;
        }
    }

    pub fn delete_forward(&mut self) {
        self.marked_byte_range = None;
        let c = self.cursor_byte();
        if let Some(ch) = self.text[c..].chars().next() {
            self.text.replace_range(c..c + ch.len_utf8(), "");
        }
    }

    /// Formats the text with a visible caret (`|`) at the current cursor byte position for display.
    pub fn display_with_caret(&self) -> String {
        let c = self.cursor_byte();
        format!("{}|{}", &self.text[..c], &self.text[c..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_timeline_maps_dynamic_track_bounds_to_clamped_timestamp() {
        // Track starts at x = 96.0 with width = 800.0 (not hardcoded 18.0..canvas_w-18.0!)
        assert_eq!(video_track_x_to_timestamp_ms(96.0, 96.0, 800.0, 17_000), 0);
        assert_eq!(video_track_x_to_timestamp_ms(496.0, 96.0, 800.0, 17_000), 8_500);
        assert_eq!(video_track_x_to_timestamp_ms(896.0, 96.0, 800.0, 17_000), 17_000);
        // Out-of-bounds clicks clamp cleanly
        assert_eq!(video_track_x_to_timestamp_ms(12.0, 96.0, 800.0, 17_000), 0);
        assert_eq!(video_track_x_to_timestamp_ms(1200.0, 96.0, 800.0, 17_000), 17_000);
        assert_eq!(video_track_x_to_timestamp_ms(400.0, 96.0, 800.0, 0), 0);
    }
}
