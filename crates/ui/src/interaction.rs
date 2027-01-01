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
use std::time::{Duration, Instant};

use crate::motion::ZoomPanLink;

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

/// Byte-budgeted GPU thumbnail texture atlas storing `(tier, handle)` per file path.
/// Automatically evicts LRU textures and returns them for safe `window.drop_image` retirement
/// so multi-thousand-photo galleries with 512px cards never exhaust GPU VRAM.
pub struct TieredThumbAtlas<T> {
    entries: HashMap<PathBuf, (u32, Arc<T>, usize)>,
    order: VecDeque<PathBuf>,
    used_bytes: usize,
    budget_bytes: usize,
}

impl<T> TieredThumbAtlas<T> {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            used_bytes: 0,
            budget_bytes: budget_bytes.max(1024 * 1024),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn get(&self, path: &PathBuf) -> Option<(u32, &Arc<T>)> {
        self.entries.get(path).map(|(tier, handle, _)| (*tier, handle))
    }

    pub fn remove(&mut self, path: &PathBuf) -> Option<Arc<T>> {
        let (_, handle, bytes) = self.entries.remove(path)?;
        self.used_bytes = self.used_bytes.saturating_sub(bytes);
        self.order.retain(|p| p != path);
        Some(handle)
    }

    /// Inserts or upgrades a path's GPU texture handle and returns any replaced/evicted handles.
    pub fn insert(&mut self, path: PathBuf, tier: u32, handle: Arc<T>, bytes: usize) -> Vec<Arc<T>> {
        let bytes = bytes.max(4096);
        let mut evicted = Vec::new();
        if let Some((_, old_handle, old_bytes)) =
            self.entries.insert(path.clone(), (tier, handle, bytes))
        {
            self.used_bytes = self.used_bytes.saturating_sub(old_bytes);
            self.order.retain(|p| p != &path);
            evicted.push(old_handle);
        }
        self.used_bytes = self.used_bytes.saturating_add(bytes);
        self.order.push_back(path);

        while self.used_bytes > self.budget_bytes && self.entries.len() > 1 {
            if let Some(oldest) = self.order.pop_front() {
                if let Some((_, old_handle, old_bytes)) = self.entries.remove(&oldest) {
                    self.used_bytes = self.used_bytes.saturating_sub(old_bytes);
                    evicted.push(old_handle);
                }
            } else {
                break;
            }
        }
        evicted
    }

    pub fn clear(&mut self) -> Vec<Arc<T>> {
        self.order.clear();
        self.used_bytes = 0;
        self.entries.drain().map(|(_, (_, h, _))| h).collect()
    }
}

/// Enforces the spec's `>= 8px` pointer travel threshold before launching Windows OLE drag-out copy.
pub fn exceeds_drag_threshold(origin: (f32, f32), current: (f32, f32)) -> bool {
    let dx = current.0 - origin.0;
    let dy = current.1 - origin.1;
    (dx * dx + dy * dy).sqrt() >= 8.0
}

/// Minimum logical-pixel travel before a zoomed left-press engages panning, preventing
/// natural 2–3px hand tremor during Click 1 of a double-click from shoving the photo.
pub const PAN_DRAG_THRESHOLD_PX: f32 = 4.0;

pub fn exceeds_pan_drag_threshold(origin: (f32, f32), current: (f32, f32)) -> bool {
    let dx = current.0 - origin.0;
    let dy = current.1 - origin.1;
    (dx * dx + dy * dy).sqrt() >= PAN_DRAG_THRESHOLD_PX
}

/// Minimum horizontal travel before clicking the zoom slider track switches from smooth
/// click-glide into immediate 1:1 thumb tracking (prevents 2px click tremor from teleporting).
pub const SLIDER_DRAG_THRESHOLD_PX: f32 = 4.0;

pub fn exceeds_slider_drag_threshold(origin_x: f32, current_x: f32) -> bool {
    (current_x - origin_x).abs() >= SLIDER_DRAG_THRESHOLD_PX
}

/// Minimum drag travel & release velocity required to launch post-release flick inertia,
/// so micro-jitter clicks never flick the photo right before Click 2 of a double-click.
pub const FLICK_MIN_TRAVEL_PX: f32 = 12.0;
pub const FLICK_MIN_SPEED_PX: f32 = 140.0;

pub fn should_launch_pan_inertia(
    pan_engaged: bool,
    total_travel_px: f32,
    speed_px_per_sec: f32,
    recent_motion: bool,
    over_both_axes: bool,
) -> bool {
    pan_engaged
        && recent_motion
        && !over_both_axes
        && total_travel_px >= FLICK_MIN_TRAVEL_PX
        && speed_px_per_sec > FLICK_MIN_SPEED_PX
}

/// Computes the smart zoom-in target when double-clicking a photo at Fit-to-Window:
/// - Large high-res camera photos (`fit <= 50%`, e.g. 4K–100MP) zoom straight to crisp `100%` (1:1 pixels).
/// - Standard/1080p/small photos (`fit > 50%`) zoom to `200%–220%` so double-click ALWAYS
///   delivers a clear, unmistakable >=2x magnification instead of a tiny 69%->100% bump or 100%->100% no-op!
pub fn compute_double_click_zoom(fit_zoom: f32) -> f32 {
    let fit = fit_zoom.clamp(0.05, 1.0);
    if fit <= 0.50 {
        1.0
    } else {
        (fit * 2.2).clamp(2.0, 4.0)
    }
}

#[derive(Clone, Copy, Debug)]
struct ClickRecord {
    down_at: Instant,
    up_at: Option<Instant>,
    pos: (f32, f32),
}

/// Reliable Windows/High-DPI double-click detector that replaces GPUI's `ClickState`:
/// - Tolerates natural hand/touchpad jitter up to `14` logical px (vs Win32 `SM_CXDOUBLECLK = 4`
///   physical px = `2.67` logical px at 150% DPI!).
/// - Immediately resets after firing so back-to-back double-clicks (zoom in -> immediately zoom out)
///   NEVER get locked out by runaway `click_count = 3, 4, 5, 6`.
/// - Measures both down-to-down (`<= 500ms`) and up-to-down (`<= 400ms`) so slightly relaxed
///   first clicks still trigger reliably, while real drags (`> 14px`) cancel the pending click.
#[derive(Clone, Debug, Default)]
pub struct DoubleClickTracker {
    last_click: Option<ClickRecord>,
}

impl DoubleClickTracker {
    pub const MAX_DOWN_TO_DOWN: Duration = Duration::from_millis(500);
    pub const MAX_UP_TO_DOWN: Duration = Duration::from_millis(400);
    pub const MAX_DIST_LOGICAL: f32 = 14.0;

    pub fn new() -> Self {
        Self { last_click: None }
    }

    pub fn on_mouse_down(&mut self, now: Instant, pos: (f32, f32)) -> bool {
        if let Some(prev) = self.last_click {
            let dx = pos.0 - prev.pos.0;
            let dy = pos.1 - prev.pos.1;
            let within_dist = (dx * dx + dy * dy).sqrt() <= Self::MAX_DIST_LOGICAL;
            let within_down = now.saturating_duration_since(prev.down_at) <= Self::MAX_DOWN_TO_DOWN;
            let within_up = prev
                .up_at
                .is_some_and(|u| now.saturating_duration_since(u) <= Self::MAX_UP_TO_DOWN);
            if within_dist && (within_down || within_up) {
                self.last_click = None;
                return true;
            }
        }
        self.last_click = Some(ClickRecord {
            down_at: now,
            up_at: None,
            pos,
        });
        false
    }

    pub fn on_mouse_move(&mut self, pos: (f32, f32)) {
        if let Some(prev) = self.last_click
            && prev.up_at.is_none()
        {
            let dx = pos.0 - prev.pos.0;
            let dy = pos.1 - prev.pos.1;
            if (dx * dx + dy * dy).sqrt() > Self::MAX_DIST_LOGICAL {
                self.last_click = None;
            }
        }
    }

    pub fn on_mouse_up(&mut self, now: Instant) {
        if let Some(prev) = &mut self.last_click
            && prev.up_at.is_none()
        {
            prev.up_at = Some(now);
        }
    }

    pub fn reset(&mut self) {
        self.last_click = None;
    }
}

pub const SLIDER_MIN_ZOOM: f32 = 0.05;
pub const SLIDER_MAX_ZOOM: f32 = MAX_ZOOM_FACTOR;

pub fn zoom_to_slider_t(zoom: f32) -> f32 {
    let clamped = zoom.clamp(SLIDER_MIN_ZOOM, SLIDER_MAX_ZOOM);
    ((clamped.ln() - SLIDER_MIN_ZOOM.ln()) / (SLIDER_MAX_ZOOM.ln() - SLIDER_MIN_ZOOM.ln()))
        .clamp(0.0, 1.0)
}

pub fn slider_x_to_zoom(pointer_x: f32, track_left: f32, track_width: f32) -> f32 {
    let w = track_width.max(1.0);
    let local = ((pointer_x - track_left) / w).clamp(0.0, 1.0);
    (SLIDER_MIN_ZOOM.ln() + local * (SLIDER_MAX_ZOOM.ln() - SLIDER_MIN_ZOOM.ln())).exp()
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

/// Returns true when an open modal or popup menu must swallow canvas shortcuts (allowing only Escape).
pub fn should_block_canvas_shortcut(
    settings_open: bool,
    first_run_open: bool,
    key: &str,
) -> bool {
    (settings_open || first_run_open) && key != "escape"
}

/// Extended guard that also swallows canvas shortcuts while Delete Confirm modal or any popup menu is open.
pub fn should_block_canvas_shortcut_any(
    settings_open: bool,
    first_run_open: bool,
    delete_confirm_open: bool,
    menu_open: bool,
    key: &str,
) -> bool {
    (settings_open || first_run_open || delete_confirm_open || menu_open) && key != "escape"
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

/// Computes the exact `(pan_x, pan_y)` for a single animation frame of a `ZoomPanLink`:
/// - While animating (`zoom_moving == true`), evaluates `link.pan_for_zoom(zoom)` WITHOUT
///   mid-flight viewport clamping. Because both endpoints are already valid and both pan and
///   edge positions are affine in `zoom`, every pixel and edge glides in a strictly monotonic
///   straight line with zero letterbox-boundary whiplash ("弹一下/抽一下").
/// - Once settled (`zoom_moving == false`), clamps `link.target_pan` safely against the live
///   viewport in case the window resized mid-animation.
pub fn compute_zoom_pan_for_frame(
    link: ZoomPanLink,
    zoom: f32,
    zoom_moving: bool,
    disp_size: (f32, f32),
    viewport_size: (f32, f32),
) -> (f32, f32) {
    if zoom_moving {
        link.pan_for_zoom(zoom)
    } else {
        clamp_pan_offset(link.target_pan, disp_size, viewport_size)
    }
}

/// Computes the target zoom factor for +/- toolbar buttons & keyboard +/- shortcuts (`1.25x` step),
/// magnetically snapping cleanly back into Fit-to-Window mode when zooming out onto/across Fit.
/// Returns `(new_target_zoom, snap_to_fit)`.
pub fn compute_button_zoom_step(
    old_target: f32,
    fit_zoom: f32,
    zoom_in: bool,
    min_zoom: f32,
    max_zoom: f32,
) -> (f32, bool) {
    let factor = if zoom_in { 1.25 } else { 1.0 / 1.25 };
    let raw = (old_target * factor).clamp(min_zoom, max_zoom);
    if !zoom_in
        && old_target > fit_zoom * 1.02
        && raw <= fit_zoom * 1.04
        && raw >= fit_zoom * 0.72
    {
        return (fit_zoom, true);
    }
    (raw, false)
}

/// Fine multiplicative wheel zoom factor per physical mouse-wheel detent (`1.12x`),
/// tuned directly from live Windows 11 Photos (`1.10x`) measurement for smooth precision control.
pub const WHEEL_ZOOM_BASE: f32 = 1.12;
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

/// Applies soft rubber-band resistance past an axis boundary (Apple Photos / macOS feel).
pub fn rubber_band_axis(raw: f32, limit: f32, max_overscroll: f32) -> f32 {
    if raw >= -limit && raw <= limit {
        return raw;
    }
    let edge = raw.clamp(-limit, limit);
    let over = raw - edge;
    let resisted = over * 0.28 / (1.0 + over.abs() / 180.0);
    edge + resisted.clamp(-max_overscroll, max_overscroll)
}

/// Computes 1:1 cursor-locked pan position inside image bounds with gentle rubber-band
/// resistance when pulled slightly past an edge (smoothly rebounds on release).
pub fn compute_rubber_band_pan_drag(
    pointer: (f32, f32),
    drag_origin: (f32, f32),
    drag_pan_start: (f32, f32),
    disp_size: (f32, f32),
    viewport_size: (f32, f32),
) -> (f32, f32) {
    let raw_x = drag_pan_start.0 + (pointer.0 - drag_origin.0);
    let raw_y = drag_pan_start.1 + (pointer.1 - drag_origin.1);
    let max_x = ((disp_size.0 - viewport_size.0) * 0.5).max(0.0);
    let max_y = ((disp_size.1 - viewport_size.1) * 0.5).max(0.0);
    (
        rubber_band_axis(raw_x, max_x, 88.0),
        rubber_band_axis(raw_y, max_y, 88.0),
    )
}

/// Advances smooth exponential flick inertia after releasing a zoomed canvas pan or filmstrip drag.
/// Returns `(next_pos, next_velocity, still_moving)`.
pub fn step_inertial_coast(
    pos: f32,
    velocity: f32,
    min_bound: f32,
    max_bound: f32,
    dt: f32,
    friction: f32,
) -> (f32, f32, bool) {
    if dt <= 0.0 {
        return (
            pos.clamp(min_bound, max_bound),
            velocity,
            velocity.abs() >= 8.0,
        );
    }
    let f = friction.max(0.001);
    let decay = (-dt * f).exp();
    // Exact analytical integral of v(t) = v0 * exp(-f * t) over [0, dt]:
    // 100% frame-rate independent across 60Hz, 120Hz, 144Hz, and 240Hz displays.
    let disp = velocity * (1.0 - decay) / f;
    let next_vel = velocity * decay;
    let raw = pos + disp;
    if raw < min_bound {
        return (min_bound, 0.0, false);
    }
    if raw > max_bound {
        return (max_bound, 0.0, false);
    }
    if next_vel.abs() < 8.0 {
        return (raw, 0.0, false);
    }
    (raw, next_vel, true)
}

// ============================================================================
// Virtualized Draggable Floating Filmstrip Geometry & Gesture Disambiguation
// ============================================================================

pub const FILMSTRIP_TILE_W: f32 = 92.0;
pub const FILMSTRIP_TILE_H: f32 = 64.0;
pub const FILMSTRIP_TILE_GAP: f32 = 6.0;
pub const FILMSTRIP_PITCH: f32 = FILMSTRIP_TILE_W + FILMSTRIP_TILE_GAP;
pub const FILMSTRIP_PAD_X: f32 = 14.0;

pub fn filmstrip_content_width(total: usize) -> f32 {
    if total == 0 {
        return 0.0;
    }
    FILMSTRIP_PAD_X * 2.0 + total as f32 * FILMSTRIP_TILE_W
        + (total.saturating_sub(1)) as f32 * FILMSTRIP_TILE_GAP
}

pub fn filmstrip_max_scroll(total: usize, viewport_w: f32) -> f32 {
    (filmstrip_content_width(total) - viewport_w.max(1.0)).max(0.0)
}

pub fn filmstrip_center_scroll_for(index: usize, total: usize, viewport_w: f32) -> f32 {
    if total == 0 {
        return 0.0;
    }
    let idx = index.min(total - 1);
    let tile_center = FILMSTRIP_PAD_X + idx as f32 * FILMSTRIP_PITCH + FILMSTRIP_TILE_W * 0.5;
    let desired = tile_center - viewport_w * 0.5;
    desired.clamp(0.0, filmstrip_max_scroll(total, viewport_w))
}

/// Computes the exact virtualized `[start..end)` thumbnail slice visible in the filmstrip viewport
/// (plus `overscan` tiles on each side so dragging reveals cached thumbnails without popping).
pub fn compute_filmstrip_visible_range(
    scroll_px: f32,
    viewport_w: f32,
    total: usize,
    overscan: usize,
) -> Range<usize> {
    if total == 0 {
        return 0..0;
    }
    let clamped_scroll = scroll_px.clamp(0.0, filmstrip_max_scroll(total, viewport_w));
    let first_vis = ((clamped_scroll - FILMSTRIP_PAD_X) / FILMSTRIP_PITCH)
        .floor()
        .max(0.0) as usize;
    let last_vis = (((clamped_scroll + viewport_w.max(1.0) - FILMSTRIP_PAD_X) / FILMSTRIP_PITCH)
        .ceil()
        .max(0.0) as usize)
        .min(total);
    let start = first_vis.saturating_sub(overscan).min(total);
    let end = (last_vis + overscan).min(total);
    start..end
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilmstripDragIntent {
    Undecided,
    PanStrip,
    DragOutFile,
}

/// Disambiguates dragging inside the floating filmstrip:
/// - Horizontal left/right drag (`|dx| >= 6px`) smoothly pans/scrolls the thumbnail strip.
/// - Pulling a thumbnail strongly UPWARD out of the strip (`dy <= -22px` and vertical dominates,
///   or moving above `strip_top_y - 6px`) cleanly initiates native Windows OLE file drag-out copy!
pub fn classify_filmstrip_drag(
    origin: (f32, f32),
    current: (f32, f32),
    strip_top_y: f32,
) -> FilmstripDragIntent {
    let dx = current.0 - origin.0;
    let dy = current.1 - origin.1;
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < 6.0 {
        return FilmstripDragIntent::Undecided;
    }
    if (dy <= -20.0 && dy.abs() > dx.abs() * 1.25) || (dy <= -10.0 && current.1 < strip_top_y - 4.0) {
        FilmstripDragIntent::DragOutFile
    } else if dx.abs() >= 6.0 || dist >= 10.0 {
        FilmstripDragIntent::PanStrip
    } else {
        FilmstripDragIntent::Undecided
    }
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

/// UTF-8 + UTF-16 CJK/IME-aware text buffer backing the F2 Rename modal and GPUI `EntityInputHandler`,
/// with full text selection (auto-select-all on open, Ctrl+A, Shift+Arrows, replace-on-type).
#[derive(Clone, Debug, Default)]
pub struct RenameTextBuffer {
    text: String,
    cursor_byte: usize,
    selection_anchor: Option<usize>,
    marked_byte_range: Option<Range<usize>>,
}

impl RenameTextBuffer {
    pub fn new(initial: impl Into<String>) -> Self {
        let text = initial.into();
        let cursor_byte = text.len();
        Self {
            text,
            cursor_byte,
            selection_anchor: None,
            marked_byte_range: None,
        }
    }

    pub fn set_text(&mut self, initial: impl Into<String>) {
        self.text = initial.into();
        self.cursor_byte = self.text.len();
        self.selection_anchor = None;
        self.marked_byte_range = None;
    }

    /// Replaces the text and immediately selects all characters (standard Windows F2 rename UX).
    pub fn set_text_selected_all(&mut self, initial: impl Into<String>) {
        self.text = initial.into();
        self.cursor_byte = self.text.len();
        self.selection_anchor = (!self.text.is_empty()).then_some(0);
        self.marked_byte_range = None;
    }

    pub fn select_all(&mut self) {
        self.marked_byte_range = None;
        self.cursor_byte = self.text.len();
        self.selection_anchor = (!self.text.is_empty()).then_some(0);
    }

    pub fn clear_selection(&mut self) {
        self.selection_anchor = None;
    }

    pub fn selected_byte_range(&self) -> Range<usize> {
        let c = self.cursor_byte();
        if let Some(anchor) = self.selection_anchor {
            let a = self.clamp_char_boundary(anchor);
            if a != c {
                return a.min(c)..a.max(c);
            }
        }
        c..c
    }

    pub fn has_selection(&self) -> bool {
        let r = self.selected_byte_range();
        r.start < r.end
    }

    pub fn selected_text(&self) -> &str {
        let r = self.selected_byte_range();
        &self.text[r]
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
        let r = self.selected_byte_range();
        self.byte_to_utf16(r.start)..self.byte_to_utf16(r.end)
    }

    pub fn set_selected_utf16_range(&mut self, range_utf16: Range<usize>) {
        let s = self.utf16_to_byte(range_utf16.start);
        let e = self.utf16_to_byte(range_utf16.end);
        self.cursor_byte = e;
        self.selection_anchor = (s != e).then_some(s);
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
            self.selected_byte_range()
        };
        self.marked_byte_range = None;
        self.selection_anchor = None;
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
            self.selected_byte_range()
        };
        self.selection_anchor = None;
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
        self.move_left_ext(false);
    }

    pub fn move_left_ext(&mut self, extend_selection: bool) {
        if !extend_selection && self.has_selection() {
            let r = self.selected_byte_range();
            self.cursor_byte = r.start;
            self.selection_anchor = None;
            return;
        }
        if extend_selection && self.selection_anchor.is_none() {
            self.selection_anchor = Some(self.cursor_byte());
        }
        let c = self.cursor_byte();
        if let Some((prev_i, _)) = self.text[..c].char_indices().next_back() {
            self.cursor_byte = prev_i;
        }
        if !extend_selection {
            self.selection_anchor = None;
        }
    }

    pub fn move_right(&mut self) {
        self.move_right_ext(false);
    }

    pub fn move_right_ext(&mut self, extend_selection: bool) {
        if !extend_selection && self.has_selection() {
            let r = self.selected_byte_range();
            self.cursor_byte = r.end;
            self.selection_anchor = None;
            return;
        }
        if extend_selection && self.selection_anchor.is_none() {
            self.selection_anchor = Some(self.cursor_byte());
        }
        let c = self.cursor_byte();
        if let Some(ch) = self.text[c..].chars().next() {
            self.cursor_byte = c + ch.len_utf8();
        }
        if !extend_selection {
            self.selection_anchor = None;
        }
    }

    pub fn move_home(&mut self) {
        self.move_home_ext(false);
    }

    pub fn move_home_ext(&mut self, extend_selection: bool) {
        if extend_selection {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor_byte());
            }
        } else {
            self.selection_anchor = None;
        }
        self.cursor_byte = 0;
    }

    pub fn move_end(&mut self) {
        self.move_end_ext(false);
    }

    pub fn move_end_ext(&mut self, extend_selection: bool) {
        if extend_selection {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor_byte());
            }
        } else {
            self.selection_anchor = None;
        }
        self.cursor_byte = self.text.len();
    }

    pub fn backspace(&mut self) {
        self.marked_byte_range = None;
        if self.has_selection() {
            let r = self.selected_byte_range();
            self.text.replace_range(r.clone(), "");
            self.cursor_byte = r.start;
            self.selection_anchor = None;
            return;
        }
        let c = self.cursor_byte();
        if let Some((prev_i, _)) = self.text[..c].char_indices().next_back() {
            self.text.replace_range(prev_i..c, "");
            self.cursor_byte = prev_i;
        }
    }

    pub fn delete_forward(&mut self) {
        self.marked_byte_range = None;
        if self.has_selection() {
            let r = self.selected_byte_range();
            self.text.replace_range(r.clone(), "");
            self.cursor_byte = r.start;
            self.selection_anchor = None;
            return;
        }
        let c = self.cursor_byte();
        if let Some(ch) = self.text[c..].chars().next() {
            self.text.replace_range(c..c + ch.len_utf8(), "");
        }
    }

    /// Splits text into `(before_sel, selected, after_sel)` for crisp highlight rendering
    /// without mutating characters or jittering layout with an injected ASCII `|`.
    pub fn visual_segments(&self) -> (&str, &str, &str) {
        let r = self.selected_byte_range();
        (&self.text[..r.start], &self.text[r.start..r.end], &self.text[r.end..])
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

    #[test]
    fn tiered_thumb_atlas_enforces_byte_budget_and_retires_upgraded_tiers() {
        let mut atlas: TieredThumbAtlas<u32> = TieredThumbAtlas::new(1024 * 1024);
        let p0 = PathBuf::from("a.jpg");
        let p1 = PathBuf::from("b.jpg");
        let p2 = PathBuf::from("c.jpg");

        // Upgrade p0 from tier 128 -> tier 512 retires the old handle immediately
        assert!(atlas.insert(p0.clone(), 128, Arc::new(1), 400_000).is_empty());
        let retired = atlas.insert(p0.clone(), 512, Arc::new(2), 512_000);
        assert_eq!(retired.len(), 1);
        assert_eq!(*retired[0], 1);
        assert_eq!(atlas.get(&p0).map(|(t, h)| (t, **h)), Some((512, 2)));

        // Exceeding 1 MiB budget evicts LRU oldest entries
        assert!(atlas.insert(p1.clone(), 512, Arc::new(3), 512_000).is_empty());
        let evicted = atlas.insert(p2.clone(), 512, Arc::new(4), 512_000);
        assert_eq!(evicted.len(), 1);
        assert_eq!(*evicted[0], 2);
        assert!(atlas.get(&p0).is_none());
        assert!(atlas.used_bytes() <= 1024 * 1024);
    }
}
