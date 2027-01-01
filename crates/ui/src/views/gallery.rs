//! Virtualized Aperturea Gallery View:
//! - Strict viewport virtualization with velocity-adaptive overscan (handles 5,000+ photos at 60-120fps)
//! - Square Grid & Justified Aspect-Ratio layouts sharing unified anchor-preserving resize math
//! - Multi-tier (128 / 256 / 512px) progressive thumbnails + fast-scroll settle upgrade
//! - Single-click open into Viewer with 180ms shared-element zoom transition & Esc/Side-Back return
//! - Multi-selection (checkbox, Ctrl/Shift+click, box marquee with edge auto-scroll, floating bar)
//! - Full keyboard navigation + type-ahead filename jump + folder history & breadcrumbs + recent folders.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    Context, KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit, RenderImage, ScrollDelta,
    ScrollEvent, Window, canvas, div, img, px, rgb, rgba,
};
use lumaview_core::config::GalleryLayoutMode;
use lumaview_core::gallery_layout::{
    GALLERY_DEFAULT_SIZE, GALLERY_FAST_SCROLL_SPEED, GALLERY_MAX_SIZE, GALLERY_MIN_SIZE,
    GalleryFilter, GalleryLayout, GridNavDir, JustifiedLayout, MasonryLayout, SquareGridMetrics,
    dynamic_overscan_rows, select_thumb_tier, slider_t_to_thumb_size, snap_thumb_size_step,
    step_thumb_size,
};
use lumaview_core::scanner::{PhotoEntry, SortKey, SortOrder};
use lumaview_platform_win::display::reveal_in_explorer;
use parking_lot::Mutex;

use crate::app::{ActiveMenu, LumaViewApp, format_short_duration, frame_to_render_image};
use crate::components::button::{danger_button, pill_button, primary_button, svg_icon};
use crate::icons;
use crate::interaction::{TieredThumbAtlas, exceeds_drag_threshold};
use crate::motion::{PresenceAnim, SpringConfig, SpringState, lerp};
use crate::theme::{ThemePalette, with_alpha};

/// Active top-level presentation mode. Both modes share the same `ViewerState` snapshot so
/// switching Gallery <-> Viewer never rescans directories or duplicates file metadata.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    #[default]
    Gallery,
    Viewer,
}

/// Critically-damped spring-driven shared-element transition between a Gallery card and the
/// Viewer canvas (~250ms, interruptible mid-flight).
/// Underlying target stays hidden for the entire flight while surrounding UI cross-fades on the
/// exact same spring progress `view_transition`, guaranteeing 0.0px handoff jump and zero flash.
#[derive(Clone)]
pub struct GalleryTransition {
    pub opening_viewer: bool,
    pub target_entry_idx: usize,
    pub target_filtered_idx: Option<usize>,
    pub image: Arc<RenderImage>,
    pub from_rect: (f32, f32, f32, f32),
    pub to_rect: (f32, f32, f32, f32),
    pub start_progress: f32,
}

impl GalleryTransition {
    pub fn progress_t(&self, view_progress: f32) -> f32 {
        let target = if self.opening_viewer { 1.0 } else { 0.0 };
        let span = target - self.start_progress;
        if span.abs() < 1e-4 {
            1.0
        } else {
            ((view_progress - self.start_progress) / span).clamp(0.0, 1.0)
        }
    }

    pub fn rect_at_t(
        &self,
        t: f32,
        live_to_rect: (f32, f32, f32, f32),
    ) -> (f32, f32, f32, f32) {
        let t = t.clamp(0.0, 1.0);
        (
            lerp(self.from_rect.0, live_to_rect.0, t),
            lerp(self.from_rect.1, live_to_rect.1, t),
            lerp(self.from_rect.2, live_to_rect.2, t).max(8.0),
            lerp(self.from_rect.3, live_to_rect.3, t).max(8.0),
        )
    }
}

/// Deterministic pixel-exact gallery grid viewport rectangle `(left, top, width, height)`
/// derived from the unified shell's live geometry so returning from Viewer never relies on
/// stale or unmeasured bounds (even when launched directly into a photo from Explorer).
pub fn compute_gallery_viewport_rect(
    viewport_size: (f32, f32),
    sidebar_open: bool,
    has_scrollbar: bool,
) -> (f32, f32, f32, f32) {
    let show_sidebar = sidebar_open && viewport_size.0 >= 760.0;
    let sidebar_w = if show_sidebar { 212.0 } else { 0.0 };
    let sb_w = if has_scrollbar { 14.0 } else { 0.0 };
    // Unified shell: 48px top titlebar + rounded card (m=6, mt=2, border=1) + 40px unified statusbar
    let left = sidebar_w + 7.0;
    let top = 48.0 + 3.0;
    let width = (viewport_size.0 - sidebar_w - 14.0 - sb_w).max(200.0);
    let height = (viewport_size.1 - 48.0 - 10.0 - 40.0).max(160.0);
    (left, top, width, height)
}

/// Exact Viewer fit-to-window destination rectangle `(left, top, width, height)` in window
/// coordinates — mathematically identical to `compute_fit_zoom` + `display_size_for_zoom` +
/// `render_single_photo` inside the unified darkroom frame so handoff has 0.0px jump.
pub fn compute_viewer_fit_rect(
    orig_w: f32,
    orig_h: f32,
    canvas_size: (f32, f32),
    canvas_origin: (f32, f32),
    dpi: f32,
) -> (f32, f32, f32, f32) {
    let d = dpi.max(1.0);
    let iw = orig_w.max(1.0);
    let ih = orig_h.max(1.0);
    let cw_phys = (canvas_size.0 - 24.0).max(100.0) * d;
    let ch_phys = (canvas_size.1 - 16.0).max(100.0) * d;
    let zoom = (cw_phys / iw).min(ch_phys / ih).min(1.0);
    let disp_w = (iw * zoom / d).max(1.0);
    let disp_h = (ih * zoom / d).max(1.0);
    let left =
        canvas_origin.0 + crate::app::zoom::snap_to_device_px((canvas_size.0 - disp_w) * 0.5, d);
    let top =
        canvas_origin.1 + crate::app::zoom::snap_to_device_px((canvas_size.1 - disp_h) * 0.5, d);
    (left, top, disp_w, disp_h)
}

#[derive(Clone, Copy, Debug)]
pub struct CardDragCandidate {
    pub entry_idx: usize,
    pub filtered_idx: usize,
    pub origin: (f32, f32),
    pub card_rect: (f32, f32, f32, f32),
}

pub struct GalleryState {
    pub view_mode: ViewMode,
    /// Continuous spring progress: `0.0` = Gallery, `1.0` = Viewer.
    pub view_transition: SpringState,
    /// Animated left folder sidebar shared across both Gallery & Viewer modes.
    pub sidebar_presence: PresenceAnim,
    /// Remembers whether the user prefers the sidebar open when returning to Gallery.
    pub sidebar_open_in_gallery: bool,
    pub filter: GalleryFilter,
    pub filtered_indices: Vec<usize>,
    pub filtered_total_bytes: u64,
    layout_cache_key: (usize, GalleryLayoutMode, u32, u32, u64),
    pub layout: GalleryLayout,
    pub aspect_ratios: HashMap<PathBuf, f32>,
    pub orig_dims: HashMap<PathBuf, (u32, u32)>,
    pub aspect_version: u64,
    pub thumbs: TieredThumbAtlas<RenderImage>,
    pub failed_thumbs: HashSet<PathBuf>,

    // Vertical scroll physics & fast-scroll tier throttling
    pub scroll_y: SpringState,
    pub scroll_velocity: f32,
    pub scroll_direction: isize,
    pub last_scroll_at: Instant,
    pub high_res_settle_due: Option<Instant>,

    // Thumbnail size slider, sort button anchor & scrollbar scrubbing
    pub thumb_size_live: f32,
    pub thumb_slider_dragging: bool,
    pub thumb_slider_bounds: Arc<Mutex<(f32, f32)>>,
    pub sort_btn_bounds: Arc<Mutex<(f32, f32, f32, f32)>>,
    pub scrollbar_dragging: bool,
    pub scrollbar_bounds: Arc<Mutex<(f32, f32, f32)>>,
    pub viewport_bounds: Arc<Mutex<(f32, f32, f32, f32)>>,
    pub viewport_measured: bool,

    // Hover, keyboard focus, multi-selection, marquee box & drag-out
    pub hovered_filtered_idx: Option<usize>,
    pub focus_filtered_idx: usize,
    pub selected_entries: HashSet<usize>,
    pub selection_anchor: Option<usize>,
    pub marquee_origin_window: Option<(f32, f32)>,
    pub marquee_origin_content: Option<(f32, f32)>,
    pub marquee_current_window: Option<(f32, f32)>,
    pub marquee_engaged: bool,
    pub marquee_base_selection: HashSet<usize>,
    pub card_drag_candidate: Option<CardDragCandidate>,
    pub pressed_entry: Option<usize>,

    // Cache scheduling generation & dedupe
    pub gallery_generation: u64,
    pub last_scheduled_window: (usize, usize, u32, usize),

    // Folder history, sidebar subfolders, return highlight & type-ahead search
    pub folder_back_stack: Vec<PathBuf>,
    pub folder_forward_stack: Vec<PathBuf>,
    pub subfolders: Vec<PathBuf>,
    pub return_highlight: Option<(usize, Instant)>,
    pub type_ahead: String,
    pub type_ahead_at: Option<Instant>,
    pub context_target_entry: Option<usize>,
    pub transition: Option<GalleryTransition>,
}

impl GalleryState {
    pub fn new(initial_thumb_size: u32, initial_mode: ViewMode) -> Self {
        let size = initial_thumb_size.clamp(GALLERY_MIN_SIZE, GALLERY_MAX_SIZE) as f32;
        let initial_p = if initial_mode == ViewMode::Viewer {
            1.0
        } else {
            0.0
        };
        let sidebar_presence = if initial_mode == ViewMode::Gallery {
            PresenceAnim::opened()
        } else {
            PresenceAnim::closed()
        }
        .with_config(SpringConfig::view_transition());
        Self {
            view_mode: initial_mode,
            view_transition: SpringState::new(initial_p),
            sidebar_presence,
            sidebar_open_in_gallery: true,
            filter: GalleryFilter::All,
            filtered_indices: Vec::new(),
            filtered_total_bytes: 0,
            layout_cache_key: (0, GalleryLayoutMode::Masonry, 0, 0, 0),
            layout: GalleryLayout::Masonry(MasonryLayout::compute(&[], 960.0, size)),
            aspect_ratios: HashMap::new(),
            orig_dims: HashMap::new(),
            aspect_version: 0,
            // 128 MiB GPU texture budget holds ~512 256px or ~128 512px cards safely in VRAM
            thumbs: TieredThumbAtlas::new(128 * 1024 * 1024),
            failed_thumbs: HashSet::new(),
            scroll_y: SpringState::new(0.0),
            scroll_velocity: 0.0,
            scroll_direction: 1,
            last_scroll_at: Instant::now(),
            high_res_settle_due: None,
            thumb_size_live: size,
            thumb_slider_dragging: false,
            thumb_slider_bounds: Arc::new(Mutex::new((960.0, 120.0))),
            sort_btn_bounds: Arc::new(Mutex::new((720.0, 10.0, 96.0, 28.0))),
            scrollbar_dragging: false,
            scrollbar_bounds: Arc::new(Mutex::new((1240.0, 51.0, 660.0))),
            viewport_bounds: Arc::new(Mutex::new((219.0, 51.0, 1020.0, 680.0))),
            viewport_measured: false,
            hovered_filtered_idx: None,
            focus_filtered_idx: 0,
            selected_entries: HashSet::new(),
            selection_anchor: None,
            marquee_origin_window: None,
            marquee_origin_content: None,
            marquee_current_window: None,
            marquee_engaged: false,
            marquee_base_selection: HashSet::new(),
            card_drag_candidate: None,
            pressed_entry: None,
            gallery_generation: 0,
            last_scheduled_window: (0, 0, 0, usize::MAX),
            folder_back_stack: Vec::new(),
            folder_forward_stack: Vec::new(),
            subfolders: Vec::new(),
            return_highlight: None,
            type_ahead: String::new(),
            type_ahead_at: None,
            context_target_entry: None,
            transition: None,
        }
    }

    /// Snaps view mode, transition progress, and sidebar visibility cleanly without animation
    /// (used for direct file/folder opens or last-item deletion fallback).
    pub fn set_view_mode_instant(&mut self, mode: ViewMode) {
        self.view_mode = mode;
        self.view_transition
            .snap_to(if mode == ViewMode::Viewer { 1.0 } else { 0.0 });
        if mode == ViewMode::Gallery {
            self.sidebar_presence.snap(self.sidebar_open_in_gallery);
        } else {
            self.sidebar_presence.snap(false);
        }
        self.transition = None;
    }

    pub fn is_fast_scrolling(&self) -> bool {
        self.scrollbar_dragging
            || (self.last_scroll_at.elapsed() < Duration::from_millis(90)
                && self.scroll_velocity.abs() >= GALLERY_FAST_SCROLL_SPEED)
    }

    pub fn clear_selection(&mut self) {
        self.selected_entries.clear();
        self.selection_anchor = None;
    }

    pub fn invalidate_schedule(&mut self) {
        self.last_scheduled_window = (0, 0, 0, usize::MAX);
    }
}

/// Converts Unix epoch seconds into `YYYY-MM` without external date crates (Howard Hinnant algorithm).
pub fn format_year_month_from_unix(secs: u64) -> String {
    if secs == 0 {
        return String::new();
    }
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}")
}

/// Splits a filesystem path into clickable `(display_label, full_path)` breadcrumb segments.
pub fn breadcrumb_segments(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut segments = Vec::new();
    let mut acc = PathBuf::new();
    for comp in dir.components() {
        acc.push(comp.as_os_str());
        let label = match comp {
            std::path::Component::Prefix(p) => p.as_os_str().to_string_lossy().to_string(),
            std::path::Component::RootDir => {
                if !segments.is_empty() {
                    // Merge `\` into drive prefix like `C:\` so `C:` clicks cleanly to `C:\`
                    if let Some((_, last_path)) = segments.last_mut() {
                        *last_path = acc.clone();
                    }
                    continue;
                }
                "/".to_string()
            }
            other => other.as_os_str().to_string_lossy().to_string(),
        };
        if !label.is_empty() {
            segments.push((label, acc.clone()));
        }
    }
    segments
}

pub fn sort_key_label_zh(key: SortKey) -> &'static str {
    match key {
        SortKey::Name => "名称",
        SortKey::Modified => "修改日期",
        SortKey::Size => "大小",
        SortKey::Format => "格式",
    }
}

impl LumaViewApp {
    pub fn is_gallery_mode(&self) -> bool {
        self.gallery.view_mode == ViewMode::Gallery
    }

    pub fn view_transition_progress(&self) -> f32 {
        self.gallery.view_transition.value().clamp(0.0, 1.0)
    }

    pub fn is_view_transitioning(&self) -> bool {
        let p = self.gallery.view_transition.value();
        (p > 0.002 && p < 0.998) || self.gallery.transition.is_some()
    }

    /// True while the shared-element flying photo overlay is active (opening OR returning).
    /// Underlying photo stays hidden until `tick_gallery` clears `transition` on the exact settle
    /// frame — zero double-image overlap and zero brightness/position flash.
    pub fn is_gallery_transition_active(&self) -> bool {
        self.gallery.transition.is_some()
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.gallery.sidebar_presence.toggle();
        if self.is_gallery_mode() {
            self.gallery.sidebar_open_in_gallery = self.gallery.sidebar_presence.is_open();
            self.gallery.layout_cache_key = (usize::MAX, self.config.gallery_layout, 0, 0, 0);
        }
        cx.notify();
    }

    pub fn open_focused_gallery_item(&mut self, cx: &mut Context<Self>) {
        if !self.is_gallery_mode() || self.state.entries.is_empty() {
            return;
        }
        let f_idx = self
            .gallery
            .focus_filtered_idx
            .min(self.gallery.filtered_indices.len().saturating_sub(1));
        let Some(&entry_idx) = self.gallery.filtered_indices.get(f_idx) else {
            self.open_entry_from_gallery(0, None, cx);
            return;
        };
        self.ensure_gallery_layout();
        let rect = self.gallery.layout.item_rect(f_idx);
        let card_rect = (
            self.canvas_origin.0 + rect.x,
            self.canvas_origin.1 + rect.y - self.gallery.scroll_y.value(),
            rect.w,
            rect.h,
        );
        self.open_entry_from_gallery(entry_idx, Some(card_rect), cx);
    }

    pub fn clear_gallery_thumbs(&mut self) {
        for h in self.gallery.thumbs.clear() {
            self.retired_images.retire(h);
        }
        self.gallery.failed_thumbs.clear();
        self.gallery.aspect_ratios.clear();
        self.gallery.orig_dims.clear();
        self.gallery.aspect_version = self.gallery.aspect_version.wrapping_add(1);
        self.gallery.invalidate_schedule();
    }

    /// Re-sorts `state.entries` in place while preserving multi-selection, focus, and active photo
    /// identity by file path so sorting NEVER scrambles selected indices or causes wrong deletes.
    pub fn apply_sort_preserving_selection(
        &mut self,
        key: SortKey,
        order: SortOrder,
        cx: &mut Context<Self>,
    ) {
        let selected_paths: HashSet<PathBuf> = self
            .gallery
            .selected_entries
            .iter()
            .filter_map(|&idx| self.state.entries.get(idx))
            .map(|e| e.primary_path().to_path_buf())
            .collect();
        let focused_path: Option<PathBuf> = self
            .gallery
            .filtered_indices
            .get(self.gallery.focus_filtered_idx)
            .and_then(|&idx| self.state.entries.get(idx))
            .map(|e| e.primary_path().to_path_buf());
        let current_path: Option<PathBuf> = self
            .state
            .current_entry()
            .map(|e| e.primary_path().to_path_buf());

        self.config.sort_key = key;
        self.config.sort_order = order;
        self.persist_config();
        lumaview_core::scanner::sort_entries(&mut self.state.entries, key, order);

        if let Some(cp) = current_path
            && let Some(new_idx) = self.state.entries.iter().position(|e| e.matches_path(&cp))
        {
            self.state.current_index = new_idx;
        }
        self.gallery.selected_entries = self
            .state
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| selected_paths.contains(e.primary_path()))
            .map(|(i, _)| i)
            .collect();
        self.rebuild_gallery_filtered_list();
        if let Some(fp) = focused_path
            && let Some(new_f) = self
                .gallery
                .filtered_indices
                .iter()
                .position(|&idx| self.state.entries[idx].matches_path(&fp))
        {
            self.gallery.focus_filtered_idx = new_f;
        }
        self.ensure_gallery_layout();
        self.schedule_gallery_visible_thumbs(true);
        cx.notify();
    }

    /// Rebuilds the filtered index projection whenever `state.entries` or `gallery.filter` changes.
    pub fn rebuild_gallery_filtered_list(&mut self) {
        let filter = self.gallery.filter;
        let mut indices = Vec::with_capacity(self.state.entries.len());
        let mut total_bytes = 0u64;
        for (idx, entry) in self.state.entries.iter().enumerate() {
            if filter.matches(entry) {
                indices.push(idx);
                total_bytes = total_bytes.saturating_add(entry.size_bytes);
            }
        }
        self.gallery.filtered_indices = indices;
        self.gallery.filtered_total_bytes = total_bytes;
        let entry_len = self.state.entries.len();
        self.gallery.selected_entries.retain(|&i| i < entry_len);
        if self.gallery.filtered_indices.is_empty() {
            self.gallery.focus_filtered_idx = 0;
            self.gallery.hovered_filtered_idx = None;
        } else {
            self.gallery.focus_filtered_idx = self
                .gallery
                .focus_filtered_idx
                .min(self.gallery.filtered_indices.len() - 1);
        }
        self.gallery.layout_cache_key = (usize::MAX, self.config.gallery_layout, 0, 0, 0);
        self.gallery.invalidate_schedule();
    }

    /// Recomputes `gallery.layout` only when count, layout mode, viewport width, thumb size,
    /// or discovered aspect ratios change. Frozen during active Gallery <-> Viewer cross-fade
    /// transitions so columns never reflow while cards fade in/out.
    pub fn ensure_gallery_layout(&mut self) {
        if self.is_view_transitioning()
            && self.gallery.layout.item_count() == self.gallery.filtered_indices.len()
        {
            return;
        }
        let (_, _, raw_w, raw_h) = *self.gallery.viewport_bounds.lock();
        let fallback = compute_gallery_viewport_rect(
            self.viewport_size,
            self.gallery.sidebar_presence.is_open(),
            false,
        );
        let vp_w = if self.gallery.viewport_measured && raw_w > 120.0 {
            raw_w
        } else {
            fallback.2
        };
        let vp_h = if self.gallery.viewport_measured && raw_h > 100.0 {
            raw_h
        } else {
            fallback.3
        };
        self.ensure_gallery_layout_for_size(vp_w, vp_h);
    }

    fn ensure_gallery_layout_for_size(&mut self, vp_w: f32, vp_h: f32) {
        let count = self.gallery.filtered_indices.len();
        let mode = self.config.gallery_layout;
        let thumb_px = self
            .gallery
            .thumb_size_live
            .clamp(GALLERY_MIN_SIZE as f32, GALLERY_MAX_SIZE as f32);
        let key = (
            count,
            mode,
            (vp_w * 10.0).round() as u32,
            (thumb_px * 10.0).round() as u32,
            if mode != GalleryLayoutMode::SquareGrid {
                self.gallery.aspect_version
            } else {
                0
            },
        );
        if self.gallery.layout_cache_key == key {
            return;
        }
        self.gallery.layout_cache_key = key;
        self.gallery.layout = match mode {
            GalleryLayoutMode::SquareGrid => {
                GalleryLayout::Square(SquareGridMetrics::compute(count, vp_w, thumb_px))
            }
            GalleryLayoutMode::Masonry | GalleryLayoutMode::Justified => {
                let ratios: Vec<f32> = self
                    .gallery
                    .filtered_indices
                    .iter()
                    .map(|&entry_idx| {
                        let p = self.state.entries[entry_idx].primary_path();
                        self.gallery
                            .aspect_ratios
                            .get(p)
                            .copied()
                            .or_else(|| self.cache.get_cached_aspect_ratio(p))
                            .unwrap_or(1.5)
                    })
                    .collect();
                if mode == GalleryLayoutMode::Masonry {
                    GalleryLayout::Masonry(MasonryLayout::compute(&ratios, vp_w, thumb_px))
                } else {
                    GalleryLayout::Justified(JustifiedLayout::compute(&ratios, vp_w, thumb_px))
                }
            }
        };
        let max_s = self.gallery.layout.max_scroll(vp_h.max(200.0));
        if self.gallery.scroll_y.target() > max_s {
            self.gallery.scroll_y.snap_to(max_s);
        }
    }

    pub fn gallery_viewport_height(&self) -> f32 {
        let (_, _, _, raw_h) = *self.gallery.viewport_bounds.lock();
        if self.gallery.viewport_measured && raw_h > 100.0 {
            raw_h
        } else {
            compute_gallery_viewport_rect(
                self.viewport_size,
                self.gallery.sidebar_presence.is_open(),
                false,
            )
            .3
        }
    }

    pub fn set_gallery_filter(&mut self, filter: GalleryFilter, cx: &mut Context<Self>) {
        if self.gallery.filter == filter {
            return;
        }
        self.gallery.filter = filter;
        self.gallery.scroll_y.snap_to(0.0);
        self.gallery.scroll_velocity = 0.0;
        self.rebuild_gallery_filtered_list();
        self.ensure_gallery_layout();
        self.schedule_gallery_visible_thumbs(true);
        cx.notify();
    }

    pub fn set_gallery_layout_mode(&mut self, mode: GalleryLayoutMode, cx: &mut Context<Self>) {
        if self.config.gallery_layout == mode {
            return;
        }
        self.ensure_gallery_layout();
        let vp_h = self.gallery_viewport_height();
        let cur_scroll = self.gallery.scroll_y.value();
        let anchor_idx = self
            .gallery
            .focus_filtered_idx
            .min(self.gallery.filtered_indices.len().saturating_sub(1));
        let anchor_screen_y = if !self.gallery.filtered_indices.is_empty() {
            (self.gallery.layout.item_rect(anchor_idx).center_y() - cur_scroll)
                .clamp(40.0, (vp_h - 40.0).max(40.0))
        } else {
            vp_h * 0.5
        };

        self.config.gallery_layout = mode;
        self.persist_config();
        self.gallery.layout_cache_key = (usize::MAX, mode, 0, 0, 0);
        self.ensure_gallery_layout();
        let new_scroll = self
            .gallery
            .layout
            .anchor_scroll_after_resize(anchor_idx, anchor_screen_y, vp_h);
        self.gallery.scroll_y.snap_to(new_scroll);
        self.schedule_gallery_visible_thumbs(true);
        cx.notify();
    }

    /// Resizes gallery thumbnails while keeping the photo under `anchor_window_pos` (or keyboard
    /// focus when triggered via keyboard) stationary on screen.
    pub fn set_gallery_thumb_size_anchored(
        &mut self,
        raw_size: f32,
        anchor_window_pos: Option<(f32, f32)>,
        snap_and_save: bool,
        cx: &mut Context<Self>,
    ) {
        self.ensure_gallery_layout();
        let (vp_left, vp_top, _vp_w, raw_h) = *self.gallery.viewport_bounds.lock();
        let vp_h = if raw_h > 100.0 {
            raw_h
        } else {
            self.gallery_viewport_height()
        };
        let old_scroll = self.gallery.scroll_y.value();
        let count = self.gallery.filtered_indices.len();

        let anchor = if count > 0 {
            let hit = anchor_window_pos.and_then(|(wx, wy)| {
                let lx = wx - vp_left;
                let ly_content = (wy - vp_top) + old_scroll;
                self.gallery.layout.hit_test(lx, ly_content)
            });
            let idx = hit.unwrap_or_else(|| {
                let vis = self.gallery.layout.visible_items(old_scroll, vp_h, 0);
                if vis.contains(&self.gallery.focus_filtered_idx) {
                    self.gallery.focus_filtered_idx
                } else {
                    vis.get(vis.len() / 2)
                        .copied()
                        .unwrap_or(0)
                        .min(count - 1)
                }
            });
            let rect = self.gallery.layout.item_rect(idx);
            let screen_y = (rect.center_y() - old_scroll).clamp(24.0, (vp_h - 24.0).max(24.0));
            Some((idx, screen_y))
        } else {
            None
        };

        let next_size = if snap_and_save {
            let snapped = snap_thumb_size_step(raw_size);
            self.config.gallery_thumb_size = snapped;
            self.persist_config();
            snapped as f32
        } else {
            raw_size.clamp(GALLERY_MIN_SIZE as f32, GALLERY_MAX_SIZE as f32)
        };
        self.gallery.thumb_size_live = next_size;
        self.ensure_gallery_layout();

        if let Some((idx, screen_y)) = anchor {
            let new_scroll = self
                .gallery
                .layout
                .anchor_scroll_after_resize(idx, screen_y, vp_h);
            self.gallery.scroll_y.snap_to(new_scroll);
        }
        self.gallery.invalidate_schedule();
        self.schedule_gallery_visible_thumbs(true);
        cx.notify();
    }

    pub fn step_gallery_thumb_size(
        &mut self,
        delta_steps: isize,
        anchor_window_pos: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        let current = snap_thumb_size_step(self.gallery.thumb_size_live);
        let next = step_thumb_size(current, delta_steps);
        self.set_gallery_thumb_size_anchored(next as f32, anchor_window_pos, true, cx);
    }

    pub fn scroll_gallery_by(&mut self, delta_px: f32, immediate: bool, cx: &mut Context<Self>) {
        self.ensure_gallery_layout();
        let vp_h = self.gallery_viewport_height();
        let max_scroll = self.gallery.layout.max_scroll(vp_h);
        if max_scroll <= 0.5 {
            return;
        }
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.gallery.last_scroll_at)
            .as_secs_f32()
            .clamp(0.008, 0.25);
        self.gallery.last_scroll_at = now;
        let inst_v = delta_px / dt;
        self.gallery.scroll_velocity =
            (self.gallery.scroll_velocity * 0.4 + inst_v * 0.6).clamp(-9000.0, 9000.0);
        if delta_px.abs() > 0.1 {
            self.gallery.scroll_direction = if delta_px >= 0.0 { 1 } else { -1 };
        }

        let base = if immediate {
            self.gallery.scroll_y.value()
        } else {
            self.gallery.scroll_y.target()
        };
        let target = (base + delta_px).clamp(0.0, max_scroll);
        if immediate || self.config.reduced_motion {
            self.gallery.scroll_y.snap_to(target);
        } else {
            self.gallery.scroll_y.set_target(target);
        }

        if self.gallery.is_fast_scrolling() {
            self.gallery.high_res_settle_due = Some(now + Duration::from_millis(80));
        }
        self.schedule_gallery_visible_thumbs(false);
        cx.notify();
    }

    pub fn apply_gallery_scrollbar_scrub(&mut self, pointer_y: f32, cx: &mut Context<Self>) {
        self.ensure_gallery_layout();
        let vp_h = self.gallery_viewport_height();
        let total_h = self.gallery.layout.total_height();
        let max_scroll = self.gallery.layout.max_scroll(vp_h);
        if max_scroll <= 0.5 {
            return;
        }
        let (_left, sb_top, sb_h) = *self.gallery.scrollbar_bounds.lock();
        let sb_h = sb_h.max(1.0);
        let thumb_frac = (vp_h / total_h.max(1.0)).clamp(0.05, 1.0);
        let thumb_h = (sb_h * thumb_frac).max(34.0).min(sb_h);
        let usable = (sb_h - thumb_h).max(1.0);
        let ratio = ((pointer_y - sb_top - thumb_h * 0.5) / usable).clamp(0.0, 1.0);
        let next = ratio * max_scroll;
        let delta = next - self.gallery.scroll_y.value();
        if delta.abs() > 0.5 {
            self.gallery.scroll_direction = if delta >= 0.0 { 1 } else { -1 };
        }
        self.gallery.scroll_velocity = 3200.0 * (self.gallery.scroll_direction as f32);
        self.gallery.last_scroll_at = Instant::now();
        self.gallery.high_res_settle_due = Some(Instant::now() + Duration::from_millis(80));
        self.gallery.scroll_y.snap_to(next);
        self.schedule_gallery_visible_thumbs(false);
        cx.notify();
    }

    pub fn apply_gallery_thumb_slider_drag(
        &mut self,
        pointer_x: f32,
        snap_and_save: bool,
        cx: &mut Context<Self>,
    ) {
        let (left, width) = *self.gallery.thumb_slider_bounds.lock();
        let t = ((pointer_x - left) / width.max(1.0)).clamp(0.0, 1.0);
        let raw_px = slider_t_to_thumb_size(t);
        self.set_gallery_thumb_size_anchored(raw_px, None, snap_and_save, cx);
    }

    pub fn update_gallery_marquee(&mut self, pointer: (f32, f32), cx: &mut Context<Self>) {
        let Some(origin_win) = self.gallery.marquee_origin_window else {
            return;
        };
        if !self.gallery.marquee_engaged && !exceeds_drag_threshold(origin_win, pointer) {
            return;
        }
        self.gallery.marquee_engaged = true;
        self.gallery.marquee_current_window = Some(pointer);

        let (vp_left, vp_top, _vp_w, vp_h) = *self.gallery.viewport_bounds.lock();
        // Auto-scroll smoothly when dragging marquee near top or bottom viewport edges
        let edge_zone = 36.0;
        if pointer.1 < vp_top + edge_zone {
            let intensity = ((vp_top + edge_zone - pointer.1) / edge_zone).clamp(0.2, 2.0);
            self.scroll_gallery_by(-16.0 * intensity, true, cx);
        } else if pointer.1 > vp_top + vp_h - edge_zone {
            let intensity = ((pointer.1 - (vp_top + vp_h - edge_zone)) / edge_zone).clamp(0.2, 2.0);
            self.scroll_gallery_by(16.0 * intensity, true, cx);
        }

        let Some(origin_content) = self.gallery.marquee_origin_content else {
            return;
        };
        let cur_content = (
            pointer.0 - vp_left,
            (pointer.1 - vp_top) + self.gallery.scroll_y.value(),
        );
        let min_x = origin_content.0.min(cur_content.0);
        let max_x = origin_content.0.max(cur_content.0);
        let min_y = origin_content.1.min(cur_content.1);
        let max_y = origin_content.1.max(cur_content.1);

        self.ensure_gallery_layout();
        let hit_filtered = self.gallery.layout.items_in_rect(min_x, min_y, max_x, max_y);
        let mut next_sel = self.gallery.marquee_base_selection.clone();
        for f_idx in hit_filtered {
            if let Some(&entry_idx) = self.gallery.filtered_indices.get(f_idx) {
                next_sel.insert(entry_idx);
            }
        }
        self.gallery.selected_entries = next_sel;
        cx.notify();
    }

    pub fn finish_gallery_pointer_interactions(&mut self, cx: &mut Context<Self>) {
        if self.gallery.thumb_slider_dragging {
            self.gallery.thumb_slider_dragging = false;
            let live = self.gallery.thumb_size_live;
            self.set_gallery_thumb_size_anchored(live, None, true, cx);
        }
        if self.gallery.scrollbar_dragging {
            self.gallery.scrollbar_dragging = false;
            self.gallery.scroll_velocity = 0.0;
            self.gallery.high_res_settle_due = Some(Instant::now() + Duration::from_millis(60));
            cx.notify();
        }
        self.gallery.marquee_origin_window = None;
        self.gallery.marquee_origin_content = None;
        self.gallery.marquee_current_window = None;
        self.gallery.marquee_engaged = false;
        self.gallery.marquee_base_selection.clear();
        self.gallery.pressed_entry = None;

        // Clean single-click completion: if mouse-down started on a card and released WITHOUT
        // crossing the 8px drag-out threshold, open the clicked photo directly in Viewer!
        if let Some(cand) = self.gallery.card_drag_candidate.take()
            && self.is_gallery_mode()
        {
            self.open_entry_from_gallery(cand.entry_idx, Some(cand.card_rect), cx);
        }
    }

    /// Schedules visible + direction-biased prefetch thumbnails in `CacheEngine`.
    pub fn schedule_gallery_visible_thumbs(&mut self, force: bool) {
        if self.gallery.view_mode != ViewMode::Gallery || self.gallery.filtered_indices.is_empty() {
            return;
        }
        self.ensure_gallery_layout();
        let vp_h = self.gallery_viewport_height();
        let scroll_y = self.gallery.scroll_y.value();
        let fast = self.gallery.is_fast_scrolling();
        let overscan = dynamic_overscan_rows(self.gallery.scroll_velocity);
        let vis_items = self
            .gallery
            .layout
            .visible_items(scroll_y, vp_h, overscan);
        if vis_items.is_empty() {
            return;
        }
        let tier = select_thumb_tier(
            self.gallery.thumb_size_live,
            self.display_scale_factor,
            fast,
        );
        let sig = (
            *vis_items.first().unwrap_or(&0),
            *vis_items.last().unwrap_or(&0),
            tier,
            self.gallery.filtered_indices.len(),
        );
        if !force && self.gallery.last_scheduled_window == sig {
            return;
        }
        self.gallery.last_scheduled_window = sig;
        self.gallery.gallery_generation = self.gallery.gallery_generation.wrapping_add(1);
        let gallery_gen = self.gallery.gallery_generation;

        let visible_pairs: Vec<(&PhotoEntry, u32)> = vis_items
            .iter()
            .copied()
            .filter_map(|f_idx| {
                let &entry_idx = self.gallery.filtered_indices.get(f_idx)?;
                let entry = self.state.entries.get(entry_idx)?;
                let p = entry.primary_path().to_path_buf();
                if self.gallery.failed_thumbs.contains(&p) {
                    return None;
                }
                if self
                    .gallery
                    .thumbs
                    .get(&p)
                    .is_some_and(|(cached_tier, _)| cached_tier >= tier)
                {
                    return None;
                }
                Some((entry, tier))
            })
            .collect();

        // Prefetch ahead 3 screens & behind 1 screen (capped to avoid flooding during fast drag)
        let prefetch_pairs: Vec<(&PhotoEntry, u32)> = if fast {
            Vec::new()
        } else {
            let prefetch_tier = tier.min(256);
            self.gallery
                .layout
                .compute_prefetch_indices(scroll_y, vp_h, self.gallery.scroll_direction, overscan)
                .into_iter()
                .filter_map(|f_idx| {
                    let &entry_idx = self.gallery.filtered_indices.get(f_idx)?;
                    let entry = self.state.entries.get(entry_idx)?;
                    let p = entry.primary_path().to_path_buf();
                    if self.gallery.failed_thumbs.contains(&p) {
                        return None;
                    }
                    if self
                        .gallery
                        .thumbs
                        .get(&p)
                        .is_some_and(|(cached_tier, _)| cached_tier >= prefetch_tier)
                    {
                        return None;
                    }
                    Some((entry, prefetch_tier))
                })
                .collect()
        };

        self.cache
            .schedule_gallery_window(gallery_gen, &visible_pairs, &prefetch_pairs);
    }

    /// Advances gallery scroll spring, sidebar spring, view transition spring, fast-scroll
    /// settle upgrade, return highlight, and atomic transition handoff.
    pub fn tick_gallery(&mut self, dt: f32) -> bool {
        let mut animating = false;
        let rm = self.config.reduced_motion;

        animating |= self
            .gallery
            .sidebar_presence
            .tick_with_reduced_motion(dt, rm);

        if self.gallery.view_mode == ViewMode::Gallery {
            if rm {
                let t = self.gallery.scroll_y.target();
                self.gallery.scroll_y.snap_to(t);
            } else {
                let prev = self.gallery.scroll_y.value();
                let moving = self
                    .gallery
                    .scroll_y
                    .step_exponential(dt, 16.0, 0.25);
                if moving {
                    let next = self.gallery.scroll_y.value();
                    if dt > 0.001 {
                        self.gallery.scroll_velocity = (next - prev) / dt;
                    }
                    self.schedule_gallery_visible_thumbs(false);
                    animating = true;
                } else {
                    self.gallery.scroll_velocity *= 0.5;
                    if self.gallery.scroll_velocity.abs() < 4.0 {
                        self.gallery.scroll_velocity = 0.0;
                    }
                }
            }

            // Upgrade fast-scroll low-res previews once scrolling rests for 80ms
            if let Some(due) = self.gallery.high_res_settle_due
                && !self.gallery.scrollbar_dragging
            {
                if Instant::now() >= due {
                    self.gallery.high_res_settle_due = None;
                    self.gallery.scroll_velocity = 0.0;
                    self.schedule_gallery_visible_thumbs(true);
                } else {
                    animating = true;
                }
            }

            if let Some((_, since)) = self.gallery.return_highlight {
                if since.elapsed() < Duration::from_millis(1500) {
                    animating = true;
                } else {
                    self.gallery.return_highlight = None;
                }
            }

            if let Some(at) = self.gallery.type_ahead_at {
                if at.elapsed() >= Duration::from_millis(1100) {
                    self.gallery.type_ahead.clear();
                    self.gallery.type_ahead_at = None;
                } else {
                    animating = true;
                }
            }
        }

        let target_p = if self.gallery.view_mode == ViewMode::Viewer {
            1.0
        } else {
            0.0
        };
        if rm {
            self.gallery.view_transition.snap_to(target_p);
            if let Some(done) = self.gallery.transition.take() {
                self.retired_images.retire(done.image);
            }
        } else {
            let vt_moving = self
                .gallery
                .view_transition
                .step(dt, SpringConfig::view_transition());
            if vt_moving {
                animating = true;
            } else if let Some(done) = self.gallery.transition.take() {
                self.retired_images.retire(done.image);
            }
        }

        animating
    }

    /// Single-click in Gallery -> critically-damped ~250ms spring-coupled cross-fade + shared-element
    /// zoom transition into Viewer (shell stays pixel-locked, HD upgrades mid-flight).
    pub fn open_entry_from_gallery(
        &mut self,
        entry_idx: usize,
        card_window_rect: Option<(f32, f32, f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        if entry_idx >= self.state.entries.len() {
            return;
        }
        self.close_menus(cx);
        self.active_tooltip = None;
        self.gallery.return_highlight = None;
        self.gallery.pressed_entry = None;

        // Remember user's Gallery sidebar state and collapse sidebar cleanly in Viewer
        self.gallery.sidebar_open_in_gallery = self.gallery.sidebar_presence.is_open();
        self.gallery.sidebar_presence.close();
        let start_p = self.gallery.view_transition.value().clamp(0.0, 1.0);

        if self.config.reduced_motion {
            self.gallery.view_transition.snap_to(1.0);
            self.gallery.sidebar_presence.snap(false);
            if let Some(old) = self.gallery.transition.take() {
                self.retired_images.retire(old.image);
            }
        } else {
            self.gallery.view_transition.set_target(1.0);
            if let Some(from_rect) = card_window_rect
                && let Some(entry) = self.state.entries.get(entry_idx)
            {
                let primary = entry.primary_path().to_path_buf();
                let thumb_img = self
                    .gallery
                    .thumbs
                    .get(&primary)
                    .map(|(_, h)| Arc::clone(h))
                    .or_else(|| self.thumb_images.get(&primary).cloned());
                if let Some(image) = thumb_img {
                    let (orig_w, orig_h) = self
                        .gallery
                        .orig_dims
                        .get(&primary)
                        .map(|&(w, h)| (w as f32, h as f32))
                        .unwrap_or_else(|| {
                            let ar = self
                                .gallery
                                .aspect_ratios
                                .get(&primary)
                                .copied()
                                .or_else(|| self.cache.get_cached_aspect_ratio(&primary))
                                .unwrap_or(1.5);
                            (4000.0, (4000.0 / ar.max(0.1)).max(1.0))
                        });
                    let filmstrip_h = if self.filmstrip_presence.is_open()
                        && !entry.is_video()
                        && !self.state.entries.is_empty()
                    {
                        94.0
                    } else {
                        0.0
                    };
                    // Target unified card interior with collapsed sidebar (48px top + 40px statusbar)
                    let target_origin = (7.0, 51.0);
                    let target_canvas = (
                        (self.viewport_size.0 - 14.0).max(240.0),
                        (self.viewport_size.1 - 48.0 - 10.0 - 40.0 - filmstrip_h).max(180.0),
                    );
                    let to_rect = compute_viewer_fit_rect(
                        orig_w,
                        orig_h,
                        target_canvas,
                        target_origin,
                        self.display_scale_factor,
                    );
                    if let Some(old) = self.gallery.transition.replace(GalleryTransition {
                        opening_viewer: true,
                        target_entry_idx: entry_idx,
                        target_filtered_idx: None,
                        image,
                        from_rect,
                        to_rect,
                        start_progress: start_p,
                    }) {
                        self.retired_images.retire(old.image);
                    }
                }
            }
        }

        self.gallery.view_mode = ViewMode::Viewer;
        let already_loaded = self.state.current_index == entry_idx
            && self.current_photo.as_ref().is_some_and(|p| {
                self.state
                    .entries
                    .get(entry_idx)
                    .is_some_and(|e| e.matches_path(&p.path))
            })
            && self.current_video_path().is_none();
        if !already_loaded {
            self.navigate_to(entry_idx, false, cx);
        } else {
            self.center_filmstrip_on_active(true);
            cx.notify();
        }
        self.sync_native_hand_cursor();
    }

    /// Returns from Viewer to Gallery, pre-computing final layout + scroll position BEFORE
    /// starting the critically-damped spring shrink transition so landing has 0.0px jump.
    pub fn return_to_gallery(&mut self, cx: &mut Context<Self>) {
        if self.gallery.view_mode == ViewMode::Gallery {
            return;
        }
        let returning_entry_idx = self.state.current_index;
        let start_p = self.gallery.view_transition.value().clamp(0.0, 1.0);

        // Capture exact live source rect (supports mid-flight Esc interruption with zero jump!)
        let from_image_and_rect = if !self.config.reduced_motion {
            if let Some(active_tr) = self.gallery.transition.as_ref() {
                let t = active_tr.progress_t(start_p);
                let live_dest = self.current_photo.as_ref().map(|photo| {
                    let (disp_size, pan) = self.single_photo_layout(photo);
                    let dpi = self.display_scale_factor.max(1.0);
                    let left = self.canvas_origin.0
                        + crate::app::zoom::snap_to_device_px(
                            (self.canvas_size.0 - disp_size.0) * 0.5 + pan.0,
                            dpi,
                        );
                    let top = self.canvas_origin.1
                        + crate::app::zoom::snap_to_device_px(
                            (self.canvas_size.1 - disp_size.1) * 0.5 + pan.1,
                            dpi,
                        );
                    (left, top, disp_size.0, disp_size.1)
                });
                let cur_rect = active_tr.rect_at_t(t, live_dest.unwrap_or(active_tr.to_rect));
                let img_handle = self
                    .current_photo
                    .as_ref()
                    .map(|p| Arc::clone(&p.render_image))
                    .unwrap_or_else(|| Arc::clone(&active_tr.image));
                Some((img_handle, cur_rect))
            } else {
                self.current_photo.as_ref().map(|photo| {
                    let (disp_size, pan) = self.single_photo_layout(photo);
                    let dpi = self.display_scale_factor.max(1.0);
                    let left = self.canvas_origin.0
                        + crate::app::zoom::snap_to_device_px(
                            (self.canvas_size.0 - disp_size.0) * 0.5 + pan.0,
                            dpi,
                        );
                    let top = self.canvas_origin.1
                        + crate::app::zoom::snap_to_device_px(
                            (self.canvas_size.1 - disp_size.1) * 0.5 + pan.1,
                            dpi,
                        );
                    (
                        Arc::clone(&photo.render_image),
                        (left, top, disp_size.0, disp_size.1),
                    )
                })
            }
        } else {
            None
        };

        // Cleanly stop Viewer transient state without discarding decoded L2 cache
        self.video_player.close();
        self.slideshow_running = false;
        self.close_menus(cx);
        self.active_tooltip = None;
        self.canvas_dragging = false;
        self.drag_origin = None;
        if self.state.compare.is_some() {
            self.clear_compare();
        }
        if self.adjust_presence.is_open() {
            self.close_adjust_drawer(cx);
        }
        if self.inspector_presence.is_open() {
            self.inspector_presence.close();
        }

        // Restore preferred Gallery sidebar state
        let want_sidebar = self.gallery.sidebar_open_in_gallery;
        if want_sidebar {
            self.gallery.sidebar_presence.open();
        } else {
            self.gallery.sidebar_presence.close();
        }
        self.gallery.view_mode = ViewMode::Gallery;

        // Ensure returning photo is visible even if a filter previously hid it
        let mut f_pos = self
            .gallery
            .filtered_indices
            .iter()
            .position(|&e| e == returning_entry_idx);
        if f_pos.is_none() && self.gallery.filter != GalleryFilter::All {
            self.gallery.filter = GalleryFilter::All;
            self.rebuild_gallery_filtered_list();
            f_pos = self
                .gallery
                .filtered_indices
                .iter()
                .position(|&e| e == returning_entry_idx);
        }

        // Pre-compute deterministic final Gallery layout BEFORE starting the transition spring!
        let est_no_sb = compute_gallery_viewport_rect(self.viewport_size, want_sidebar, false);
        self.gallery.layout_cache_key = (usize::MAX, self.config.gallery_layout, 0, 0, 0);
        self.ensure_gallery_layout_for_size(est_no_sb.2, est_no_sb.3);
        let has_sb = self.gallery.layout.max_scroll(est_no_sb.3) > 1.0;
        let exact_vp = compute_gallery_viewport_rect(self.viewport_size, want_sidebar, has_sb);
        *self.gallery.viewport_bounds.lock() = exact_vp;
        self.gallery.viewport_measured = false;
        if has_sb {
            self.gallery.layout_cache_key = (usize::MAX, self.config.gallery_layout, 0, 0, 0);
            self.ensure_gallery_layout_for_size(exact_vp.2, exact_vp.3);
        }

        let vp_h = exact_vp.3;
        if self.config.reduced_motion {
            self.gallery.view_transition.snap_to(0.0);
            self.gallery.sidebar_presence.snap(want_sidebar);
            if let Some(old) = self.gallery.transition.take() {
                self.retired_images.retire(old.image);
            }
            if let Some(f_idx) = f_pos {
                self.gallery.focus_filtered_idx = f_idx;
                let cur_scroll = self.gallery.scroll_y.value();
                let rect = self.gallery.layout.item_rect(f_idx);
                let already_visible = rect.y >= cur_scroll + 16.0
                    && (rect.y + rect.h) <= (cur_scroll + vp_h - 16.0);
                let next_scroll = if already_visible {
                    cur_scroll
                } else {
                    self.gallery.layout.scroll_to_center_index(f_idx, vp_h)
                };
                self.gallery.scroll_y.snap_to(next_scroll);
                self.gallery.return_highlight = Some((returning_entry_idx, Instant::now()));
            }
            if let Some((image, _)) = from_image_and_rect {
                self.retired_images.retire(image);
            }
        } else if let Some(f_idx) = f_pos {
            self.gallery.focus_filtered_idx = f_idx;
            let cur_scroll = self.gallery.scroll_y.value();
            let rect = self.gallery.layout.item_rect(f_idx);
            let already_visible = rect.y >= cur_scroll + 16.0
                && (rect.y + rect.h) <= (cur_scroll + vp_h - 16.0);
            let next_scroll = if already_visible {
                cur_scroll
            } else {
                self.gallery.layout.scroll_to_center_index(f_idx, vp_h)
            };
            self.gallery.scroll_y.snap_to(next_scroll);
            self.gallery.return_highlight = Some((returning_entry_idx, Instant::now()));
            self.gallery.view_transition.set_target(0.0);

            if let Some((image, from_rect)) = from_image_and_rect {
                let to_rect = (
                    exact_vp.0 + rect.x,
                    exact_vp.1 + rect.y - next_scroll,
                    rect.w,
                    rect.h,
                );
                if let Some(old) = self.gallery.transition.replace(GalleryTransition {
                    opening_viewer: false,
                    target_entry_idx: returning_entry_idx,
                    target_filtered_idx: Some(f_idx),
                    image,
                    from_rect,
                    to_rect,
                    start_progress: start_p,
                }) {
                    self.retired_images.retire(old.image);
                }
            }
        } else {
            self.gallery.view_transition.set_target(0.0);
            if let Some((image, _)) = from_image_and_rect {
                self.retired_images.retire(image);
            }
            if let Some(old) = self.gallery.transition.take() {
                self.retired_images.retire(old.image);
            }
        }

        self.gallery.invalidate_schedule();
        self.schedule_gallery_visible_thumbs(true);
        self.sync_native_hand_cursor();
        cx.notify();
    }

    pub fn navigate_folder_with_history(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if self.current_dir.as_deref() == Some(dir.as_path()) {
            return;
        }
        if let Some(prev) = self.current_dir.clone() {
            self.gallery.folder_back_stack.push(prev);
            if self.gallery.folder_back_stack.len() > 32 {
                self.gallery.folder_back_stack.remove(0);
            }
        }
        self.gallery.folder_forward_stack.clear();
        self.open_path(&dir, cx);
    }

    pub fn gallery_go_back(&mut self, cx: &mut Context<Self>) {
        let Some(prev) = self.gallery.folder_back_stack.pop() else {
            return;
        };
        if let Some(cur) = self.current_dir.clone() {
            self.gallery.folder_forward_stack.push(cur);
        }
        self.open_path(&prev, cx);
    }

    pub fn gallery_go_forward(&mut self, cx: &mut Context<Self>) {
        let Some(next) = self.gallery.folder_forward_stack.pop() else {
            return;
        };
        if let Some(cur) = self.current_dir.clone() {
            self.gallery.folder_back_stack.push(cur);
        }
        self.open_path(&next, cx);
    }

    /// Full keyboard handling while in Gallery Mode (arrows, Shift+arrows, PgUp/PgDn, Home/End,
    /// Enter/Space, Ctrl+A, Delete, F2, Ctrl+/-/0 zoom, history Backspace/Alt+Arrows, type-ahead).
    pub fn handle_gallery_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;
        let alt = ev.keystroke.modifiers.alt;

        match key {
            "escape" => {
                if self.settings_presence.is_open() {
                    self.active_text_input = crate::app::ActiveTextInput::None;
                    self.settings_presence.close();
                } else if self.first_run_presence.is_open() {
                    self.config.first_run_prompt_completed = true;
                    self.persist_config();
                    self.first_run_presence.close();
                } else if self.menu_presence.is_open() {
                    self.close_menus(cx);
                } else if !self.gallery.selected_entries.is_empty() {
                    self.gallery.clear_selection();
                } else if !self.gallery.type_ahead.is_empty() {
                    self.gallery.type_ahead.clear();
                    self.gallery.type_ahead_at = None;
                } else if self.is_fullscreen {
                    window.toggle_fullscreen();
                    self.is_fullscreen = false;
                }
                cx.notify();
            }
            "a" if ctrl => {
                self.gallery.selected_entries =
                    self.gallery.filtered_indices.iter().copied().collect();
                cx.notify();
            }
            "c" if ctrl => {
                self.copy_gallery_selection_files(cx);
            }
            "o" if ctrl && shift => self.open_folder_picker(cx),
            "o" if ctrl => self.open_file_picker(cx),
            "," if ctrl => self.open_settings_modal(cx),
            "=" | "+" if ctrl => self.step_gallery_thumb_size(1, None, cx),
            "-" if ctrl => self.step_gallery_thumb_size(-1, None, cx),
            "0" if ctrl => {
                self.set_gallery_thumb_size_anchored(GALLERY_DEFAULT_SIZE as f32, None, true, cx);
            }
            "left" if alt => self.gallery_go_back(cx),
            "right" if alt => self.gallery_go_forward(cx),
            "backspace" if !ctrl && !alt => {
                if !self.gallery.type_ahead.is_empty() {
                    self.gallery.type_ahead.pop();
                    self.gallery.type_ahead_at = Some(Instant::now());
                    cx.notify();
                } else if !self.gallery.folder_back_stack.is_empty() {
                    self.gallery_go_back(cx);
                } else if let Some(parent) = self
                    .current_dir
                    .as_ref()
                    .and_then(|d| d.parent())
                    .map(Path::to_path_buf)
                {
                    self.navigate_folder_with_history(parent, cx);
                }
            }
            "left" | "right" | "up" | "down" | "pageup" | "pagedown" | "home" | "end" => {
                if self.gallery.filtered_indices.is_empty() {
                    return;
                }
                let dir = match key {
                    "left" => GridNavDir::Left,
                    "right" => GridNavDir::Right,
                    "up" => GridNavDir::Up,
                    "down" => GridNavDir::Down,
                    "pageup" => GridNavDir::PageUp,
                    "pagedown" => GridNavDir::PageDown,
                    "home" => GridNavDir::Home,
                    _ => GridNavDir::End,
                };
                self.ensure_gallery_layout();
                let vp_h = self.gallery_viewport_height();
                let prev_f = self.gallery.focus_filtered_idx;
                let next_f = self.gallery.layout.navigate(prev_f, dir, vp_h);
                self.gallery.focus_filtered_idx = next_f;
                if shift {
                    let anchor = self.gallery.selection_anchor.unwrap_or(prev_f);
                    self.gallery.selection_anchor = Some(anchor);
                    let lo = anchor.min(next_f);
                    let hi = anchor.max(next_f);
                    self.gallery.selected_entries.clear();
                    for f in lo..=hi {
                        if let Some(&e_idx) = self.gallery.filtered_indices.get(f) {
                            self.gallery.selected_entries.insert(e_idx);
                        }
                    }
                }
                let next_scroll = self.gallery.layout.scroll_for_index_visible(
                    next_f,
                    self.gallery.scroll_y.target(),
                    vp_h,
                    24.0,
                );
                if self.config.reduced_motion {
                    self.gallery.scroll_y.snap_to(next_scroll);
                } else {
                    self.gallery.scroll_y.set_target(next_scroll);
                }
                self.schedule_gallery_visible_thumbs(false);
                cx.notify();
            }
            "enter" | "space" => {
                self.open_focused_gallery_item(cx);
            }
            "g" if !ctrl && !shift && !alt => {
                self.open_focused_gallery_item(cx);
            }
            "delete" => self.request_delete_gallery_selection(cx),
            "f2" => {
                if let Some(&entry_idx) = self
                    .gallery
                    .filtered_indices
                    .get(self.gallery.focus_filtered_idx)
                {
                    self.state.current_index = entry_idx;
                    self.open_rename_modal(cx);
                }
            }
            "f1" | "?" => {
                self.close_menus(cx);
                self.shortcuts_presence.open();
                cx.notify();
            }
            "/" if shift => {
                self.close_menus(cx);
                self.shortcuts_presence.open();
                cx.notify();
            }
            "f11" => {
                window.toggle_fullscreen();
                self.is_fullscreen = !self.is_fullscreen;
                cx.notify();
            }
            _ if !ctrl && !alt => {
                // Type-ahead quick jump by filename prefix (resets after 1.1s pause)
                let typed = ev
                    .keystroke
                    .key_char
                    .as_deref()
                    .unwrap_or(key);
                let mut chars = typed.chars();
                if let Some(ch) = chars.next()
                    && chars.next().is_none()
                    && (ch.is_alphanumeric() || ch == '_' || ch == '-')
                {
                    let now = Instant::now();
                    if self
                        .gallery
                        .type_ahead_at
                        .is_none_or(|t| now.saturating_duration_since(t) > Duration::from_millis(900))
                    {
                        self.gallery.type_ahead.clear();
                    }
                    self.gallery.type_ahead.push(ch.to_ascii_lowercase());
                    self.gallery.type_ahead_at = Some(now);
                    let needle = self.gallery.type_ahead.clone();
                    let found = self
                        .gallery
                        .filtered_indices
                        .iter()
                        .position(|&e_idx| {
                            self.state.entries[e_idx]
                                .display_name()
                                .to_ascii_lowercase()
                                .starts_with(&needle)
                        })
                        .or_else(|| {
                            self.gallery.filtered_indices.iter().position(|&e_idx| {
                                self.state.entries[e_idx]
                                    .display_name()
                                    .to_ascii_lowercase()
                                    .contains(&needle)
                            })
                        });
                    if let Some(f_idx) = found {
                        self.gallery.focus_filtered_idx = f_idx;
                        self.ensure_gallery_layout();
                        let vp_h = self.gallery_viewport_height();
                        let scroll = self.gallery.layout.scroll_to_center_index(f_idx, vp_h);
                        if self.config.reduced_motion {
                            self.gallery.scroll_y.snap_to(scroll);
                        } else {
                            self.gallery.scroll_y.set_target(scroll);
                        }
                        self.schedule_gallery_visible_thumbs(false);
                    }
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    /// Unified collapsible left folder sidebar shared across both Gallery and Viewer modes.
    /// Smoothly reveals/hides via `sidebar_presence` without squashing inner labels.
    pub(crate) fn render_gallery_sidebar(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.gallery.sidebar_presence.progress();
        let in_gallery = self.is_gallery_mode();
        let nav_accent = palette.accent;
        let active_pill_bg = with_alpha(palette.accent, if palette.is_dark { 0.22 } else { 0.14 });

        let mut subfolders_list = div().flex().flex_col().gap(px(2.0));
        for (i, sub) in self.gallery.subfolders.iter().take(12).enumerate() {
            let name = sub
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("文件夹")
                .to_owned();
            let target = sub.clone();
            let hover_bg = palette.pill_hover;
            subfolders_list = subfolders_list.child(
                div()
                    .id(("gal-sub", i))
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .text_color(palette.text_secondary)
                    .hover(move |s| s.bg(hover_bg).text_color(palette.text_primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate_folder_with_history(target.clone(), cx);
                    }))
                    .child(svg_icon(icons::ICON_FOLDER, 14.0, palette.text_muted))
                    .child(div().min_w_0().truncate().child(name)),
            );
        }

        let mut recent_list = div().flex().flex_col().gap(px(2.0));
        for (i, dir) in self.config.recent_folders.iter().enumerate() {
            let is_cur = self.current_dir.as_deref() == Some(dir.as_path());
            let name = dir
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| dir.display().to_string());
            let target = dir.clone();
            let hover_bg = palette.pill_hover;
            recent_list = recent_list.child(
                div()
                    .id(("gal-recent", i))
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .bg(if is_cur {
                        active_pill_bg
                    } else {
                        rgba(0x00000000).into()
                    })
                    .text_size(px(12.5))
                    .text_color(if is_cur {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    })
                    .hover(move |s| s.bg(hover_bg).text_color(palette.text_primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.current_dir.as_deref() == Some(target.as_path()) {
                            this.return_to_gallery(cx);
                        } else {
                            this.navigate_folder_with_history(target.clone(), cx);
                        }
                    }))
                    .child(svg_icon(
                        icons::ICON_FOLDER,
                        14.0,
                        if is_cur { nav_accent } else { palette.text_muted },
                    ))
                    .child(div().min_w_0().truncate().child(name)),
            );
        }

        let inner = div()
            .w(px(212.0))
            .h_full()
            .px(px(10.0))
            .py(px(8.0))
            .flex()
            .flex_col()
            .justify_between()
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    // Primary nav pills
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child({
                                let hover_bg = palette.pill_hover;
                                let tp = palette.text_primary;
                                div()
                                    .id("gal-nav-home")
                                    .h(px(36.0))
                                    .px(px(12.0))
                                    .rounded(px(10.0))
                                    .bg(if in_gallery {
                                        active_pill_bg
                                    } else {
                                        rgba(0x00000000).into()
                                    })
                                    .border_1()
                                    .border_color(if in_gallery {
                                        with_alpha(nav_accent, 0.42)
                                    } else {
                                        rgba(0x00000000).into()
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .text_size(px(13.0))
                                    .font_weight(if in_gallery {
                                        gpui::FontWeight::MEDIUM
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(if in_gallery {
                                        palette.text_primary
                                    } else {
                                        palette.text_secondary
                                    })
                                    .when(!in_gallery, |el| {
                                        el.cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg).text_color(tp))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.return_to_gallery(cx);
                                            }))
                                    })
                                    .child(svg_icon(
                                        icons::ICON_GRID,
                                        15.5,
                                        if in_gallery {
                                            nav_accent
                                        } else {
                                            palette.text_muted
                                        },
                                    ))
                                    .child("图库")
                            })
                            .child(
                                div()
                                    .id("gal-nav-open-folder")
                                    .h(px(36.0))
                                    .px(px(12.0))
                                    .rounded(px(10.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .cursor_pointer()
                                    .text_size(px(13.0))
                                    .text_color(palette.text_secondary)
                                    .hover({
                                        let h = palette.pill_hover;
                                        let tp = palette.text_primary;
                                        move |s| s.bg(h).text_color(tp)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_folder_picker(cx);
                                    }))
                                    .child(svg_icon(icons::ICON_FOLDER_OPEN, 15.5, palette.text_muted))
                                    .child("打开文件夹..."),
                            ),
                    )
                    // Subfolders section (only when current directory has child folders)
                    .when(!self.gallery.subfolders.is_empty(), |col| {
                        col.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .px(px(10.0))
                                        .text_size(px(11.0))
                                        .text_color(palette.text_muted)
                                        .child(format!("子文件夹 ({})", self.gallery.subfolders.len())),
                                )
                                .child(subfolders_list),
                        )
                    })
                    // Recent folders section
                    .when(!self.config.recent_folders.is_empty(), |col| {
                        col.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .px(px(10.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .text_size(px(11.0))
                                        .text_color(palette.text_muted)
                                        .child(svg_icon(icons::ICON_CLOCK, 11.5, palette.text_muted))
                                        .child("最近打开"),
                                )
                                .child(recent_list),
                        )
                    }),
            )
            // Bottom pinned Settings entry
            .child(
                div()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id("gal-nav-settings")
                            .h(px(36.0))
                            .px(px(12.0))
                            .rounded(px(10.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .text_size(px(13.0))
                            .text_color(palette.text_secondary)
                            .hover({
                                let h = palette.pill_hover;
                                let tp = palette.text_primary;
                                move |s| s.bg(h).text_color(tp)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_settings_modal(cx);
                            }))
                            .child(svg_icon(icons::ICON_SETTINGS, 15.5, palette.text_muted))
                            .child("设置"),
                    ),
            );

        div()
            .id("gallery-sidebar")
            .w(px(212.0 * p))
            .flex_shrink_0()
            .h_full()
            .overflow_hidden()
            .opacity(p)
            .child(inner)
    }

    pub(crate) fn render_gallery_viewport(
        &mut self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.ensure_gallery_layout();
        self.schedule_gallery_visible_thumbs(false);

        let vp_bounds_sink = Arc::clone(&self.gallery.viewport_bounds);
        let sb_bounds_sink = Arc::clone(&self.gallery.scrollbar_bounds);

        // Empty / Welcome / Filtered-Empty states
        if self.gallery.filtered_indices.is_empty() {
            let is_filtered_empty = !self.state.entries.is_empty();
            let is_scanning = self.is_scanning();
            return div()
                .id("gallery-viewport-empty")
                .size_full()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    canvas(
                        move |bounds, _window, _cx| {
                            *vp_bounds_sink.lock() = (
                                f32::from(bounds.origin.x),
                                f32::from(bounds.origin.y),
                                f32::from(bounds.size.width).max(1.0),
                                f32::from(bounds.size.height).max(1.0),
                            );
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(
                    div()
                        .max_w(px(420.0))
                        .p(px(28.0))
                        .rounded(px(16.0))
                        .bg(with_alpha(palette.surface, 0.72))
                        .border_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .size(px(48.0))
                                .rounded(px(12.0))
                                .bg(palette.accent_soft)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(svg_icon(
                                    if is_filtered_empty {
                                        icons::ICON_GRID
                                    } else {
                                        icons::ICON_FOLDER_OPEN
                                    },
                                    24.0,
                                    palette.accent,
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(16.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(if is_scanning {
                                    "正在扫描文件夹..."
                                } else if is_filtered_empty {
                                    "当前筛选条件下没有匹配文件"
                                } else if self.current_dir.is_some() {
                                    "此文件夹中没有支持的图片或视频"
                                } else {
                                    "欢迎使用 Aperturea 图库"
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(palette.text_secondary)
                                .child(if is_scanning {
                                    "即将铺出缩略图网格，无需等待全部解码完成"
                                } else if is_filtered_empty {
                                    "切换回「全部」即可查看文件夹中的其他媒体文件"
                                } else {
                                    "选择文件夹或直接将文件夹 / 照片拖入窗口即可瞬间浏览"
                                }),
                        )
                        .when(!is_scanning, |box_el| {
                            box_el.child(
                                div()
                                    .mt(px(6.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .when(is_filtered_empty, |row| {
                                        row.child(
                                            primary_button(
                                                "gal-reset-filter-cta",
                                                "显示全部文件",
                                                None,
                                                palette,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.set_gallery_filter(GalleryFilter::All, cx);
                                            })),
                                        )
                                    })
                                    .when(!is_filtered_empty, |row| {
                                        row.child(
                                            primary_button(
                                                "gal-open-folder-cta",
                                                "打开文件夹",
                                                Some(icons::ICON_FOLDER_OPEN),
                                                palette,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.open_folder_picker(cx);
                                            })),
                                        )
                                        .child(
                                            pill_button(
                                                "gal-open-file-cta",
                                                "打开单张图片",
                                                Some(icons::ICON_IMAGE_DIM),
                                                None,
                                                false,
                                                palette,
                                            )
                                            .h(px(32.0))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.open_file_picker(cx);
                                            })),
                                        )
                                    }),
                            )
                        }),
                );
        }

        let vp_h = self.gallery_viewport_height();
        let scroll_y = self.gallery.scroll_y.value();
        let total_h = self.gallery.layout.total_height();
        let max_scroll = self.gallery.layout.max_scroll(vp_h);
        let overscan = dynamic_overscan_rows(self.gallery.scroll_velocity);
        let vis_items = self
            .gallery
            .layout
            .visible_items(scroll_y, vp_h, overscan);
        let radius = self.gallery.layout.radius();
        let fast_scrolling = self.gallery.is_fast_scrolling();
        let desired_tier = select_thumb_tier(
            self.gallery.thumb_size_live,
            self.display_scale_factor,
            fast_scrolling,
        );
        let any_selected = !self.gallery.selected_entries.is_empty();
        let card_accent = palette.accent;

        let mut grid_layer = div()
            .id("gallery-grid-layer")
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .overflow_hidden()
            // Scroll wheel (smooth spring) / Precision touchpad (1:1) / Ctrl+Wheel (cursor-anchored icon zoom!)
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _window, cx| {
                if this.has_blocking_overlay() {
                    return;
                }
                cx.stop_propagation();
                if ev.modifiers.control {
                    let dy = match ev.delta {
                        ScrollDelta::Lines(p) => p.y,
                        ScrollDelta::Pixels(p) => f32::from(p.y) / 40.0,
                    };
                    if dy.abs() > 0.05 {
                        let step = if dy > 0.0 { 1 } else { -1 };
                        this.step_gallery_thumb_size(
                            step,
                            Some((f32::from(ev.position.x), f32::from(ev.position.y))),
                            cx,
                        );
                    }
                    return;
                }
                let (delta_y, immediate) = match ev.delta {
                    ScrollDelta::Lines(p) => (-p.y * 54.0, false),
                    ScrollDelta::Pixels(p) => (-f32::from(p.y) * 1.15, true),
                };
                if delta_y.abs() > 0.25 {
                    this.scroll_gallery_by(delta_y, immediate, cx);
                }
            }))
            // Left-drag on empty gutter begins marquee box selection; click clears selection
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                    this.active_tooltip = None;
                    if this.menu_presence.is_open() {
                        this.close_menus(cx);
                    }
                    let wx = f32::from(ev.position.x);
                    let wy = f32::from(ev.position.y);
                    let (vp_left, vp_top, _, _) = *this.gallery.viewport_bounds.lock();
                    this.gallery.marquee_origin_window = Some((wx, wy));
                    this.gallery.marquee_origin_content =
                        Some((wx - vp_left, (wy - vp_top) + this.gallery.scroll_y.value()));
                    this.gallery.marquee_current_window = Some((wx, wy));
                    this.gallery.marquee_engaged = false;
                    if ev.modifiers.control {
                        this.gallery.marquee_base_selection =
                            this.gallery.selected_entries.clone();
                    } else {
                        this.gallery.marquee_base_selection.clear();
                        this.gallery.clear_selection();
                    }
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    move |bounds, _window, _cx| {
                        *vp_bounds_sink.lock() = (
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width).max(1.0),
                            f32::from(bounds.size.height).max(1.0),
                        );
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        self.gallery.viewport_measured = true;

        // Materialize strictly visible cards + dynamic overscan
        let (vp_left_now, vp_top_now) = self.canvas_origin;
        let highlight_state = self.gallery.return_highlight.map(|(idx, since)| {
            let frac = 1.0 - (since.elapsed().as_secs_f32() / 1.5).clamp(0.0, 1.0);
            (idx, frac)
        });

        for f_idx in vis_items {
            let entry_idx = self.gallery.filtered_indices[f_idx];
            let entry = self.state.entries[entry_idx].clone();
            let primary = entry.primary_path().to_path_buf();
            let rect = self.gallery.layout.item_rect(f_idx);
            let card_y = rect.y - scroll_y;
            let card_window_rect = (vp_left_now + rect.x, vp_top_now + card_y, rect.w, rect.h);

            // Resolve best available GPU texture (exact/higher tier -> lower-tier fallback -> RAM cache upload)
            let mut thumb_img: Option<Arc<RenderImage>> = None;
            if let Some((cached_tier, handle)) = self.gallery.thumbs.get(&primary) {
                thumb_img = Some(Arc::clone(handle));
                if cached_tier < desired_tier {
                    let (ram_hit, _) = self.cache.get_thumbnail_for_tier(&primary, desired_tier);
                    if let Some((ram_tier, frame)) = ram_hit
                        && ram_tier > cached_tier
                    {
                        if frame.orig_width > 0 && frame.orig_height > 0 {
                            self.gallery
                                .orig_dims
                                .insert(primary.clone(), (frame.orig_width, frame.orig_height));
                        }
                        let ar = if frame.orig_height > 0 {
                            (frame.orig_width as f32 / frame.orig_height as f32).clamp(0.25, 4.0)
                        } else {
                            (frame.width.max(1) as f32 / frame.height.max(1) as f32)
                                .clamp(0.25, 4.0)
                        };
                        if self.gallery.aspect_ratios.insert(primary.clone(), ar) != Some(ar) {
                            self.gallery.aspect_version =
                                self.gallery.aspect_version.wrapping_add(1);
                        }
                        let image = frame_to_render_image(&frame);
                        let bytes = frame.bgra_pixels.len();
                        for evicted in self.gallery.thumbs.insert(
                            primary.clone(),
                            ram_tier,
                            Arc::clone(&image),
                            bytes,
                        ) {
                            self.retired_images.retire(evicted);
                        }
                        thumb_img = Some(image);
                    }
                }
            } else {
                let (ram_hit, _) = self.cache.get_thumbnail_for_tier(&primary, desired_tier);
                if let Some((ram_tier, frame)) = ram_hit {
                    if frame.orig_width > 0 && frame.orig_height > 0 {
                        self.gallery
                            .orig_dims
                            .insert(primary.clone(), (frame.orig_width, frame.orig_height));
                    }
                    let ar = if frame.orig_height > 0 {
                        (frame.orig_width as f32 / frame.orig_height as f32).clamp(0.25, 4.0)
                    } else {
                        (frame.width.max(1) as f32 / frame.height.max(1) as f32).clamp(0.25, 4.0)
                    };
                    if self.gallery.aspect_ratios.insert(primary.clone(), ar) != Some(ar) {
                        self.gallery.aspect_version = self.gallery.aspect_version.wrapping_add(1);
                    }
                    let image = frame_to_render_image(&frame);
                    let bytes = frame.bgra_pixels.len();
                    for evicted in self.gallery.thumbs.insert(
                        primary.clone(),
                        ram_tier,
                        Arc::clone(&image),
                        bytes,
                    ) {
                        self.retired_images.retire(evicted);
                    }
                    thumb_img = Some(image);
                } else if let Some(film_hit) = self.thumb_images.get(&primary) {
                    thumb_img = Some(Arc::clone(film_hit));
                }
            }

            // Video duration badge (lazy background ffprobe, zero UI stall)
            let video_duration_label = if entry.is_video() {
                if let Some(probe) = lumaview_media::get_cached_probe(&primary) {
                    Some(
                        probe
                            .duration_ms
                            .map(format_short_duration)
                            .unwrap_or_else(|| entry.primary_ext_label.clone()),
                    )
                } else {
                    if self.video_probes_in_flight.insert(primary.clone()) {
                        let probe_path = primary.clone();
                        let job = cx.background_spawn(async move {
                            let _ = lumaview_media::probe_cached(&probe_path);
                            probe_path
                        });
                        cx.spawn(async move |this, cx| {
                            let finished = job.await;
                            let _ = this.update(cx, |app, cx| {
                                app.video_probes_in_flight.remove(&finished);
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    Some(entry.primary_ext_label.clone())
                }
            } else {
                None
            };

            let is_selected = self.gallery.selected_entries.contains(&entry_idx);
            let is_hovered = self.gallery.hovered_filtered_idx == Some(f_idx);
            let is_focused = self.gallery.focus_filtered_idx == f_idx;
            let is_pressed = self.gallery.pressed_entry == Some(entry_idx);
            let hidden_for_transition = self
                .gallery
                .transition
                .as_ref()
                .is_some_and(|tr| tr.target_entry_idx == entry_idx);
            let return_pulse = highlight_state
                .filter(|(idx, _)| *idx == entry_idx)
                .map(|(_, frac)| frac)
                .unwrap_or(0.0);
            let is_failed = thumb_img.is_none() && self.gallery.failed_thumbs.contains(&primary);

            let card_bg = if palette.is_dark {
                rgb(0x1E222E)
            } else {
                rgb(0xE8EDF4)
            };
            let border_w = if is_selected || return_pulse > 0.05 {
                2.5
            } else if is_focused || is_hovered {
                1.5
            } else {
                1.0
            };
            let border_color: gpui::Hsla = if is_selected {
                card_accent.into()
            } else if return_pulse > 0.05 {
                with_alpha(card_accent, 0.45 + 0.55 * return_pulse)
            } else if is_hovered {
                with_alpha(card_accent, 0.72)
            } else if is_focused {
                with_alpha(card_accent, 0.55)
            } else {
                palette.border_subtle.into()
            };

            let raw_badge = if entry.is_paired() {
                Some("RAW+JPG".to_owned())
            } else if entry.has_raw() {
                Some(entry.primary_ext_label.clone())
            } else {
                None
            };
            let show_check = is_hovered || is_selected || any_selected;
            let show_name_scrim = (is_hovered || thumb_img.is_none()) && rect.w >= 84.0;
            let file_name = entry.display_name().to_owned();
            let ext_upper = entry.primary_ext_label.clone();

            let mut card = div()
                .id(("gal-card", entry_idx))
                .absolute()
                .left(px(rect.x))
                .top(px(card_y))
                .w(px(rect.w))
                .h(px(rect.h))
                .rounded(px(radius))
                .overflow_hidden()
                .bg(card_bg)
                .border(px(border_w))
                .border_color(border_color)
                .when(is_pressed, |el| el.opacity(0.84))
                .when(hidden_for_transition, |el| el.opacity(0.0))
                .cursor_pointer()
                .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                    if *hovered {
                        this.gallery.hovered_filtered_idx = Some(f_idx);
                    } else if this.gallery.hovered_filtered_idx == Some(f_idx) {
                        this.gallery.hovered_filtered_idx = None;
                    }
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.active_tooltip = None;
                        if this.menu_presence.is_open() {
                            this.close_menus(cx);
                        }
                        let ctrl = ev.modifiers.control;
                        let shift = ev.modifiers.shift;
                        this.gallery.focus_filtered_idx = f_idx;

                        if shift {
                            let anchor = this.gallery.selection_anchor.unwrap_or(f_idx);
                            this.gallery.selection_anchor = Some(anchor);
                            let lo = anchor.min(f_idx);
                            let hi = anchor.max(f_idx);
                            if !ctrl {
                                this.gallery.selected_entries.clear();
                            }
                            for idx_f in lo..=hi {
                                if let Some(&e_i) = this.gallery.filtered_indices.get(idx_f) {
                                    this.gallery.selected_entries.insert(e_i);
                                }
                            }
                            cx.notify();
                            return;
                        }
                        if ctrl {
                            if !this.gallery.selected_entries.remove(&entry_idx) {
                                this.gallery.selected_entries.insert(entry_idx);
                            }
                            this.gallery.selection_anchor = Some(f_idx);
                            cx.notify();
                            return;
                        }
                        // Natural desktop drag-vs-click physics on EVERY card:
                        // - Press & slide >= 8px in ANY direction (left/right/out) -> native OLE copy drag to Desktop/Explorer/WeChat!
                        // - Press & release (< 8px travel) -> clean single-click opens directly in Viewer!
                        let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                        if let Some(entry) = this.state.entries.get(entry_idx).cloned() {
                            this.prewarm_standalone_raw_drag_export(&entry);
                        }
                        this.gallery.pressed_entry = Some(entry_idx);
                        this.gallery.card_drag_candidate = Some(CardDragCandidate {
                            entry_idx,
                            filtered_idx: f_idx,
                            origin: pos,
                            card_rect: card_window_rect,
                        });
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.active_tooltip = None;
                        this.gallery.focus_filtered_idx = f_idx;
                        this.gallery.context_target_entry = Some(entry_idx);
                        this.state.current_index = entry_idx;
                        if !this.gallery.selected_entries.contains(&entry_idx) {
                            this.gallery.selected_entries.clear();
                            this.gallery.selection_anchor = Some(f_idx);
                        }
                        this.context_menu_pos =
                            (f32::from(ev.position.x), f32::from(ev.position.y));
                        this.open_menu(ActiveMenu::GalleryContextMenu, cx);
                    }),
                );

            // Card media content: in Masonry/Justified the box already matches the photo's true
            // original aspect ratio so Cover renders 100% uncropped edge-to-edge with zero bars!
            if let Some(image) = thumb_img {
                card = card.child(img(image).size_full().object_fit(ObjectFit::Cover));
            } else if is_failed {
                card = card.child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(4.0))
                        .child(svg_icon(icons::ICON_FILE_BROKEN, 24.0, palette.text_muted))
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(palette.pill_bg)
                                .text_size(px(10.5))
                                .text_color(palette.text_secondary)
                                .child(ext_upper),
                        ),
                );
            } else {
                // Lightweight calm skeleton card (zero full-screen spinner!)
                card = card.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(svg_icon(
                            icons::ICON_IMAGE_DIM,
                            (rect.w * 0.22).clamp(16.0, 28.0),
                            with_alpha(palette.text_muted, 0.35).into(),
                        )),
                );
            }

            // Subtle hover brighten wash
            if is_hovered && !is_selected {
                card = card.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(rgba(0xFFFFFF0D)),
                );
            }

            // Top-left RAW / RAW+JPG badge
            if let Some(badge) = raw_badge
                && rect.w >= 92.0
            {
                card = card.child(
                    div()
                        .absolute()
                        .top(px(6.0))
                        .left(px(6.0))
                        .px(px(5.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(rgba(0x0E1118CC))
                        .text_size(px(9.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(0xF1F5F9))
                        .child(badge),
                );
            }

            // Top-right selection checkbox (clicking toggles selection WITHOUT opening Viewer!)
            if show_check {
                let check_size = if rect.w < 100.0 { 18.0 } else { 22.0 };
                card = card.child(
                    div()
                        .id(("gal-chk", entry_idx))
                        .absolute()
                        .top(px(6.0))
                        .right(px(6.0))
                        .size(px(check_size))
                        .rounded_full()
                        .bg(if is_selected {
                            card_accent
                        } else {
                            rgba(0x0B0E14A8)
                        })
                        .border(px(1.5))
                        .border_color(if is_selected {
                            card_accent
                        } else {
                            rgb(0xE2E8F0)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev: &MouseDownEvent, _window, cx| {
                                cx.stop_propagation();
                                if !this.gallery.selected_entries.remove(&entry_idx) {
                                    this.gallery.selected_entries.insert(entry_idx);
                                }
                                this.gallery.selection_anchor = Some(f_idx);
                                this.gallery.focus_filtered_idx = f_idx;
                                cx.notify();
                            }),
                        )
                        .when(is_selected, |c| {
                            c.child(svg_icon(icons::ICON_CHECK, check_size * 0.58, rgb(0xFFFFFF)))
                        }),
                );
            }

            // Bottom-left video duration badge
            if let Some(dur) = video_duration_label {
                card = card.child(
                    div()
                        .absolute()
                        .bottom(px(if show_name_scrim { 24.0 } else { 6.0 }))
                        .left(px(6.0))
                        .px(px(5.5))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(rgba(0x0B0E14CC))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(svg_icon(icons::ICON_PLAY, 9.0, rgb(0xF8FAFC)))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb(0xF8FAFC))
                                .child(dur),
                        ),
                );
            }

            // Bottom filename scrim (on hover or while placeholder is loading)
            if show_name_scrim {
                card = card.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .px(px(7.0))
                        .py(px(4.0))
                        .bg(rgba(0x0B0E16B8))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(rgb(0xF1F5F9))
                                .child(file_name),
                        ),
                );
            }

            grid_layer = grid_layer.child(card);
        }

        // Marquee box selection overlay
        if self.gallery.marquee_engaged
            && let (Some(orig_c), Some(cur_w)) = (
                self.gallery.marquee_origin_content,
                self.gallery.marquee_current_window,
            )
        {
            let x1 = orig_c.0;
            let y1 = orig_c.1 - scroll_y;
            let x2 = cur_w.0 - vp_left_now;
            let y2 = cur_w.1 - vp_top_now;
            let left = x1.min(x2);
            let top = y1.min(y2);
            let w = (x1 - x2).abs().max(2.0);
            let h = (y1 - y2).abs().max(2.0);
            grid_layer = grid_layer.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(w))
                    .h(px(h))
                    .rounded(px(4.0))
                    .bg(with_alpha(card_accent, 0.18))
                    .border_1()
                    .border_color(card_accent),
            );
        }

        // Type-ahead filename search pill (top-right inside grid viewport)
        if !self.gallery.type_ahead.is_empty() {
            grid_layer = grid_layer.child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .right(px(14.0))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .bg(with_alpha(palette.surface_elevated, 0.94))
                    .border_1()
                    .border_color(card_accent)
                    .shadow_md()
                    .text_size(px(12.0))
                    .text_color(palette.text_primary)
                    .child(format!("定位: {}", self.gallery.type_ahead)),
            );
        }

        // Multi-selection floating action bar
        let sel_count = self.gallery.selected_entries.len();
        if sel_count > 0 {
            let bar = div()
                .id("gal-selection-bar")
                .px(px(14.0))
                .py(px(7.0))
                .rounded(px(12.0))
                .bg(with_alpha(palette.surface_elevated, 0.96))
                .border_1()
                .border_color(palette.border)
                .shadow_lg()
                .flex()
                .items_center()
                .gap(px(8.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .child(format!("已选 {sel_count} 项")),
                )
                .child(
                    div()
                        .w(px(1.0))
                        .h(px(16.0))
                        .bg(palette.border_subtle),
                )
                .child(
                    pill_button("gal-sel-copy-files", "复制文件 (Ctrl+C)", Some(icons::ICON_COPY), None, false, palette)
                        .h(px(28.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.copy_gallery_selection_files(cx);
                        })),
                )
                .child(
                    pill_button("gal-sel-copy-paths", "复制路径", Some(icons::ICON_LINK_PATH), None, false, palette)
                        .h(px(28.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let mut indices: Vec<usize> =
                                this.gallery.selected_entries.iter().copied().collect();
                            indices.sort_unstable();
                            let text: String = indices
                                .iter()
                                .filter_map(|&i| this.state.entries.get(i))
                                .map(|e| e.primary_path().display().to_string())
                                .collect::<Vec<_>>()
                                .join("\r\n");
                            if !text.is_empty()
                                && let Ok(mut cb) = arboard::Clipboard::new()
                            {
                                let _ = cb.set_text(text);
                                this.show_toast(
                                    format!("已复制 {} 个文件路径到剪贴板", indices.len()),
                                    Some(this.palette().accent),
                                    cx,
                                );
                            }
                        })),
                )
                .child(
                    pill_button("gal-sel-reveal", "显示位置", Some(icons::ICON_FOLDER), None, false, palette)
                        .h(px(28.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(&first_idx) = this.gallery.selected_entries.iter().min()
                                && let Some(entry) = this.state.entries.get(first_idx)
                            {
                                let _ = reveal_in_explorer(entry.primary_path());
                            }
                            let _ = cx;
                        })),
                )
                .child(
                    danger_button("gal-sel-delete", "移入回收站", palette)
                        .h(px(28.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_delete_gallery_selection(cx);
                        })),
                )
                .child(
                    pill_button("gal-sel-clear", "取消", None, None, false, palette)
                        .h(px(28.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.gallery.clear_selection();
                            cx.notify();
                        })),
                );

            grid_layer = grid_layer.child(
                div()
                    .absolute()
                    .bottom(px(14.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(bar),
            );
        }

        // Right-edge interactive scrub scrollbar + floating position/date HUD while scrubbing
        let scrollable = max_scroll > 1.0;
        let thumb_frac = (vp_h / total_h.max(1.0)).clamp(0.05, 1.0);
        let (_, _, sb_h_measured) = *self.gallery.scrollbar_bounds.lock();
        let sb_h = if sb_h_measured > 40.0 {
            sb_h_measured
        } else {
            (vp_h - 12.0).max(40.0)
        };
        let thumb_h = (sb_h * thumb_frac).max(34.0).min(sb_h);
        let scroll_ratio = if scrollable {
            (scroll_y / max_scroll).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let thumb_top = scroll_ratio * (sb_h - thumb_h).max(0.0);

        let show_scrub_hud = self.gallery.scrollbar_dragging && scrollable;
        let scrub_hud_label = if show_scrub_hud {
            let count = self.gallery.filtered_indices.len();
            let approx_f = ((scroll_ratio * (count.saturating_sub(1) as f32)).round() as usize)
                .min(count.saturating_sub(1));
            let ym = self
                .gallery
                .filtered_indices
                .get(approx_f)
                .and_then(|&e_idx| self.state.entries.get(e_idx))
                .map(|e| format_year_month_from_unix(e.mtime_secs))
                .unwrap_or_default();
            if ym.is_empty() {
                format!("第 {} / {} 项", approx_f + 1, count)
            } else {
                format!("第 {} / {} 项 · {}", approx_f + 1, count, ym)
            }
        } else {
            String::new()
        };

        div()
            .id("gallery-viewport-wrap")
            .size_full()
            .relative()
            .flex()
            .child(grid_layer)
            .when(scrollable, |wrap| {
                wrap.child(
                    div()
                        .id("gallery-scrollbar")
                        .w(px(14.0))
                        .flex_shrink_0()
                        .h_full()
                        .py(px(6.0))
                        .px(px(3.0))
                        .relative()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                                cx.stop_propagation();
                                this.gallery.scrollbar_dragging = true;
                                this.apply_gallery_scrollbar_scrub(f32::from(ev.position.y), cx);
                            }),
                        )
                        .child(
                            canvas(
                                move |bounds, _window, _cx| {
                                    *sb_bounds_sink.lock() = (
                                        f32::from(bounds.origin.x),
                                        f32::from(bounds.origin.y),
                                        f32::from(bounds.size.height).max(1.0),
                                    );
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            div()
                                .w(px(6.0))
                                .mx_auto()
                                .h_full()
                                .rounded_full()
                                .bg(with_alpha(palette.slider_track, 0.28)),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(px(3.0))
                                .top(px(6.0 + thumb_top))
                                .w(px(if self.gallery.scrollbar_dragging { 8.0 } else { 6.0 }))
                                .h(px(thumb_h))
                                .rounded_full()
                                .bg(if self.gallery.scrollbar_dragging {
                                    card_accent.into()
                                } else {
                                    with_alpha(palette.text_muted, 0.55)
                                }),
                        ),
                )
            })
            .when(show_scrub_hud, |wrap| {
                wrap.child(
                    div()
                        .absolute()
                        .right(px(22.0))
                        .top(px((6.0 + thumb_top + thumb_h * 0.5 - 15.0).clamp(8.0, (vp_h - 38.0).max(8.0))))
                        .px(px(11.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .bg(with_alpha(palette.surface_elevated, 0.96))
                        .border_1()
                        .border_color(card_accent)
                        .shadow_lg()
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .child(scrub_hud_label),
                )
            })
    }

    /// Renders the critically-damped spring-driven shared-element transition overlay:
    /// - Driven by the exact same `view_transition` spring that cross-fades the Gallery & Viewer
    ///   layers and glides the left sidebar, keeping the entire window optically cohesive.
    /// - Uses live `self.canvas_origin` (zero 1-frame layout-callback lag!) for both Viewer and
    ///   Gallery destination rects, and upgrades mid-flight to the crisp HD texture as soon as ready.
    pub(crate) fn render_gallery_transition(&self) -> Option<impl IntoElement + use<>> {
        let tr = self.gallery.transition.as_ref()?;
        let p = self.view_transition_progress();
        let t = tr.progress_t(p);

        let (live_to_rect, live_image) = if tr.opening_viewer {
            if let Some(photo) = self.current_photo.as_ref()
                && self.state.current_index == tr.target_entry_idx
            {
                let (disp_size, pan) = self.single_photo_layout(photo);
                let dpi = self.display_scale_factor.max(1.0);
                let left = self.canvas_origin.0
                    + crate::app::zoom::snap_to_device_px(
                        (self.canvas_size.0 - disp_size.0) * 0.5 + pan.0,
                        dpi,
                    );
                let top = self.canvas_origin.1
                    + crate::app::zoom::snap_to_device_px(
                        (self.canvas_size.1 - disp_size.1) * 0.5 + pan.1,
                        dpi,
                    );
                ((left, top, disp_size.0, disp_size.1), Arc::clone(&photo.render_image))
            } else {
                (tr.to_rect, Arc::clone(&tr.image))
            }
        } else {
            let to_rect = if let Some(f_idx) = tr.target_filtered_idx
                && f_idx < self.gallery.layout.item_count()
            {
                let r = self.gallery.layout.item_rect(f_idx);
                let scroll_y = self.gallery.scroll_y.value();
                (
                    self.canvas_origin.0 + r.x,
                    self.canvas_origin.1 + r.y - scroll_y,
                    r.w,
                    r.h,
                )
            } else {
                tr.to_rect
            };
            (to_rect, Arc::clone(&tr.image))
        };

        let (x, y, w, h) = tr.rect_at_t(t, live_to_rect);
        let radius = lerp(self.gallery.layout.radius(), 0.0, p);
        Some(
            div()
                .id("gallery-transition-overlay")
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .rounded(px(radius))
                .overflow_hidden()
                .child(img(live_image).size_full().object_fit(ObjectFit::Cover)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_timestamp_formats_year_month_accurately() {
        assert_eq!(format_year_month_from_unix(0), "");
        // 2024-06-15 00:00:00 UTC = 1718409600
        assert_eq!(format_year_month_from_unix(1_718_409_600), "2024-06");
        // 2027-01-01 00:00:00 UTC = 1798761600
        assert_eq!(format_year_month_from_unix(1_798_761_600), "2027-01");
    }

    #[test]
    fn breadcrumb_segments_split_windows_and_nested_paths() {
        let segs = breadcrumb_segments(Path::new(r"C:\Photos\2026\Creative Collection"));
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0].0, "C:");
        assert_eq!(segs[3].0, "Creative Collection");
    }

    #[test]
    fn gallery_state_virtualizes_5000_entries_with_bounded_slice() {
        let mut g = GalleryState::new(160, ViewMode::Gallery);
        g.filtered_indices = (0..5_000).collect();
        g.layout = GalleryLayout::Square(SquareGridMetrics::compute(5_000, 1280.0, 160.0));
        let vis = g.layout.visible_item_range(0.0, 720.0, 2);
        assert!(vis.len() < 80);
    }

    #[test]
    fn frame_by_frame_transition_matches_viewer_and_gallery_rects_with_zero_jump() {
        // Verify critically-damped spring transition: exact card rect at t=0 -> exact unified
        // Viewer fit rect at settle across landscape, portrait, and small icon images.
        let dpi = 1.5f32;
        let canvas = (1266.0, 628.0);
        let origin = (7.0, 51.0);
        let card = (320.0, 240.0, 160.0, 160.0);
        let cfg = SpringConfig::view_transition();

        for (ow, oh) in [(6000.0, 4000.0), (4000.0, 6000.0), (300.0, 200.0)] {
            let dest = compute_viewer_fit_rect(ow, oh, canvas, origin, dpi);
            // Small 300x200 image must NOT be upscaled past 1:1 physical pixels
            if ow <= 300.0 {
                assert!((dest.2 - 300.0 / dpi).abs() < 0.5);
                assert!((dest.3 - 200.0 / dpi).abs() < 0.5);
            }
            // Step 120Hz critically-damped spring to settle and verify monotonicity + zero jump
            let mut spring = SpringState::new(0.0);
            spring.set_target(1.0);
            let mut prev_t = 0.0f32;
            let mut steps = 0usize;
            while spring.step(1.0 / 120.0, cfg) {
                let t = spring.value();
                assert!(t >= prev_t - 0.0001 && t <= 1.005, "overshoot or backtrack: {t}");
                prev_t = t;
                steps += 1;
                assert!(steps < 200, "spring failed to settle");
            }
            assert!((spring.value() - 1.0).abs() < 1e-4);
            let final_x = lerp(card.0, dest.0, spring.value());
            let final_y = lerp(card.1, dest.1, spring.value());
            let final_w = lerp(card.2, dest.2, spring.value());
            let final_h = lerp(card.3, dest.3, spring.value());
            assert!((final_x - dest.0).abs() < 0.01);
            assert!((final_y - dest.1).abs() < 0.01);
            assert!((final_w - dest.2).abs() < 0.01);
            assert!((final_h - dest.3).abs() < 0.01);
        }

        // Verify deterministic unified gallery viewport rect (48px titlebar + 3px card inset, 40px statusbar)
        let vp_wide = compute_gallery_viewport_rect((1440.0, 900.0), true, true);
        assert_eq!(vp_wide.0, 212.0 + 7.0);
        assert_eq!(vp_wide.1, 48.0 + 3.0);
        assert!(vp_wide.2 > 1100.0 && vp_wide.3 > 780.0);

        // Narrow window collapses sidebar automatically
        let vp_narrow = compute_gallery_viewport_rect((720.0, 600.0), true, false);
        assert_eq!(vp_narrow.0, 7.0);
    }
}
