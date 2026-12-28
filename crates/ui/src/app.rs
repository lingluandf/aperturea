//! Root GPUI application entity orchestrating core state, 4-tier cache, 120Hz animations,
//! native Windows drag-out copy, file associations, and all UI views.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    Bounds, Context, EntityInputHandler, ExternalPaths, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, RenderImage, UTF16Selection,
    Window, div, px,
};
use image::{Frame, RgbaImage};
use lumaview_cache::vram::VramWindow;
use lumaview_cache::{CacheEngine, CacheEvent};
use lumaview_codec::analyze::{
    HistogramData, build_clipping_overlay, build_focus_peaking_overlay,
};
use lumaview_codec::metadata::PhotoMetadata;
use lumaview_codec::raw_preview::export_embedded_jpg_to_temp;
use lumaview_codec::transform::{apply_transform_bgra, crop_roi_bgra, save_visible_image};
use lumaview_codec::{DecodeSource, DecodedFrame};
use lumaview_core::config::{
    AppConfig, StandaloneRawDragPolicy, ThemeMode, disk_cache_db_path, save_config,
    temp_drag_export_dir,
};
use lumaview_core::formats::{
    CameraBrandHint, all_supported_extensions, common_image_extensions,
};
use lumaview_core::scanner::{
    ActiveLayer, PhotoEntry, find_entry_index, scan_directory,
};
use lumaview_core::state::{
    CompareModeState, ComparePane, CompareRemovalOutcome, ResolvedDragTarget, TransformState,
    ViewerState, resolve_delete_targets, resolve_drag_targets, resolve_open_with_target,
    resolve_rename_targets, validate_windows_stem,
};
use lumaview_platform_win::associations::{
    AssociationScope, ExtensionAssocStatus, open_windows_default_apps_page,
    query_association_status, register_file_associations,
};
use lumaview_platform_win::display::{
    atomic_rename_batch, move_to_recycle_bin, read_primary_monitor_icc,
};
use lumaview_platform_win::drag::{DragOutcome, start_copy_drag};
use lumaview_platform_win::editors::{
    ExternalEditor, discover_installed_editors, launch_editor, open_windows_open_with_dialog,
};
use lumaview_platform_win::single_instance::SingleInstanceServer;
use parking_lot::Mutex;
use smallvec::SmallVec;

use crate::components::toast::ToastState;
use crate::interaction::{
    BoundedThumbAtlas, RenameTextBuffer, TextureRetirementQueue, clamp_pan_offset,
    compute_cursor_zoom_pan, exceeds_drag_threshold, should_block_canvas_shortcut,
    slider_x_to_zoom,
};
use crate::motion::{AdaptiveFlipTimer, PresenceAnim, SafeTriangle, SpringConfig, SpringState};
use crate::theme::{ThemePalette, brand_accent, palette_for};

#[derive(Clone, Debug)]
pub struct LaunchOptions {
    pub initial_path: Option<PathBuf>,
    pub force_first_run_prompt: bool,
    pub smoke_exit_ms: Option<u64>,
    pub started_at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveMenu {
    None,
    EditPopover,
    MoreMenu,
    OpenWithMenu,
    SmartToolsPopover,
    ZoomMenu,
    ContextMenu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveSubmenu {
    None,
    SortBy,
    DecodeMode,
    DragPolicy,
    Transform,
    OpenWith,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssocPreset {
    Common,
    AllWithRaw,
}

pub struct RenderedPhoto {
    pub path: PathBuf,
    pub raw_frame: Arc<DecodedFrame>,
    pub display_frame: Arc<DecodedFrame>,
    pub render_image: Arc<RenderImage>,
    pub overlay_image: Option<Arc<RenderImage>>,
    pub transform: TransformState,
    pub peaking: bool,
    pub clipping: bool,
}

pub struct LumaViewApp {
    pub focus_handle: FocusHandle,
    pub config: AppConfig,
    pub state: ViewerState,
    pub current_dir: Option<PathBuf>,
    pub cache: Arc<CacheEngine>,
    pub vram: VramWindow<Arc<RenderImage>>,
    pub retired_images: TextureRetirementQueue<RenderImage>,
    pub thumb_images: BoundedThumbAtlas<RenderImage>,
    pub current_photo: Option<RenderedPhoto>,
    pub full_res_frame: Option<(PathBuf, Arc<DecodedFrame>)>,
    pub full_res_requested_for: Option<PathBuf>,
    pub prev_photo_fade: Option<(Arc<RenderImage>, f32)>,
    pub compare_left_photo: Option<RenderedPhoto>,
    pub current_metadata: Option<(PhotoMetadata, HistogramData, f32)>,
    pub compare_left_metadata: Option<(PhotoMetadata, HistogramData, f32)>,
    pub per_photo_transforms: HashMap<PathBuf, TransformState>,
    pub last_decode_error: Option<(String, bool)>,
    pub pending_nav_since: Option<Instant>,
    pub ipc_server: Option<SingleInstanceServer>,

    // Async overlay, clipboard & standalone-RAW drag export channels
    pub overlay_seq: u64,
    pub overlay_tx: mpsc::Sender<(u64, bool, Arc<RenderImage>)>,
    pub overlay_rx: mpsc::Receiver<(u64, bool, Arc<RenderImage>)>,
    pub clipboard_tx: mpsc::Sender<Result<(), String>>,
    pub clipboard_rx: mpsc::Receiver<Result<(), String>>,
    pub drag_export_cache: Arc<Mutex<HashMap<PathBuf, PathBuf>>>,
    pub drag_export_in_flight: Arc<Mutex<HashSet<PathBuf>>>,
    pub drag_export_tx: mpsc::Sender<(PathBuf, Result<PathBuf, String>)>,
    pub drag_export_rx: mpsc::Receiver<(PathBuf, Result<PathBuf, String>)>,

    // Smart inspection toggles
    pub focus_peaking: bool,
    pub clipping_warning: bool,
    pub slideshow_running: bool,
    pub last_slideshow_tick: Instant,

    // Zoom & Pan physics (120Hz interruptible springs)
    pub zoom_fit_mode: bool,
    pub zoom_spring: SpringState,
    pub pan_x: SpringState,
    pub pan_y: SpringState,
    pub pan_velocity: (f32, f32),
    pub last_pan_move_at: Instant,
    pub canvas_dragging: bool,
    pub drag_origin: Option<(f32, f32)>,
    pub drag_pan_start: (f32, f32),
    pub drag_out_dispatched: bool,
    pub pending_drag_out: Option<(PhotoEntry, (f32, f32))>,
    pub slider_dragging: bool,
    pub slider_track_bounds: Arc<Mutex<(f32, f32)>>,
    pub canvas_size: (f32, f32),
    pub pointer_pos: (f32, f32),

    // Flip, Rotate & Page Transition animations
    pub flip_timer: AdaptiveFlipTimer,
    pub page_slide_spring: SpringState,
    pub page_fade: f32,
    pub flip_h_anim: SpringState,
    pub flip_v_anim: SpringState,
    pub rotate_pulse: SpringState,
    pub filmstrip_scroll_x: SpringState,
    pub left_arrow_hover: PresenceAnim,
    pub right_arrow_hover: PresenceAnim,

    // Animated UI panels, menus, submenus, modals & toast
    pub active_menu: ActiveMenu,
    pub menu_presence: PresenceAnim,
    pub active_submenu: ActiveSubmenu,
    pub submenu_presence: PresenceAnim,
    pub submenu_safe_triangle: Option<SafeTriangle>,
    pub context_menu_pos: (f32, f32),
    pub filmstrip_presence: PresenceAnim,
    pub inspector_presence: PresenceAnim,
    pub settings_presence: PresenceAnim,
    pub first_run_presence: PresenceAnim,
    pub rename_presence: PresenceAnim,
    pub toast: ToastState,

    // First-run & settings data
    pub first_run_preset: AssocPreset,
    pub editors: Vec<ExternalEditor>,
    pub assoc_statuses: Vec<ExtensionAssocStatus>,
    pub rename_buffer: RenameTextBuffer,
    pub rename_error: Option<String>,
    pub settings_tab: usize,

    // Frame timing & startup telemetry
    pub last_frame_time: Instant,
    pub started_at: Instant,
    pub startup_logged: bool,
    pub smoke_exit_ms: Option<u64>,
    pub is_fullscreen: bool,
}

impl LumaViewApp {
    pub fn new(
        launch: LaunchOptions,
        config: AppConfig,
        ipc_server: Option<SingleInstanceServer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ram_bytes = (config.cache.ram_budget_mb as usize) * 1024 * 1024;
        let disk_bytes = (config.cache.disk_cache_mb as u64) * 1024 * 1024;
        let mut engine = CacheEngine::new(disk_cache_db_path(), ram_bytes, disk_bytes)
            .expect("failed to initialize LumaView cache engine");
        engine.set_prefetch_window(config.cache.prefetch_ahead, config.cache.prefetch_behind);
        let cache = Arc::new(engine);

        // Fetch Windows monitor ICC profile on a background thread so startup stays <100ms
        let cache_icc = Arc::clone(&cache);
        std::thread::spawn(move || {
            if let Some(icc) = read_primary_monitor_icc() {
                cache_icc.set_monitor_icc(Some(icc));
            }
        });

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let filmstrip_presence = if config.show_filmstrip {
            PresenceAnim::opened().with_config(SpringConfig::gentle())
        } else {
            PresenceAnim::closed().with_config(SpringConfig::gentle())
        };

        let show_first_run =
            (launch.force_first_run_prompt || !config.first_run_prompt_completed)
                && launch.smoke_exit_ms.is_none();
        let mut first_run_presence = PresenceAnim::closed().with_config(SpringConfig::gentle());
        if show_first_run {
            first_run_presence.open();
        }

        let editors = discover_installed_editors(config.custom_external_editor.as_deref());
        let (overlay_tx, overlay_rx) = mpsc::channel();
        let (clipboard_tx, clipboard_rx) = mpsc::channel();
        let (drag_export_tx, drag_export_rx) = mpsc::channel();

        let mut app = Self {
            focus_handle,
            config,
            state: ViewerState::default(),
            current_dir: None,
            cache,
            vram: VramWindow::new(6),
            retired_images: TextureRetirementQueue::new(),
            thumb_images: BoundedThumbAtlas::new(256),
            current_photo: None,
            full_res_frame: None,
            full_res_requested_for: None,
            prev_photo_fade: None,
            compare_left_photo: None,
            current_metadata: None,
            compare_left_metadata: None,
            per_photo_transforms: HashMap::new(),
            last_decode_error: None,
            pending_nav_since: None,
            ipc_server,
            overlay_seq: 0,
            overlay_tx,
            overlay_rx,
            clipboard_tx,
            clipboard_rx,
            drag_export_cache: Arc::new(Mutex::new(HashMap::new())),
            drag_export_in_flight: Arc::new(Mutex::new(HashSet::new())),
            drag_export_tx,
            drag_export_rx,
            focus_peaking: false,
            clipping_warning: false,
            slideshow_running: false,
            last_slideshow_tick: Instant::now(),
            zoom_fit_mode: true,
            zoom_spring: SpringState::new(1.0),
            pan_x: SpringState::new(0.0),
            pan_y: SpringState::new(0.0),
            pan_velocity: (0.0, 0.0),
            last_pan_move_at: Instant::now(),
            canvas_dragging: false,
            drag_origin: None,
            drag_pan_start: (0.0, 0.0),
            drag_out_dispatched: false,
            pending_drag_out: None,
            slider_dragging: false,
            slider_track_bounds: Arc::new(Mutex::new((1078.0, 112.0))),
            canvas_size: (1280.0, 680.0),
            pointer_pos: (640.0, 340.0),
            flip_timer: AdaptiveFlipTimer::new(),
            page_slide_spring: SpringState::new(0.0),
            page_fade: 1.0,
            flip_h_anim: SpringState::new(1.0),
            flip_v_anim: SpringState::new(1.0),
            rotate_pulse: SpringState::new(1.0),
            filmstrip_scroll_x: SpringState::new(0.0),
            left_arrow_hover: PresenceAnim::closed(),
            right_arrow_hover: PresenceAnim::closed(),
            active_menu: ActiveMenu::None,
            menu_presence: PresenceAnim::closed(),
            active_submenu: ActiveSubmenu::None,
            submenu_presence: PresenceAnim::closed(),
            submenu_safe_triangle: None,
            context_menu_pos: (0.0, 0.0),
            filmstrip_presence,
            inspector_presence: PresenceAnim::closed().with_config(SpringConfig::gentle()),
            settings_presence: PresenceAnim::closed().with_config(SpringConfig::gentle()),
            first_run_presence,
            rename_presence: PresenceAnim::closed().with_config(SpringConfig::gentle()),
            toast: ToastState::default(),
            first_run_preset: AssocPreset::AllWithRaw,
            editors,
            assoc_statuses: Vec::new(),
            rename_buffer: RenameTextBuffer::default(),
            rename_error: None,
            settings_tab: 0,
            last_frame_time: Instant::now(),
            started_at: launch.started_at,
            startup_logged: false,
            smoke_exit_ms: launch.smoke_exit_ms,
            is_fullscreen: false,
        };

        if let Some(path) = launch.initial_path {
            app.open_path(&path, cx);
        }

        // Start a lightweight 16ms background ticker for cache polling, IPC forwarding, and slideshow
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this.update(cx, |app, cx| {
                    app.poll_background_work(cx);
                });
                if keep_going.is_err() {
                    break;
                }
            }
        })
        .detach();

        app
    }

    pub fn palette(&self) -> ThemePalette {
        palette_for(self.config.theme)
    }

    pub fn active_entry(&self) -> Option<&PhotoEntry> {
        let idx = self
            .state
            .compare
            .map(|c| c.active_index())
            .unwrap_or(self.state.current_index);
        self.state.entries.get(idx)
    }

    pub fn retire_image(&mut self, img: Arc<RenderImage>) {
        self.retired_images.retire(img);
    }

    pub fn retire_photo(&mut self, photo: Option<RenderedPhoto>) {
        if let Some(p) = photo {
            self.retired_images.retire(p.render_image);
            self.retired_images.retire_opt(p.overlay_image);
        }
    }

    pub fn clear_thumb_atlas(&mut self) {
        for h in self.thumb_images.clear() {
            self.retired_images.retire(h);
        }
    }

    pub fn prewarm_standalone_raw_drag_export(&self, entry: &PhotoEntry) {
        if self.config.standalone_raw_drag_policy != StandaloneRawDragPolicy::ExtractEmbeddedJpg {
            return;
        }
        if entry.is_paired() {
            return;
        }
        let Some(raw_path) = entry.raw_path.clone() else {
            return;
        };
        if self.drag_export_cache.lock().contains_key(&raw_path) {
            return;
        }
        if !self.drag_export_in_flight.lock().insert(raw_path.clone()) {
            return;
        }
        let cache = Arc::clone(&self.drag_export_cache);
        let in_flight = Arc::clone(&self.drag_export_in_flight);
        let tx = self.drag_export_tx.clone();
        std::thread::spawn(move || {
            let res = export_embedded_jpg_to_temp(&raw_path, &temp_drag_export_dir())
                .map_err(|e| e.to_string());
            if let Ok(ref out) = res {
                cache.lock().insert(raw_path.clone(), out.clone());
            }
            in_flight.lock().remove(&raw_path);
            let _ = tx.send((raw_path, res));
        });
    }

    pub fn persist_config(&self) {
        let _ = save_config(&self.config);
    }

    pub fn show_toast(&mut self, msg: impl Into<String>, accent: Option<gpui::Rgba>, cx: &mut Context<Self>) {
        self.toast.show(msg, Duration::from_millis(1900), accent);
        cx.notify();
    }

    pub fn open_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let (dir, target_file) = if path.is_dir() {
            (path.to_path_buf(), None)
        } else {
            let parent = path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            (parent, Some(path.to_path_buf()))
        };

        match scan_directory(
            &dir,
            self.config.pairing_enabled,
            (self.config.sort_key, self.config.sort_order),
        ) {
            Ok(entries) => {
                let dir_changed = self.current_dir.as_ref() != Some(&dir);
                if dir_changed {
                    self.clear_thumb_atlas();
                    self.vram.clear();
                }
                self.current_dir = Some(dir);
                self.state.entries = entries;
                self.state.compare = None;
                let old_left = self.compare_left_photo.take();
                self.retire_photo(old_left);
                self.compare_left_metadata = None;
                self.full_res_frame = None;
                self.full_res_requested_for = None;
                let idx = target_file
                    .as_deref()
                    .and_then(|t| find_entry_index(&self.state.entries, t))
                    .unwrap_or(0);
                if !self.state.entries.is_empty() {
                    self.navigate_to(idx, false, cx);
                } else {
                    let old_cur = self.current_photo.take();
                    self.retire_photo(old_cur);
                    self.show_toast("当前目录中没有支持的图片或相机 RAW 文件", None, cx);
                }
            }
            Err(e) => {
                self.show_toast(format!("无法打开目录: {e}"), None, cx);
            }
        }
    }

    pub fn rescan_current_dir(&mut self, cx: &mut Context<Self>) {
        let current_target = self
            .state
            .current_entry()
            .map(|e| e.primary_path().to_path_buf());
        let Some(dir) = self.current_dir.clone() else {
            return;
        };
        if let Ok(entries) = scan_directory(
            &dir,
            self.config.pairing_enabled,
            (self.config.sort_key, self.config.sort_order),
        ) {
            self.state.entries = entries;
            if self.state.entries.is_empty() {
                self.current_photo = None;
                self.state.compare = None;
                cx.notify();
                return;
            }
            let idx = current_target
                .as_deref()
                .and_then(|t| find_entry_index(&self.state.entries, t))
                .unwrap_or(self.state.current_index.min(self.state.entries.len() - 1));
            self.navigate_to(idx, false, cx);
        }
    }

    pub fn navigate_to(&mut self, index: usize, animate_slide: bool, cx: &mut Context<Self>) {
        if self.state.entries.is_empty() {
            return;
        }
        let prev_idx = self.state.current_index;
        let gen_id = self.state.navigate_to(index, self.config.sticky_true_raw);
        let dir = if index >= prev_idx { 1isize } else { -1isize };
        self.trigger_page_transition(dir, animate_slide);
        self.reset_zoom_pan_instant();
        self.full_res_frame = None;
        self.full_res_requested_for = None;
        self.last_decode_error = None;
        self.pending_nav_since = Some(Instant::now());

        let true_raw = self.state.active_layer == ActiveLayer::RawTrueSensor;
        if let Some(entry) = self.state.current_entry().cloned() {
            self.prewarm_standalone_raw_drag_export(&entry);
            let active_path = entry.path_for_layer(self.state.active_layer).to_path_buf();
            self.state.transform = self
                .per_photo_transforms
                .get(&active_path)
                .copied()
                .unwrap_or_default();
            self.current_metadata = self.cache.get_metadata(&active_path);
        }

        // Scroll filmstrip spring toward new index
        self.filmstrip_scroll_x.set_target(self.state.current_index as f32 * 98.0);

        self.cache.update_navigation(
            self.state.current_index,
            self.state.last_direction,
            &self.state.entries,
            gen_id,
            self.display_max_edge(),
            true_raw,
        );
        cx.notify();
    }

    pub fn step_image(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.state.entries.is_empty() {
            return;
        }
        if let Some(cmp) = &mut self.state.compare {
            cmp.advance_right(delta, self.state.entries.len());
            let right_idx = cmp.right_index;
            let gen_id = self.state.generation + 1;
            self.state.generation = gen_id;
            self.state.current_index = right_idx;
            let true_raw = self.config.sticky_true_raw
                && self
                    .state
                    .entries
                    .get(right_idx)
                    .is_some_and(|e| e.has_raw());
            if let Some(entry) = self.state.entries.get(right_idx) {
                self.state.active_layer = if true_raw {
                    ActiveLayer::RawTrueSensor
                } else {
                    entry.default_layer()
                };
                self.current_metadata = self
                    .cache
                    .get_metadata(&entry.path_for_layer(self.state.active_layer).to_path_buf());
            }
            self.trigger_page_transition(delta, true);
            self.filmstrip_scroll_x.set_target(right_idx as f32 * 98.0);
            self.cache.update_navigation(
                right_idx,
                delta,
                &self.state.entries,
                gen_id,
                self.display_max_edge(),
                true_raw,
            );
            cx.notify();
            return;
        }
        let len = self.state.entries.len() as isize;
        let next = ((self.state.current_index as isize + delta).rem_euclid(len)) as usize;
        self.state.last_direction = if delta >= 0 { 1 } else { -1 };
        self.navigate_to(next, true, cx);
    }

    fn trigger_page_transition(&mut self, direction: isize, animate: bool) {
        if !animate || self.config.reduced_motion {
            self.page_slide_spring.snap_to(0.0);
            self.page_fade = 1.0;
            return;
        }
        let dur = self.flip_timer.record_flip();
        if dur.is_zero() {
            self.page_slide_spring.snap_to(0.0);
            self.page_fade = 1.0;
        } else {
            if let Some(cur) = &self.current_photo {
                if let Some((old_prev, _)) = self
                    .prev_photo_fade
                    .replace((Arc::clone(&cur.render_image), 0.75))
                {
                    self.retired_images.retire(old_prev);
                }
            }
            let shift = if direction >= 0 { 16.0 } else { -16.0 };
            self.page_slide_spring.snap_to(shift);
            self.page_slide_spring.set_target(0.0);
            self.page_fade = if dur.as_millis() <= 40 { 0.85 } else { 0.35 };
        }
    }

    pub fn display_max_edge(&self) -> u32 {
        // Screen-matched sharp proxy (up to 4K 3840px) — zero blurry mosaic, fast SIMD decode!
        3840
    }

    pub fn cycle_active_layer(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.state.current_entry().cloned() else {
            return;
        };
        let next_layer = entry.cycle_layer(self.state.active_layer);
        if next_layer == self.state.active_layer {
            self.show_toast("当前文件无其他可切换图层", None, cx);
            return;
        }
        self.state.active_layer = next_layer;
        self.state.generation += 1;
        let path = entry.path_for_layer(next_layer).to_path_buf();
        let true_raw = next_layer == ActiveLayer::RawTrueSensor;
        self.cache.request_layer(
            self.state.current_index,
            self.state.generation,
            path,
            entry.mtime_secs,
            entry.size_bytes,
            self.display_max_edge(),
            true_raw,
        );
        let msg = match next_layer {
            ActiveLayer::CompanionJpg => "已切换至：机内 JPG 成品",
            ActiveLayer::RawEmbeddedPreview => "已切换至：RAW 内嵌高清预览",
            ActiveLayer::RawTrueSensor => "正在解包：真 RAW 传感器像素...",
            ActiveLayer::StandaloneRaster => "常规图像",
        };
        self.show_toast(msg, Some(self.palette().accent), cx);
    }

    pub fn apply_transform_action(
        &mut self,
        op: impl FnOnce(&mut TransformState),
        kind: &str,
        cx: &mut Context<Self>,
    ) {
        let editing_left = self
            .state
            .compare
            .is_some_and(|c| c.focused == ComparePane::Left);
        let Some(entry) = self.active_entry().cloned() else {
            return;
        };
        let key_path = if editing_left {
            self.compare_left_photo
                .as_ref()
                .map(|p| p.path.clone())
                .unwrap_or_else(|| entry.primary_path().to_path_buf())
        } else {
            entry.path_for_layer(self.state.active_layer).to_path_buf()
        };

        let mut next_tr = if editing_left {
            self.compare_left_photo
                .as_ref()
                .map(|p| p.transform)
                .unwrap_or_default()
        } else {
            self.state.transform
        };
        op(&mut next_tr);
        self.per_photo_transforms.insert(key_path, next_tr);
        if !editing_left {
            self.state.transform = next_tr;
        }

        if !self.config.reduced_motion {
            match kind {
                "flip_h" => {
                    self.flip_h_anim.snap_to(0.18);
                    self.flip_h_anim.set_target(1.0);
                }
                "flip_v" => {
                    self.flip_v_anim.snap_to(0.18);
                    self.flip_v_anim.set_target(1.0);
                }
                "rotate" => {
                    self.rotate_pulse.snap_to(0.92);
                    self.rotate_pulse.set_target(1.0);
                }
                _ => {}
            }
        }
        if editing_left {
            self.rebuild_compare_left_rendered_image(next_tr);
        } else {
            self.rebuild_current_rendered_image();
        }
        let label = match kind {
            "flip_h" => "已水平镜像",
            "flip_v" => "已垂直翻转",
            "rotate" => "已旋转 90°",
            "reset" => "已重置变换",
            _ => "已应用变换",
        };
        self.show_toast(label, None, cx);
    }

    pub fn toggle_focus_peaking(&mut self, cx: &mut Context<Self>) {
        self.focus_peaking = !self.focus_peaking;
        self.rebuild_current_rendered_image();
        self.show_toast(
            if self.focus_peaking {
                "焦点峰值热力图：已开启"
            } else {
                "焦点峰值热力图：已关闭"
            },
            Some(gpui::rgb(0x2EBD59)),
            cx,
        );
    }

    pub fn toggle_clipping_warning(&mut self, cx: &mut Context<Self>) {
        self.clipping_warning = !self.clipping_warning;
        self.rebuild_current_rendered_image();
        self.show_toast(
            if self.clipping_warning {
                "高光/暗部溢出警示：已开启"
            } else {
                "高光/暗部溢出警示：已关闭"
            },
            Some(gpui::rgb(0xE53935)),
            cx,
        );
    }

    pub fn toggle_compare_2up(&mut self, cx: &mut Context<Self>) {
        if self.state.entries.len() < 2 {
            self.show_toast("至少需要 2 张照片才能开启双图对比", None, cx);
            return;
        }
        if self.state.compare.is_some() {
            self.state.compare = None;
            let old_left = self.compare_left_photo.take();
            self.retire_photo(old_left);
            self.compare_left_metadata = None;
            self.show_toast("已退出 2-Up 双图对比", None, cx);
        } else {
            let cmp = CompareModeState::enter(self.state.current_index, self.state.entries.len());
            // Pin current rendered photo as Left pane
            if let Some(cur) = &self.current_photo {
                self.compare_left_photo = Some(RenderedPhoto {
                    path: cur.path.clone(),
                    raw_frame: Arc::clone(&cur.raw_frame),
                    display_frame: Arc::clone(&cur.display_frame),
                    render_image: Arc::clone(&cur.render_image),
                    overlay_image: cur.overlay_image.clone(),
                    transform: cur.transform,
                    peaking: cur.peaking,
                    clipping: cur.clipping,
                });
            }
            self.compare_left_metadata = self.current_metadata.clone();
            let right_idx = cmp.right_index;
            self.state.compare = Some(cmp);
            self.state.current_index = right_idx;
            self.state.generation += 1;
            self.cache.update_navigation(
                right_idx,
                1,
                &self.state.entries,
                self.state.generation,
                self.display_max_edge(),
                false,
            );
            self.show_toast("2-Up 双图对比：左侧已钉选，按 ← / → 切换右侧候选图", Some(self.palette().accent), cx);
        }
        cx.notify();
    }

    pub fn swap_compare_panes(&mut self, cx: &mut Context<Self>) {
        let Some(cmp) = &mut self.state.compare else {
            return;
        };
        cmp.swap_panes();
        std::mem::swap(&mut self.compare_left_photo, &mut self.current_photo);
        std::mem::swap(&mut self.compare_left_metadata, &mut self.current_metadata);
        self.state.current_index = cmp.right_index;
        self.show_toast("已交换左右对比照片", None, cx);
    }

    pub fn set_zoom_target(&mut self, factor: f32, cx: &mut Context<Self>) {
        let clamped = factor.clamp(0.05, 8.0);
        self.zoom_fit_mode = false;
        if self.config.reduced_motion {
            self.zoom_spring.snap_to(clamped);
        } else {
            self.zoom_spring.set_target(clamped);
        }
        self.clamp_current_pan();
        self.maybe_request_full_res_roi(clamped);
        cx.notify();
    }

    /// Zooms smoothly anchored to the mouse cursor position inside the viewport.
    pub fn set_zoom_at_cursor(
        &mut self,
        factor: f32,
        cursor_in_viewport: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        let old_zoom = self.effective_zoom();
        let new_zoom = factor.clamp(0.05, 8.0);
        let canvas_center_x = self.canvas_size.0 * 0.5;
        let canvas_center_y = 48.0 + self.canvas_size.1 * 0.5;
        let rel = (
            cursor_in_viewport.0 - canvas_center_x,
            cursor_in_viewport.1 - canvas_center_y,
        );
        let (nx, ny) =
            compute_cursor_zoom_pan((self.pan_x.target(), self.pan_y.target()), rel, old_zoom, new_zoom);
        self.zoom_fit_mode = false;
        if self.config.reduced_motion {
            self.zoom_spring.snap_to(new_zoom);
            self.pan_x.snap_to(nx);
            self.pan_y.snap_to(ny);
        } else {
            self.zoom_spring.set_target(new_zoom);
            self.pan_x.set_target(nx);
            self.pan_y.set_target(ny);
        }
        self.clamp_current_pan();
        self.maybe_request_full_res_roi(new_zoom);
        cx.notify();
    }

    pub fn clamp_current_pan(&mut self) {
        let Some(photo) = &self.current_photo else {
            return;
        };
        let z = if self.zoom_fit_mode {
            self.compute_fit_zoom()
        } else {
            self.zoom_spring.target().clamp(0.05, 8.0)
        };
        let disp = (
            photo.display_frame.width as f32 * z,
            photo.display_frame.height as f32 * z,
        );
        let (cx, cy) = clamp_pan_offset((self.pan_x.target(), self.pan_y.target()), disp, self.canvas_size);
        if self.config.reduced_motion {
            self.pan_x.snap_to(cx);
            self.pan_y.snap_to(cy);
        } else {
            self.pan_x.set_target(cx);
            self.pan_y.set_target(cy);
        }
    }

    fn maybe_request_full_res_roi(&mut self, target_zoom: f32) {
        if target_zoom < 0.95 || self.state.compare.is_some() {
            return;
        }
        let Some(photo) = &self.current_photo else {
            return;
        };
        let orig_max = photo.display_frame.orig_width.max(photo.display_frame.orig_height);
        let disp_max = photo.display_frame.width.max(photo.display_frame.height);
        if orig_max <= disp_max {
            return;
        }
        if self.full_res_requested_for.as_ref() == Some(&photo.path) {
            return;
        }
        let Some(entry) = self.state.current_entry() else {
            return;
        };
        self.full_res_requested_for = Some(photo.path.clone());
        let true_raw = self.state.active_layer == ActiveLayer::RawTrueSensor;
        self.cache.request_layer(
            self.state.current_index,
            self.state.generation,
            photo.path.clone(),
            entry.mtime_secs,
            entry.size_bytes,
            0,
            true_raw,
        );
    }

    pub fn zoom_to_fit(&mut self, cx: &mut Context<Self>) {
        self.zoom_fit_mode = true;
        let fit = self.compute_fit_zoom();
        if self.config.reduced_motion {
            self.zoom_spring.snap_to(fit);
            self.pan_x.snap_to(0.0);
            self.pan_y.snap_to(0.0);
        } else {
            self.zoom_spring.set_target(fit);
            self.pan_x.set_target(0.0);
            self.pan_y.set_target(0.0);
        }
        self.pan_velocity = (0.0, 0.0);
        cx.notify();
    }

    pub fn zoom_to_actual(&mut self, cx: &mut Context<Self>) {
        self.zoom_fit_mode = false;
        if self.config.reduced_motion {
            self.zoom_spring.snap_to(1.0);
        } else {
            self.zoom_spring.set_target(1.0);
        }
        self.clamp_current_pan();
        self.maybe_request_full_res_roi(1.0);
        cx.notify();
    }

    pub fn reset_zoom_pan_instant(&mut self) {
        self.zoom_fit_mode = true;
        let fit = self.compute_fit_zoom();
        self.zoom_spring.snap_to(fit);
        self.pan_x.snap_to(0.0);
        self.pan_y.snap_to(0.0);
        self.pan_velocity = (0.0, 0.0);
    }

    pub fn compute_fit_zoom(&self) -> f32 {
        let Some(photo) = &self.current_photo else {
            return 1.0;
        };
        let iw = photo.display_frame.width.max(1) as f32;
        let ih = photo.display_frame.height.max(1) as f32;
        let cw = (self.canvas_size.0 - 24.0).max(100.0);
        let ch = (self.canvas_size.1 - 16.0).max(100.0);
        (cw / iw).min(ch / ih).min(1.0).clamp(0.05, 8.0)
    }

    pub fn effective_zoom(&self) -> f32 {
        if self.zoom_fit_mode {
            self.compute_fit_zoom()
        } else {
            self.zoom_spring.value().clamp(0.05, 8.0)
        }
    }

    pub fn is_unzoomed(&self) -> bool {
        self.zoom_fit_mode || self.zoom_spring.target() <= self.compute_fit_zoom() * 1.02
    }

    pub fn trigger_drag_out_for_entry(&mut self, entry: &PhotoEntry, cx: &mut Context<Self>) {
        let layer = if self.active_entry().is_some_and(|e| e == entry) {
            self.state.active_layer
        } else {
            entry.default_layer()
        };
        let target = resolve_drag_targets(entry, layer, &self.config);
        let label = target.label();

        let paths: Vec<PathBuf> = match target {
            ResolvedDragTarget::PhysicalFiles(paths) => paths,
            ResolvedDragTarget::ExtractEmbeddedJpgFromRaw(raw_path) => {
                // Non-blocking: serve already pre-warmed atomic temp export; if not ready yet,
                // trigger background export without freezing the GPUI UI thread!
                let cached = self
                    .drag_export_cache
                    .lock()
                    .get(&raw_path)
                    .cloned()
                    .filter(|p| p.exists());
                if let Some(p) = cached {
                    vec![p]
                } else {
                    self.prewarm_standalone_raw_drag_export(entry);
                    self.show_toast(
                        format!("正在后台导出内嵌高清 JPG ({label})，稍候再拖即可秒复制"),
                        Some(self.palette().accent),
                        cx,
                    );
                    return;
                }
            }
        };

        // Run native Windows OLE DoDragDrop(DROPEFFECT_COPY) on the owning STA UI thread
        // and report accurate DragOutcome feedback.
        match start_copy_drag(paths) {
            Ok(DragOutcome::Copied) => {
                self.show_toast(
                    format!("已复制至目标文件夹：{label}"),
                    Some(self.palette().accent),
                    cx,
                );
            }
            Ok(DragOutcome::Cancelled) => {
                self.show_toast("已取消拖拽复制", None, cx);
            }
            Err(e) => {
                self.show_toast(format!("拖拽复制失败: {e}"), None, cx);
            }
        }
    }

    pub fn delete_current_to_trash(&mut self, cx: &mut Context<Self>) {
        let target_idx = self
            .state
            .compare
            .map(|c| c.active_index())
            .unwrap_or(self.state.current_index);
        let Some(entry) = self.state.entries.get(target_idx).cloned() else {
            return;
        };
        let paths = resolve_delete_targets(&entry, self.state.active_layer, &self.config);
        let count = paths.len();
        match move_to_recycle_bin(&paths) {
            Ok(()) => {
                self.show_toast(
                    if count > 1 {
                        format!("已移入回收站：{} (RAW+JPG)", entry.stem)
                    } else {
                        format!("已移入回收站：{}", entry.display_name())
                    },
                    None,
                    cx,
                );
                self.state.entries.remove(target_idx);
                if self.state.entries.is_empty() {
                    let old_cur = self.current_photo.take();
                    self.retire_photo(old_cur);
                    let old_left = self.compare_left_photo.take();
                    self.retire_photo(old_left);
                    self.state.compare = None;
                    self.compare_left_metadata = None;
                    cx.notify();
                } else if let Some(mut cmp) = self.state.compare {
                    match cmp.on_entry_removed(target_idx, self.state.entries.len()) {
                        CompareRemovalOutcome::ExitCompare { remaining_index } => {
                            self.state.compare = None;
                            let old_left = self.compare_left_photo.take();
                            self.retire_photo(old_left);
                            self.compare_left_metadata = None;
                            self.navigate_to(remaining_index, false, cx);
                        }
                        CompareRemovalOutcome::KeepBoth {
                            reload_left,
                            reload_right,
                        } => {
                            self.state.compare = Some(cmp);
                            self.state.current_index = cmp.right_index;
                            if reload_left {
                                let old_left = self.compare_left_photo.take();
                                self.retire_photo(old_left);
                                if let Some(left_entry) = self.state.entries.get(cmp.left_index) {
                                    let lp = left_entry.primary_path().to_path_buf();
                                    self.compare_left_metadata = self.cache.get_metadata(&lp);
                                    self.state.generation += 1;
                                    self.cache.request_layer(
                                        cmp.left_index,
                                        self.state.generation,
                                        lp,
                                        left_entry.mtime_secs,
                                        left_entry.size_bytes,
                                        self.display_max_edge(),
                                        false,
                                    );
                                }
                            }
                            if reload_right {
                                self.state.generation += 1;
                                self.cache.update_navigation(
                                    cmp.right_index,
                                    1,
                                    &self.state.entries,
                                    self.state.generation,
                                    self.display_max_edge(),
                                    self.config.sticky_true_raw,
                                );
                            }
                            cx.notify();
                        }
                    }
                } else {
                    let next_idx = target_idx.min(self.state.entries.len() - 1);
                    self.navigate_to(next_idx, false, cx);
                }
            }
            Err(e) => {
                self.show_toast(format!("删除失败: {e}"), None, cx);
            }
        }
    }

    pub fn copy_image_to_clipboard(&mut self, cx: &mut Context<Self>) {
        let photo_opt = if self
            .state
            .compare
            .is_some_and(|c| c.focused == ComparePane::Left)
        {
            self.compare_left_photo.as_ref()
        } else {
            self.current_photo.as_ref()
        };
        let Some(photo) = photo_opt else {
            return;
        };
        let frame = Arc::clone(&photo.display_frame);
        let tx = self.clipboard_tx.clone();
        self.show_toast("正在复制到剪贴板...", None, cx);
        std::thread::spawn(move || {
            let mut rgba = frame.bgra_pixels.as_ref().clone();
            for px in rgba.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
            let res = arboard::Clipboard::new()
                .map_err(|e| e.to_string())
                .and_then(|mut cb| {
                    cb.set_image(arboard::ImageData {
                        width: frame.width as usize,
                        height: frame.height as usize,
                        bytes: std::borrow::Cow::Owned(rgba),
                    })
                    .map_err(|e| e.to_string())
                });
            let _ = tx.send(res);
        });
    }

    pub fn open_file_picker(&mut self, cx: &mut Context<Self>) {
        let exts: Vec<&str> = all_supported_extensions().to_vec();
        if let Some(file) = rfd::FileDialog::new()
            .set_title("选择图片或相机 RAW 文件")
            .add_filter("图片与相机 RAW", &exts)
            .pick_file()
        {
            self.open_path(&file, cx);
        }
    }

    pub fn save_visible_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(photo) = &self.current_photo else {
            return;
        };
        let default_name = photo
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| format!("{s}-visible.png"))
            .unwrap_or_else(|| "visible.png".into());
        if let Some(dest) = rfd::FileDialog::new()
            .set_title("另存当前视图")
            .set_file_name(&default_name)
            .add_filter("PNG", &["png"])
            .add_filter("JPEG", &["jpg", "jpeg"])
            .add_filter("WebP", &["webp"])
            .save_file()
        {
            match save_visible_image(&photo.display_frame, &dest) {
                Ok(()) => self.show_toast(
                    format!(
                        "已保存：{}",
                        dest.file_name().and_then(|s| s.to_str()).unwrap_or("")
                    ),
                    Some(self.palette().accent),
                    cx,
                ),
                Err(e) => self.show_toast(format!("保存失败: {e}"), None, cx),
            }
        }
    }

    pub fn open_menu(&mut self, menu: ActiveMenu, cx: &mut Context<Self>) {
        if self.active_menu == menu && self.menu_presence.is_open() {
            self.close_menus(cx);
            return;
        }
        self.active_menu = menu;
        self.active_submenu = ActiveSubmenu::None;
        self.submenu_presence.snap(false);
        self.menu_presence.snap(false);
        self.menu_presence.open();
        cx.notify();
    }

    pub fn open_submenu(&mut self, sub: ActiveSubmenu, cx: &mut Context<Self>) {
        if self.active_submenu == sub && self.submenu_presence.is_open() {
            return;
        }
        self.active_submenu = sub;
        self.submenu_presence.snap(false);
        self.submenu_presence.open();
        let (px, py) = self.pointer_pos;
        self.submenu_safe_triangle = Some(SafeTriangle::new(
            (px, py),
            (px + 250.0, (py - 180.0).max(0.0)),
            (px + 250.0, py + 260.0),
        ));
        cx.notify();
    }

    pub fn maybe_close_submenu_on_non_sub_hover(&mut self, cx: &mut Context<Self>) {
        if !self.submenu_presence.is_open() {
            return;
        }
        if self
            .submenu_safe_triangle
            .is_some_and(|tri| tri.contains(self.pointer_pos))
        {
            return;
        }
        self.submenu_presence.close();
        self.submenu_safe_triangle = None;
        cx.notify();
    }

    pub fn close_menus(&mut self, cx: &mut Context<Self>) {
        self.menu_presence.close();
        self.submenu_presence.close();
        self.submenu_safe_triangle = None;
        cx.notify();
    }

    pub fn open_settings_modal(&mut self, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.assoc_statuses = query_association_status(all_supported_extensions());
        self.settings_presence.open();
        cx.notify();
    }

    pub fn open_rename_modal(&mut self, cx: &mut Context<Self>) {
        let Some(stem) = self.active_entry().map(|e| e.stem.clone()) else {
            return;
        };
        self.close_menus(cx);
        self.rename_buffer.set_text(stem);
        self.rename_error = None;
        self.rename_presence.open();
        cx.notify();
    }

    pub fn confirm_rename(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.active_entry().cloned() else {
            return;
        };
        let target_stem = self.rename_buffer.text().to_owned();
        match resolve_rename_targets(&entry, &target_stem) {
            Ok(pairs) => match atomic_rename_batch(&pairs) {
                Ok(()) => {
                    self.rename_presence.close();
                    self.show_toast(
                        format!("已重命名为：{target_stem}"),
                        Some(self.palette().accent),
                        cx,
                    );
                    self.rescan_current_dir(cx);
                }
                Err(e) => {
                    self.rename_error = Some(e.to_string());
                    cx.notify();
                }
            },
            Err(e) => {
                self.rename_error = Some(e.to_string());
                cx.notify();
            }
        }
    }

    pub fn register_and_open_default_apps(&mut self, preset: AssocPreset, cx: &mut Context<Self>) {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let exts = match preset {
            AssocPreset::Common => common_image_extensions(),
            AssocPreset::AllWithRaw => all_supported_extensions(),
        };
        match register_file_associations(&exe, exts, AssociationScope::CurrentUser) {
            Ok(n) => {
                let _ = open_windows_default_apps_page(AssociationScope::CurrentUser);
                self.assoc_statuses = query_association_status(all_supported_extensions());
                self.config.first_run_prompt_completed = true;
                self.persist_config();
                self.first_run_presence.close();
                self.show_toast(
                    format!("已注册 {n} 种格式，请在打开的系统设置中确认默认应用"),
                    Some(self.palette().accent),
                    cx,
                );
            }
            Err(e) => {
                self.show_toast(format!("注册关联失败: {e}"), None, cx);
            }
        }
    }

    pub fn launch_external_editor(&mut self, editor: &ExternalEditor, cx: &mut Context<Self>) {
        let Some(entry) = self.active_entry() else {
            return;
        };
        let target =
            resolve_open_with_target(entry, self.state.active_layer, editor.is_pro_raw_editor);
        self.close_menus(cx);
        match launch_editor(editor, &target) {
            Ok(()) => self.show_toast(format!("正在使用 {} 打开...", editor.name), None, cx),
            Err(e) => self.show_toast(format!("启动失败: {e}"), None, cx),
        }
    }

    pub fn open_system_open_with(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.active_entry() else {
            return;
        };
        let target = entry.path_for_layer(self.state.active_layer).to_path_buf();
        self.close_menus(cx);
        let _ = open_windows_open_with_dialog(&target);
    }

    pub fn pick_custom_editor(&mut self, cx: &mut Context<Self>) {
        self.close_menus(cx);
        if let Some(exe) = rfd::FileDialog::new()
            .set_title("选择外部修图程序 (.exe)")
            .add_filter("可执行程序", &["exe"])
            .pick_file()
        {
            self.config.custom_external_editor = Some(exe);
            self.persist_config();
            self.editors = discover_installed_editors(self.config.custom_external_editor.as_deref());
            self.show_toast("已添加自定义外部编辑器", Some(self.palette().accent), cx);
        }
    }

    fn schedule_overlay_build(&mut self, frame: Arc<DecodedFrame>, is_compare_left: bool) {
        self.overlay_seq += 1;
        let seq = self.overlay_seq;
        let peaking = self.focus_peaking;
        let clipping = self.clipping_warning;
        if !peaking && !clipping {
            if is_compare_left {
                if let Some(p) = &mut self.compare_left_photo
                    && let Some(old_ov) = p.overlay_image.take()
                {
                    self.retired_images.retire(old_ov);
                }
            } else if let Some(p) = &mut self.current_photo
                && let Some(old_ov) = p.overlay_image.take()
            {
                self.retired_images.retire(old_ov);
            }
            return;
        }
        let tx = self.overlay_tx.clone();
        std::thread::spawn(move || {
            if let Some(ov) = build_active_overlay(&frame, peaking, clipping) {
                let _ = tx.send((seq, is_compare_left, ov));
            }
        });
    }

    fn rebuild_current_rendered_image(&mut self) {
        let Some(photo) = &mut self.current_photo else {
            return;
        };
        let transformed = if self.state.transform.is_identity() {
            Arc::clone(&photo.raw_frame)
        } else {
            Arc::new(apply_transform_bgra(&photo.raw_frame, self.state.transform))
        };
        let render_image = frame_to_render_image(&transformed);
        let old_render = std::mem::replace(&mut photo.render_image, render_image);
        let old_ov = photo.overlay_image.take();
        photo.display_frame = Arc::clone(&transformed);
        photo.transform = self.state.transform;
        photo.peaking = self.focus_peaking;
        photo.clipping = self.clipping_warning;
        self.retired_images.retire(old_render);
        self.retired_images.retire_opt(old_ov);
        self.schedule_overlay_build(transformed, false);
    }

    fn rebuild_compare_left_rendered_image(&mut self, tr: TransformState) {
        let Some(photo) = &mut self.compare_left_photo else {
            return;
        };
        let transformed = if tr.is_identity() {
            Arc::clone(&photo.raw_frame)
        } else {
            Arc::new(apply_transform_bgra(&photo.raw_frame, tr))
        };
        let render_image = frame_to_render_image(&transformed);
        let old_render = std::mem::replace(&mut photo.render_image, render_image);
        let old_ov = photo.overlay_image.take();
        photo.display_frame = Arc::clone(&transformed);
        photo.transform = tr;
        photo.peaking = self.focus_peaking;
        photo.clipping = self.clipping_warning;
        self.retired_images.retire(old_render);
        self.retired_images.retire_opt(old_ov);
        self.schedule_overlay_build(transformed, true);
    }

    fn poll_background_work(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;

        // 1. Smoke test auto-exit support for automated launch verification
        if let Some(ms) = self.smoke_exit_ms
            && self.started_at.elapsed() >= Duration::from_millis(ms)
        {
            eprintln!(
                "LUMAVIEW_SMOKE_OK startup_ms={} entries={} photo_ready={}",
                self.started_at.elapsed().as_millis(),
                self.state.entries.len(),
                self.current_photo.is_some()
            );
            cx.quit();
            return;
        }

        // 2. Single-instance IPC forwarding
        if let Some(ipc) = &self.ipc_server
            && let Some(new_path) = ipc.try_recv()
        {
            self.open_path(&new_path, cx);
            dirty = true;
        }

        // 3. Slideshow timer
        if self.slideshow_running
            && !self.state.entries.is_empty()
            && self.last_slideshow_tick.elapsed()
                >= Duration::from_secs(self.config.slideshow_interval_secs.max(1) as u64)
        {
            self.last_slideshow_tick = Instant::now();
            self.step_image(1, cx);
            dirty = true;
        }

        // 3b. Drain async Focus Peaking / Clipping overlays, clipboard results, and drag export warmups
        while let Ok((seq, is_left, ov)) = self.overlay_rx.try_recv() {
            if seq == self.overlay_seq {
                let target = if is_left {
                    &mut self.compare_left_photo
                } else {
                    &mut self.current_photo
                };
                if let Some(p) = target {
                    let old_ov = p.overlay_image.replace(ov);
                    self.retired_images.retire_opt(old_ov);
                    dirty = true;
                } else {
                    self.retired_images.retire(ov);
                }
            } else {
                self.retired_images.retire(ov);
            }
        }
        while let Ok(res) = self.clipboard_rx.try_recv() {
            match res {
                Ok(()) => self.show_toast("已复制当前图像到剪贴板", Some(self.palette().accent), cx),
                Err(e) => self.show_toast(format!("剪贴板复制失败: {e}"), None, cx),
            }
            dirty = true;
        }
        while let Ok((_raw, res)) = self.drag_export_rx.try_recv() {
            if let Err(e) = res {
                log::warn!("background embedded JPG export failed: {e}");
            }
        }

        // 4. Drain decoded cache events
        for ev in self.cache.poll_ready_events() {
            match ev {
                CacheEvent::DisplayReady {
                    index,
                    generation,
                    path,
                    frame,
                    ..
                } => {
                    // Check if this is an on-demand FullRes frame for 1:1 ROI zoom on >4K photos
                    let is_full_res_upgrade = self
                        .current_photo
                        .as_ref()
                        .is_some_and(|cur| {
                            cur.path == path
                                && frame.width.max(frame.height)
                                    > cur.display_frame.width.max(cur.display_frame.height)
                        });
                    if is_full_res_upgrade {
                        let tr = self.per_photo_transforms.get(&path).copied().unwrap_or_default();
                        let oriented = if tr.is_identity() {
                            Arc::clone(&frame)
                        } else {
                            Arc::new(apply_transform_bgra(&frame, tr))
                        };
                        self.full_res_frame = Some((path.clone(), Arc::clone(&oriented)));
                        // Upgrade displayed texture cleanly using ROI crop if > 4096px
                        let roi = if oriented.width.max(oriented.height) > 4096 {
                            let cw = (oriented.width / 2).max(1024).min(oriented.width);
                            let ch = (oriented.height / 2).max(1024).min(oriented.height);
                            let sx = (oriented.width - cw) / 2;
                            let sy = (oriented.height - ch) / 2;
                            Arc::new(crop_roi_bgra(&oriented, sx, sy, cw, ch, cw.min(3840), ch.min(3840)))
                        } else {
                            Arc::clone(&oriented)
                        };
                        if let Some(cur) = &mut self.current_photo {
                            let new_img = frame_to_render_image(&roi);
                            let old_img = std::mem::replace(&mut cur.render_image, new_img);
                            self.retired_images.retire(old_img);
                            cur.display_frame = roi;
                        }
                        dirty = true;
                        continue;
                    }

                    // Handle reload of Left pane in 2-Up Compare mode (e.g. after deleting left entry)
                    if let Some(cmp) = self.state.compare
                        && index == cmp.left_index
                        && self.compare_left_photo.is_none()
                    {
                        let tr = self.per_photo_transforms.get(&path).copied().unwrap_or_default();
                        let display_frame = if tr.is_identity() {
                            Arc::clone(&frame)
                        } else {
                            Arc::new(apply_transform_bgra(&frame, tr))
                        };
                        let render_image = frame_to_render_image(&display_frame);
                        let old_left = self.compare_left_photo.replace(RenderedPhoto {
                            path,
                            raw_frame: frame,
                            display_frame: Arc::clone(&display_frame),
                            render_image,
                            overlay_image: None,
                            transform: tr,
                            peaking: self.focus_peaking,
                            clipping: self.clipping_warning,
                        });
                        self.retire_photo(old_left);
                        self.schedule_overlay_build(display_frame, true);
                        dirty = true;
                        continue;
                    }

                    if generation == self.state.generation && index == self.state.current_index {
                        let tr = self.per_photo_transforms.get(&path).copied().unwrap_or_default();
                        self.state.transform = tr;
                        let display_frame = if tr.is_identity() {
                            Arc::clone(&frame)
                        } else {
                            Arc::new(apply_transform_bgra(&frame, tr))
                        };
                        let render_image = frame_to_render_image(&display_frame);
                        self.vram.insert(index, Arc::clone(&render_image));
                        let old_photo = self.current_photo.replace(RenderedPhoto {
                            path,
                            raw_frame: frame,
                            display_frame: Arc::clone(&display_frame),
                            render_image,
                            overlay_image: None,
                            transform: tr,
                            peaking: self.focus_peaking,
                            clipping: self.clipping_warning,
                        });
                        self.retire_photo(old_photo);
                        self.schedule_overlay_build(display_frame, false);
                        self.pending_nav_since = None;
                        self.last_decode_error = None;
                        if self.zoom_fit_mode {
                            let fit = self.compute_fit_zoom();
                            self.zoom_spring.snap_to(fit);
                        }
                        if !self.startup_logged {
                            self.startup_logged = true;
                            log::info!(
                                "First photo ready in {}ms",
                                self.started_at.elapsed().as_millis()
                            );
                        }
                        dirty = true;
                    }
                }
                CacheEvent::ThumbnailReady { path, frame } => {
                    let evicted = self.thumb_images.insert(path, frame_to_render_image(&frame));
                    self.retired_images.retire_opt(evicted);
                    dirty = true;
                }
                CacheEvent::MetadataReady {
                    path,
                    metadata,
                    histogram,
                    sharpness,
                } => {
                    if self
                        .state
                        .current_entry()
                        .is_some_and(|e| e.matches_path(&path))
                    {
                        self.current_metadata = Some((metadata, histogram, sharpness));
                        dirty = true;
                    }
                }
                CacheEvent::DecodeFailed {
                    generation,
                    error,
                    missing_hevc_codec,
                    ..
                } => {
                    if generation == self.state.generation {
                        self.pending_nav_since = None;
                        self.last_decode_error = Some((error, missing_hevc_codec));
                        dirty = true;
                    }
                }
            }
        }

        if dirty {
            cx.notify();
        }
    }

    /// Advances all 120Hz springs and presence lifecycles; requests next VSync frame while active.
    pub fn tick_animations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Retire evicted VRAM handles into safe refcount-checked queue, then drop only unshared handles
        for evicted in self.vram.drain_evicted() {
            self.retired_images.retire(evicted);
        }
        for ready_to_drop in self.retired_images.drain_ready_to_drop() {
            let _ = window.drop_image(ready_to_drop);
        }

        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_frame_time)
            .as_secs_f32()
            .clamp(0.001, 0.033);
        self.last_frame_time = now;

        let rm = self.config.reduced_motion;
        let mut animating = false;
        animating |= self.menu_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.submenu_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.filmstrip_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.inspector_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.settings_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.first_run_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.rename_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.left_arrow_hover.tick_with_reduced_motion(dt, rm);
        animating |= self.right_arrow_hover.tick_with_reduced_motion(dt, rm);
        animating |= self.toast.tick(dt);

        animating |= self.zoom_spring.step(dt, SpringConfig::zoom());
        animating |= self.pan_x.step(dt, SpringConfig::zoom());
        animating |= self.pan_y.step(dt, SpringConfig::zoom());
        animating |= self.page_slide_spring.step(dt, SpringConfig::snappy());
        animating |= self.flip_h_anim.step(dt, SpringConfig::transform());
        animating |= self.flip_v_anim.step(dt, SpringConfig::transform());
        animating |= self.rotate_pulse.step(dt, SpringConfig::transform());
        animating |= self.filmstrip_scroll_x.step(dt, SpringConfig::gentle());

        // Frame-rate independent inertial pan glide after mouse release with soft bounds clamping
        if !self.canvas_dragging
            && (self.pan_velocity.0.abs() > 0.5 || self.pan_velocity.1.abs() > 0.5)
        {
            let nx = self.pan_x.target() + self.pan_velocity.0 * dt;
            let ny = self.pan_y.target() + self.pan_velocity.1 * dt;
            self.pan_x.set_target(nx);
            self.pan_y.set_target(ny);
            self.clamp_current_pan();
            let decay = 0.86_f32.powf(dt * 60.0);
            self.pan_velocity.0 *= decay;
            self.pan_velocity.1 *= decay;
            animating = true;
        }

        if self.page_fade < 1.0 {
            self.page_fade = (self.page_fade + dt * 9.5).min(1.0);
            animating = true;
        }
        let mut clear_prev = false;
        if let Some((_, alpha)) = &mut self.prev_photo_fade {
            *alpha -= dt * 10.0;
            if *alpha <= 0.01 {
                clear_prev = true;
            } else {
                animating = true;
            }
        }
        if clear_prev
            && let Some((old_prev, _)) = self.prev_photo_fade.take()
        {
            self.retired_images.retire(old_prev);
        }

        // Clear inactive menu enum once exit animation finishes
        if !self.menu_presence.should_render() && self.active_menu != ActiveMenu::None {
            self.active_menu = ActiveMenu::None;
            self.active_submenu = ActiveSubmenu::None;
        }
        if !self.submenu_presence.should_render() && self.active_submenu != ActiveSubmenu::None {
            self.active_submenu = ActiveSubmenu::None;
        }

        if animating {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
    }

    pub fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;

        // If Rename modal is open, route editing keys cleanly (IME composition flows through EntityInputHandler)
        if self.rename_presence.is_open() {
            match key {
                "escape" => {
                    self.rename_presence.close();
                    cx.notify();
                }
                "enter" => self.confirm_rename(cx),
                "backspace" => {
                    self.rename_buffer.backspace();
                    self.rename_error = validate_windows_stem(self.rename_buffer.text())
                        .err()
                        .map(|e| e.to_string());
                    cx.notify();
                }
                "delete" => {
                    self.rename_buffer.delete_forward();
                    self.rename_error = validate_windows_stem(self.rename_buffer.text())
                        .err()
                        .map(|e| e.to_string());
                    cx.notify();
                }
                "left" => {
                    self.rename_buffer.move_left();
                    cx.notify();
                }
                "right" => {
                    self.rename_buffer.move_right();
                    cx.notify();
                }
                "home" => {
                    self.rename_buffer.move_home();
                    cx.notify();
                }
                "end" => {
                    self.rename_buffer.move_end();
                    cx.notify();
                }
                "v" if ctrl => {
                    if let Ok(mut cb) = arboard::Clipboard::new()
                        && let Ok(text) = cb.get_text()
                    {
                        self.rename_buffer.insert_str(&text);
                        self.rename_error = validate_windows_stem(self.rename_buffer.text())
                            .err()
                            .map(|e| e.to_string());
                        cx.notify();
                    }
                }
                _ => {}
            }
            return;
        }

        // Prevent canvas shortcuts (Delete, Arrows, Rotate, Space, etc.) from leaking behind Settings/First-Run modals!
        if should_block_canvas_shortcut(
            self.settings_presence.is_open(),
            self.first_run_presence.is_open(),
            key,
        ) {
            return;
        }

        match key {
            "right" | "pagedown" => self.step_image(1, cx),
            "left" | "pageup" => self.step_image(-1, cx),
            "home" => self.navigate_to(0, true, cx),
            "end" if !self.state.entries.is_empty() => {
                self.navigate_to(self.state.entries.len() - 1, true, cx);
            }
            "escape" => {
                if self.settings_presence.is_open() {
                    self.settings_presence.close();
                } else if self.first_run_presence.is_open() {
                    self.config.first_run_prompt_completed = true;
                    self.persist_config();
                    self.first_run_presence.close();
                } else if self.menu_presence.is_open() {
                    self.close_menus(cx);
                } else if self.inspector_presence.is_open() {
                    self.inspector_presence.close();
                } else if self.state.compare.is_some() {
                    self.toggle_compare_2up(cx);
                } else if self.is_fullscreen {
                    window.toggle_fullscreen();
                    self.is_fullscreen = false;
                }
                cx.notify();
            }
            "h" if !ctrl => self.apply_transform_action(|t| t.toggle_flip_h(), "flip_h", cx),
            "v" if !ctrl => self.apply_transform_action(|t| t.toggle_flip_v(), "flip_v", cx),
            "r" => {
                if shift {
                    self.apply_transform_action(|t| t.rotate_ccw(), "rotate", cx);
                } else {
                    self.apply_transform_action(|t| t.rotate_cw(), "rotate", cx);
                }
            }
            "0" => {
                if ctrl {
                    self.apply_transform_action(|t| t.reset(), "reset", cx);
                } else {
                    self.zoom_to_fit(cx);
                }
            }
            "1" if !ctrl => self.zoom_to_actual(cx),
            "=" | "+" => {
                let z = self.effective_zoom() * 1.25;
                self.set_zoom_target(z, cx);
            }
            "-" => {
                let z = self.effective_zoom() / 1.25;
                self.set_zoom_target(z, cx);
            }
            "space" | "t" => self.cycle_active_layer(cx),
            "i" => {
                self.inspector_presence.toggle();
                cx.notify();
            }
            "g" => {
                self.filmstrip_presence.toggle();
                self.config.show_filmstrip = self.filmstrip_presence.is_open();
                self.persist_config();
                cx.notify();
            }
            "p" if !ctrl => self.toggle_focus_peaking(cx),
            "e" if !ctrl => self.toggle_clipping_warning(cx),
            "c" if ctrl => self.copy_image_to_clipboard(cx),
            "c" => self.toggle_compare_2up(cx),
            "l" if !ctrl => {
                self.config.theme = match self.config.theme {
                    ThemeMode::Dark => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::Dark,
                };
                self.persist_config();
                self.show_toast(
                    match self.config.theme {
                        ThemeMode::Dark => "已切换至：深色暗房主题",
                        ThemeMode::Light => "已切换至：浅色极简主题",
                    },
                    None,
                    cx,
                );
            }
            "o" if ctrl => self.open_file_picker(cx),
            "," if ctrl => self.open_settings_modal(cx),
            "f2" => self.open_rename_modal(cx),
            "f5" => {
                self.slideshow_running = !self.slideshow_running;
                self.last_slideshow_tick = Instant::now();
                self.show_toast(
                    if self.slideshow_running {
                        "幻灯片播放：已开始"
                    } else {
                        "幻灯片播放：已暂停"
                    },
                    None,
                    cx,
                );
            }
            "f11" => {
                window.toggle_fullscreen();
                self.is_fullscreen = !self.is_fullscreen;
                cx.notify();
            }
            "delete" => self.delete_current_to_trash(cx),
            _ => {}
        }
    }

    pub fn active_brand_dot(&self) -> Option<gpui::Rgba> {
        if !self.config.brand_accent_enabled {
            return None;
        }
        let hint = self
            .state
            .current_entry()
            .map(|e| e.brand_hint)
            .unwrap_or(CameraBrandHint::Generic);
        brand_accent(hint)
    }
}

impl Focusable for LumaViewApp {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for LumaViewApp {
    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.rename_presence.is_open()
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, adj) = self.rename_buffer.text_for_utf16_range(range);
        *adjusted_range = Some(adj);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.rename_buffer.selected_utf16_range(),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.rename_buffer.marked_utf16_range()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.rename_buffer.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.rename_presence.is_open() {
            return;
        }
        self.rename_buffer.replace_text_utf16(range, text);
        self.rename_error = validate_windows_stem(self.rename_buffer.text())
            .err()
            .map(|e| e.to_string());
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.rename_presence.is_open() {
            return;
        }
        self.rename_buffer
            .replace_and_mark_utf16(range, new_text, new_selected_range);
        self.rename_error = validate_windows_stem(self.rename_buffer.text())
            .err()
            .map(|e| e.to_string());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.rename_buffer.utf16_len())
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rename_buffer.set_selected_utf16_range(range_utf16);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.rename_buffer.utf16_len())
    }
}

impl Render for LumaViewApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tick_animations(window, cx);
        let vp = window.viewport_size();
        let filmstrip_h = self.filmstrip_presence.progress() * 88.0;
        self.canvas_size = (
            f32::from(vp.width).max(320.0),
            (f32::from(vp.height) - 48.0 - 44.0 - filmstrip_h).max(200.0),
        );

        let palette = self.palette();

        div()
            .id("lumaview-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(palette.canvas_bg)
            .text_color(palette.text_primary)
            .on_key_down(cx.listener(Self::handle_key_down))
            // Global mouse-move & mouse-up capture so filmstrip/titlebar drag-out (>=8px)
            // and zoom slider dragging work reliably even when pointer leaves child bounds
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                let x = f32::from(ev.position.x);
                let y = f32::from(ev.position.y);
                this.pointer_pos = (x, y);

                if this.slider_dragging {
                    let (left, width) = *this.slider_track_bounds.lock();
                    let target = slider_x_to_zoom(x, left, width);
                    this.set_zoom_target(target, cx);
                    return;
                }

                if let Some((entry, origin)) = this.pending_drag_out.clone()
                    && exceeds_drag_threshold(origin, (x, y))
                {
                    this.pending_drag_out = None;
                    this.trigger_drag_out_for_entry(&entry, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, _cx| {
                    this.canvas_dragging = false;
                    this.drag_origin = None;
                    this.pending_drag_out = None;
                    this.slider_dragging = false;
                }),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                if let Some(first) = paths.paths().first() {
                    this.open_path(first, cx);
                }
            }))
            // 1. Unified 48px frameless Fluent titlebar + toolbar
            .child(self.render_titlebar(&palette, cx))
            // 2. Main center darkroom viewport (+ optional sliding right EXIF/histogram drawer)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .overflow_hidden()
                    .child(self.render_canvas(&palette, cx))
                    .when(self.inspector_presence.should_render(), |el| {
                        el.child(self.render_inspector(&palette, cx))
                    }),
            )
            // 3. Bottom floating filmstrip dock (animated spring slide)
            .when(self.filmstrip_presence.should_render(), |el| {
                el.child(self.render_filmstrip(&palette, cx))
            })
            // 4. Bottom 44px status & zoom control bar
            .child(self.render_statusbar(&palette, cx))
            // 5. Floating animated dropdown menus, context menu & secondary submenus
            .when(self.menu_presence.should_render(), |el| {
                el.child(self.render_active_menus(&palette, cx))
            })
            // 6. Floating animated Toast / OSD capsule
            .when_some(self.toast.render(&palette), |el, toast_pill| {
                el.child(
                    div()
                        .absolute()
                        .top(px(58.0))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(toast_pill),
                )
            })
            // 7. Animated Modals (Settings, First-Run Default App Prompt, Rename)
            .when(self.settings_presence.should_render(), |el| {
                el.child(self.render_settings_modal(&palette, cx))
            })
            .when(self.first_run_presence.should_render(), |el| {
                el.child(self.render_first_run_modal(&palette, cx))
            })
            .when(self.rename_presence.should_render(), |el| {
                el.child(self.render_rename_modal(&palette, cx))
            })
    }
}

pub fn frame_to_render_image(frame: &DecodedFrame) -> Arc<RenderImage> {
    let rgba_buf =
        RgbaImage::from_raw(frame.width, frame.height, frame.bgra_pixels.as_ref().clone())
            .unwrap_or_else(|| RgbaImage::new(1, 1));
    let mut frames = SmallVec::new();
    frames.push(Frame::new(rgba_buf));
    Arc::new(RenderImage::new(frames))
}

fn build_active_overlay(
    frame: &DecodedFrame,
    peaking: bool,
    clipping: bool,
) -> Option<Arc<RenderImage>> {
    if !peaking && !clipping {
        return None;
    }
    let mut combined = if peaking {
        build_focus_peaking_overlay(frame, 0.58, [90, 235, 65, 210])
    } else {
        vec![0u8; frame.bgra_pixels.len()]
    };
    if clipping {
        let clip = build_clipping_overlay(frame);
        for (dst, src) in combined.chunks_exact_mut(4).zip(clip.chunks_exact(4)) {
            if src[3] > 0 {
                dst.copy_from_slice(src);
            }
        }
    }
    let rgba_buf = RgbaImage::from_raw(frame.width, frame.height, combined)?;
    let mut frames = SmallVec::new();
    frames.push(Frame::new(rgba_buf));
    Some(Arc::new(RenderImage::new(frames)))
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn decode_source_badge(src: DecodeSource) -> &'static str {
    match src {
        DecodeSource::Raster => "",
        DecodeSource::RawEmbeddedJpg => "内嵌预览",
        DecodeSource::RawFullSensor => "真 RAW",
        DecodeSource::RawPreviewOnlyFallback => "仅预览",
    }
}
