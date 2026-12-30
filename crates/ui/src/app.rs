//! Root GPUI application entity orchestrating core state, 4-tier cache, 120Hz animations,
//! native Windows drag-out copy, file associations, and all UI views.

mod file_ops;
mod navigation;
mod presentation;
mod scan;
mod zoom;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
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
use lumaview_cache::{CacheEngine, PhotoAnalysis};
use lumaview_codec::analyze::{build_focus_peaking_overlay, paint_clipping};
use lumaview_codec::{ColorSpaceInfo, DecodeSource, DecodedFrame};
use lumaview_core::config::{
    AppConfig, ThemeMode, disk_cache_db_path, safe_ram_budget_cap_mb_for_total, save_config,
    total_system_ram_mb,
};
use lumaview_core::formats::{CameraBrandHint, FormatKind, all_supported_extensions, classify_path};
use lumaview_core::scanner::{ActiveLayer, PhotoEntry};
use lumaview_core::state::{ComparePane, TransformState, ViewerState, validate_windows_stem};
use lumaview_media::{VideoPlayer, VideoPlayerEvent};
use lumaview_platform_win::associations::{ExtensionAssocStatus, query_association_status};
use lumaview_platform_win::display::read_primary_monitor_icc;
use lumaview_platform_win::editors::{ExternalEditor, discover_installed_editors};
use lumaview_platform_win::single_instance::SingleInstanceServer;
use parking_lot::Mutex;
use smallvec::SmallVec;

use crate::components::toast::ToastState;
use crate::interaction::{
    BoundedThumbAtlas, RenameTextBuffer, TextureRetirementQueue,
    exceeds_drag_threshold, should_block_canvas_shortcut,
    slider_x_to_zoom, video_track_x_to_timestamp_ms,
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
    pub generation: u64,
    pub path: PathBuf,
    pub raw_frame: Arc<DecodedFrame>,
    pub display_frame: Arc<DecodedFrame>,
    pub render_image: Arc<RenderImage>,
    pub overlay_image: Option<Arc<RenderImage>>,
    pub transform: TransformState,
}

pub struct LumaViewApp {
    pub focus_handle: FocusHandle,
    pub config: AppConfig,
    pub state: ViewerState,
    pub current_dir: Option<PathBuf>,
    scan: scan::ScanState,
    pub cache: Arc<CacheEngine>,
    vram: VramWindow<presentation::Texture>,
    pub retired_images: TextureRetirementQueue<RenderImage>,
    pub thumb_images: BoundedThumbAtlas<RenderImage>,
    pub current_photo: Option<RenderedPhoto>,
    full_res_frame: Option<Arc<DecodedFrame>>,
    full_res_requested_for: Option<(u64, PathBuf)>,
    zoom_tiles: zoom::ZoomTiles,
    pub compare_left_photo: Option<RenderedPhoto>,
    compare_left_layer: ActiveLayer,
    pub current_metadata: Option<Arc<PhotoAnalysis>>,
    pub compare_left_metadata: Option<Arc<PhotoAnalysis>>,
    pub per_photo_transforms: HashMap<PathBuf, TransformState>,
    pub last_decode_error: Option<(String, bool)>,
    pub(crate) loading_preview: Option<Arc<RenderImage>>,
    pub(crate) loading_visible: bool,
    pub pending_nav_since: Option<Instant>,
    pub ipc_server: Option<SingleInstanceServer>,

    // Async clipboard & standalone-RAW drag export channels
    pub clipboard_tx: mpsc::Sender<Result<(), String>>,
    pub clipboard_rx: mpsc::Receiver<Result<(), String>>,
    pub drag_export_cache: Arc<Mutex<HashMap<PathBuf, PathBuf>>>,
    pub drag_export_in_flight: Arc<Mutex<HashSet<PathBuf>>>,
    pub drag_export_tx: mpsc::Sender<(PathBuf, Result<PathBuf, String>)>,
    pub drag_export_rx: mpsc::Receiver<(PathBuf, Result<PathBuf, String>)>,
    pub video_player: VideoPlayer,
    pub video_track_bounds: Arc<Mutex<(f32, f32)>>,
    pub(crate) video_probes_in_flight: HashSet<PathBuf>,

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
    pub viewport_size: (f32, f32),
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
    pub shortcuts_presence: PresenceAnim,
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
    pub(super) delete_in_flight: bool,
    pub(super) outbound_drag_active: bool,
    pub(super) outbound_drag_finished_at: Option<Instant>,
    pub(super) last_nav_at: Option<Instant>,
    pub(super) prefetch_deferred_gen: Option<u64>,
    pub(crate) system_ram_mb: u32,
    pub(crate) safe_ram_cap_mb: u32,
    pending_activate_window: bool,
    window_bounds_dirty_since: Option<Instant>,
}

impl LumaViewApp {
    pub fn new(
        launch: LaunchOptions,
        config: AppConfig,
        ipc_server: Option<SingleInstanceServer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let system_ram_mb = total_system_ram_mb();
        let safe_ram_cap_mb = safe_ram_budget_cap_mb_for_total(system_ram_mb);
        let requested_ram_mb = config.cache.ram_budget_mb;
        let effective_ram_mb = requested_ram_mb.clamp(512, safe_ram_cap_mb);
        log::info!(
            "Cache init: requested={}MB, effective={}MB (system_ram={}MB, safe_cap={}MB)",
            requested_ram_mb,
            effective_ram_mb,
            system_ram_mb,
            safe_ram_cap_mb
        );
        let ram_bytes = (effective_ram_mb as usize) * 1024 * 1024;
        let disk_bytes = (config.cache.disk_cache_mb as u64) * 1024 * 1024;
        let mut engine = CacheEngine::new(disk_cache_db_path(), ram_bytes, disk_bytes)
            .or_else(|err| {
                log::warn!("primary disk cache locked or unavailable ({err}), falling back to temp db");
                let fallback = std::env::temp_dir()
                    .join(format!("lumaview-cache-{}.redb", std::process::id()));
                CacheEngine::new(fallback, ram_bytes, disk_bytes)
            })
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
        let (clipboard_tx, clipboard_rx) = mpsc::channel();
        let (drag_export_tx, drag_export_rx) = mpsc::channel();

        let mut app = Self {
            focus_handle,
            config,
            state: ViewerState::default(),
            current_dir: None,
            scan: scan::ScanState::default(),
            cache,
            vram: VramWindow::new(6),
            retired_images: TextureRetirementQueue::new(),
            thumb_images: BoundedThumbAtlas::new(256),
            current_photo: None,
            full_res_frame: None,
            full_res_requested_for: None,
            zoom_tiles: zoom::ZoomTiles::default(),
            compare_left_photo: None,
            compare_left_layer: ActiveLayer::StandaloneRaster,
            current_metadata: None,
            compare_left_metadata: None,
            per_photo_transforms: HashMap::new(),
            last_decode_error: None,
            loading_preview: None,
            loading_visible: false,
            pending_nav_since: None,
            ipc_server,
            clipboard_tx,
            clipboard_rx,
            drag_export_cache: Arc::new(Mutex::new(HashMap::new())),
            drag_export_in_flight: Arc::new(Mutex::new(HashSet::new())),
            drag_export_tx,
            drag_export_rx,
            video_player: VideoPlayer::new(1920),
            video_track_bounds: Arc::new(Mutex::new((140.0, 600.0))),
            video_probes_in_flight: HashSet::new(),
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
            viewport_size: (1280.0, 820.0),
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
            shortcuts_presence: PresenceAnim::closed().with_config(SpringConfig::gentle()),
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
            delete_in_flight: false,
            outbound_drag_active: false,
            outbound_drag_finished_at: None,
            last_nav_at: None,
            prefetch_deferred_gen: None,
            system_ram_mb,
            safe_ram_cap_mb,
            pending_activate_window: false,
            window_bounds_dirty_since: None,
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

    pub fn active_layer_display_info(&self) -> Option<(String, String, u64)> {
        let entry = self.active_entry()?;
        let layer = if self
            .state
            .compare
            .is_some_and(|c| c.focused == ComparePane::Left)
        {
            self.compare_left_layer
        } else {
            self.state.active_layer
        };
        let path = entry.path_for_layer(layer);
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(entry.display_name())
            .to_owned();
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| entry.primary_ext_label.clone());
        let size = entry.version_for_layer(layer).size_bytes;
        Some((file_name, ext, size))
    }

    pub fn has_blocking_overlay(&self) -> bool {
        self.menu_presence.is_open()
            || self.settings_presence.is_open()
            || self.shortcuts_presence.is_open()
            || self.first_run_presence.is_open()
            || self.rename_presence.is_open()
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


    pub fn persist_config(&self) {
        let _ = save_config(&self.config);
    }

    pub fn show_toast(&mut self, msg: impl Into<String>, accent: Option<gpui::Rgba>, cx: &mut Context<Self>) {
        self.toast.show(msg, Duration::from_millis(1900), accent);
        cx.notify();
    }

    pub fn display_max_edge(&self) -> u32 {
        // Screen-matched 2.5K QHD+ proxy (~17.5 MB vs 39.3 MB at 4K) — 2.25x less RAM/VRAM
        // and 2.25x faster GPU upload while zooming past 70% seamlessly loads FullRes 1:1 tiles.
        2560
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
        self.rebuild_photo(editing_left, next_tr, cx);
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
        self.refresh_overlay(false, cx);
        self.refresh_overlay(true, cx);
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
        self.refresh_overlay(false, cx);
        self.refresh_overlay(true, cx);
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


    pub fn open_menu(&mut self, menu: ActiveMenu, cx: &mut Context<Self>) {
        if self.active_menu == menu && self.menu_presence.is_open() {
            self.close_menus(cx);
            return;
        }
        self.toast.dismiss();
        self.active_menu = menu;
        self.active_submenu = ActiveSubmenu::None;
        self.submenu_presence.snap(false);
        self.menu_presence.snap(false);
        self.menu_presence.open();
        self.left_arrow_hover.close();
        self.right_arrow_hover.close();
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

    pub(super) fn current_video_path(&self) -> Option<PathBuf> {
        let entry = self.state.current_entry()?;
        let path = entry.path_for_layer(self.state.active_layer).to_path_buf();
        (classify_path(&path).is_some_and(|info| info.kind == FormatKind::Video)).then_some(path)
    }

    pub(crate) fn poll_video_playback(&mut self, cx: &mut Context<Self>) -> bool {
        let mut dirty = false;
        let active_video = self.current_video_path();
        for event in self.video_player.poll() {
            match event {
                VideoPlayerEvent::ProbeReady { path, .. } => {
                    if active_video.as_deref() == Some(path.as_path()) {
                        dirty = true;
                    }
                }
                VideoPlayerEvent::FrameReady { path, frame } => {
                    if active_video.as_deref() != Some(path.as_path()) {
                        continue;
                    }
                    let is_first_frame =
                        self.pending_nav_since.is_some() || self.current_photo.is_none();
                    let decoded = Arc::new(DecodedFrame {
                        width: frame.width,
                        height: frame.height,
                        orig_width: frame.orig_width,
                        orig_height: frame.orig_height,
                        bgra_pixels: frame.bgra,
                        source: DecodeSource::Raster,
                        color_space: ColorSpaceInfo::Srgb,
                    });
                    let photo = self.make_photo(
                        self.state.current_index,
                        self.state.generation,
                        path,
                        decoded,
                        self.state.transform,
                    );
                    let old_photo = self.current_photo.replace(photo);
                    self.retire_photo(old_photo);
                    if is_first_frame {
                        if self.smoke_exit_ms.is_some()
                            && let Some(start) = self.pending_nav_since
                        {
                            eprintln!(
                                "LUMAVIEW_DISPLAY_READY elapsed_ms={}",
                                start.elapsed().as_millis()
                            );
                        }
                        if self.loading_preview.is_some() {
                            self.page_fade = 1.0;
                            self.page_slide_spring.snap_to(0.0);
                        }
                        self.reset_loading_preview();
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
                    }
                    if !self.video_player.is_playing()
                        && (self.focus_peaking || self.clipping_warning)
                    {
                        self.refresh_overlay(false, cx);
                    }
                    dirty = true;
                }
                VideoPlayerEvent::PlaybackEnded { path } => {
                    if active_video.as_deref() == Some(path.as_path()) {
                        dirty = true;
                    }
                }
                VideoPlayerEvent::Error { path, message } => {
                    if active_video.as_deref() == Some(path.as_path()) {
                        self.reset_loading_preview();
                        self.pending_nav_since = None;
                        self.last_decode_error =
                            Some((format!("视频帧解码失败：{message}"), false));
                        dirty = true;
                    }
                }
            }
        }
        dirty
    }

    pub fn toggle_video_playback(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.current_video_path() else {
            return;
        };
        if self.video_player.current_path() != Some(path.as_path()) {
            self.video_player.open(path);
        }
        self.video_player.toggle_play();
        if !self.video_player.is_playing() && (self.focus_peaking || self.clipping_warning) {
            self.refresh_overlay(false, cx);
        }
        cx.notify();
    }

    pub fn seek_video_by(&mut self, delta_ms: i64, cx: &mut Context<Self>) {
        let Some(path) = self.current_video_path() else {
            return;
        };
        if self.video_player.current_path() != Some(path.as_path()) {
            self.video_player.open(path);
        }
        self.video_player.seek_by(delta_ms);
        cx.notify();
    }

    pub fn toggle_video_mute(&mut self, cx: &mut Context<Self>) {
        if self.current_video_path().is_none() {
            return;
        }
        let muted = self.video_player.toggle_mute();
        self.show_toast(
            if muted { "视频已静音" } else { "已恢复视频音量" },
            None,
            cx,
        );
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

        // 2. Single-instance IPC forwarding (drain queue, open latest, activate window)
        let mut latest_ipc_path = None;
        if let Some(ipc) = &self.ipc_server {
            while let Some(new_path) = ipc.try_recv() {
                latest_ipc_path = Some(new_path);
            }
        }
        if let Some(new_path) = latest_ipc_path {
            self.open_path(&new_path, cx);
            self.pending_activate_window = true;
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

        dirty |= self.poll_video_playback(cx);

        if let Some(since) = self.window_bounds_dirty_since
            && since.elapsed() >= Duration::from_millis(500)
        {
            self.window_bounds_dirty_since = None;
            self.persist_config();
        }

        // Once rapid arrow-key scrubbing settles for >= 120ms, launch the full +10/-3 HD
        // prefetch & filmstrip pre-warming window.
        if let Some(deferred_gen) = self.prefetch_deferred_gen
            && deferred_gen == self.state.generation
            && self
                .last_nav_at
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(120))
        {
            self.prefetch_deferred_gen = None;
            self.cache.schedule_deferred_prefetch(
                self.state.current_index,
                self.state.last_direction,
                &self.state.entries,
                self.state.generation,
                self.display_max_edge(),
            );
        }

        dirty |= self.drain_cache_events(cx);
        dirty |= self.update_loading_preview(dirty);
        if dirty {
            cx.notify();
        }
    }

    /// Advances all 120Hz springs and presence lifecycles; requests next VSync frame while active.
    pub fn tick_animations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Retire evicted VRAM handles into safe refcount-checked queue, then drop only unshared handles
        for evicted in self.vram.drain_evicted() {
            self.retired_images.retire(evicted.image);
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
        animating |= self.shortcuts_presence.tick_with_reduced_motion(dt, rm);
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

        if self.page_fade < 1.0 {
            self.page_fade = (self.page_fade + dt * 9.5).min(1.0);
            animating = true;
        }

        // Drain cache & video stream events at full VSync cadence while actively playing/scrubbing video
        // or decoding a cold target so frames appear on the very first VSync frame ready.
        if self.video_player.is_playing() || self.video_player.is_scrubbing() {
            let _ = self.poll_video_playback(cx);
            animating = true;
        }
        if self.pending_nav_since.is_some() {
            let mut changed = self.drain_cache_events(cx);
            changed |= self.poll_video_playback(cx);
            let _ = self.update_loading_preview(changed);
            if self.pending_nav_since.is_some() {
                animating = true;
            }
        }

        // Clear inactive menu enum once exit animation finishes
        if !self.menu_presence.should_render() && self.active_menu != ActiveMenu::None {
            self.active_menu = ActiveMenu::None;
            self.active_submenu = ActiveSubmenu::None;
        }
        if !self.submenu_presence.should_render() && self.active_submenu != ActiveSubmenu::None {
            self.active_submenu = ActiveSubmenu::None;
        }

        if animating && !self.outbound_drag_active {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
    }

    pub fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;

        // If Rename modal is open, route editing keys cleanly (IME composition flows through EntityInputHandler)
        if self.rename_presence.is_open() {
            // While an IME composition is active (e.g. Microsoft Pinyin), let the IME handle
            // Enter/Escape/Backspace/Arrows first instead of prematurely confirming or closing.
            if self.rename_buffer.marked_utf16_range().is_some() {
                cx.propagate();
                return;
            }
            match key {
                "escape" => {
                    cx.stop_propagation();
                    self.rename_presence.close();
                    cx.notify();
                }
                "enter" => {
                    cx.stop_propagation();
                    self.confirm_rename(cx);
                }
                "backspace" => {
                    cx.stop_propagation();
                    self.rename_buffer.backspace();
                    self.rename_error = validate_windows_stem(self.rename_buffer.text())
                        .err()
                        .map(|e| e.to_string());
                    cx.notify();
                }
                "delete" => {
                    cx.stop_propagation();
                    self.rename_buffer.delete_forward();
                    self.rename_error = validate_windows_stem(self.rename_buffer.text())
                        .err()
                        .map(|e| e.to_string());
                    cx.notify();
                }
                "left" => {
                    cx.stop_propagation();
                    self.rename_buffer.move_left();
                    cx.notify();
                }
                "right" => {
                    cx.stop_propagation();
                    self.rename_buffer.move_right();
                    cx.notify();
                }
                "home" => {
                    cx.stop_propagation();
                    self.rename_buffer.move_home();
                    cx.notify();
                }
                "end" => {
                    cx.stop_propagation();
                    self.rename_buffer.move_end();
                    cx.notify();
                }
                "v" if ctrl => {
                    cx.stop_propagation();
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
                _ => {
                    // Propagate printable keys so Windows TranslateMessage emits WM_CHAR into EntityInputHandler!
                    if !ctrl && !ev.keystroke.modifiers.alt {
                        cx.propagate();
                    } else {
                        cx.stop_propagation();
                    }
                }
            }
            return;
        }

        if self.shortcuts_presence.is_open() {
            if matches!(key, "escape" | "f1" | "?") || (key == "/" && shift) {
                self.shortcuts_presence.close();
                cx.notify();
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
            "space" if self.current_video_path().is_some() => self.toggle_video_playback(cx),
            "up" if self.current_video_path().is_some() => self.seek_video_by(10_000, cx),
            "down" if self.current_video_path().is_some() => self.seek_video_by(-10_000, cx),
            "m" if !ctrl && self.current_video_path().is_some() => self.toggle_video_mute(cx),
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
                let z = self.target_zoom() * 1.25;
                self.set_zoom_target(z, cx);
            }
            "-" => {
                let z = self.target_zoom() / 1.25;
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
        if self.pending_activate_window {
            self.pending_activate_window = false;
            window.activate_window();
        }
        self.tick_animations(window, cx);
        match window.window_bounds() {
            gpui::WindowBounds::Windowed(b) => {
                let w = (f32::from(b.size.width).round() as u32).clamp(680, 7680);
                let h = (f32::from(b.size.height).round() as u32).clamp(460, 4320);
                if self.config.window_maximized
                    || self.config.window_width != w
                    || self.config.window_height != h
                {
                    self.config.window_maximized = false;
                    self.config.window_width = w;
                    self.config.window_height = h;
                    self.window_bounds_dirty_since = Some(Instant::now());
                }
            }
            gpui::WindowBounds::Maximized(_) => {
                if !self.config.window_maximized {
                    self.config.window_maximized = true;
                    self.window_bounds_dirty_since = Some(Instant::now());
                }
            }
            gpui::WindowBounds::Fullscreen(_) => {}
        }
        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width).max(320.0);
        let vp_h = f32::from(vp.height).max(240.0);
        self.viewport_size = (vp_w, vp_h);
        let filmstrip_h = self.filmstrip_presence.progress() * 88.0;
        let inspector_w = self.inspector_presence.progress() * 304.0;
        self.canvas_size = (
            (vp_w - inspector_w).max(240.0),
            (vp_h - 48.0 - 44.0 - filmstrip_h).max(200.0),
        );

        let palette = self.palette();
        let modal_overlay_visible = toast_should_render_above_modals(
            self.settings_presence.should_render(),
            self.shortcuts_presence.should_render(),
            self.first_run_presence.should_render(),
            self.rename_presence.should_render(),
        );
        let video_controls_visible = self.current_video_path().is_some()
            && self.state.compare.is_none()
            && self.current_photo.is_some();
        let bottom_toast_offset = compute_toast_bottom_offset(
            self.filmstrip_presence.should_render(),
            filmstrip_h,
            video_controls_visible,
        );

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
            // Global mouse-move & mouse-up capture so filmstrip/titlebar drag-out (>=8px),
            // edge prev/next arrow hover, and zoom slider dragging work reliably across the whole window
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                let x = f32::from(ev.position.x);
                let y = f32::from(ev.position.y);
                this.pointer_pos = (x, y);

                // Update floating edge arrows strictly when cursor is inside the main canvas band
                let in_canvas_y = y > 48.0 && y < 48.0 + this.canvas_size.1;
                let allow_arrows = in_canvas_y
                    && this.state.entries.len() > 1
                    && !this.has_blocking_overlay()
                    && !this.slider_dragging
                    && !this.video_player.is_scrubbing();
                let cw = this.canvas_size.0.max(200.0);
                let show_left = allow_arrows && x < cw * 0.14;
                let show_right = allow_arrows && x > cw * 0.86;
                if show_left != this.left_arrow_hover.is_open() {
                    if show_left {
                        this.left_arrow_hover.open();
                    } else {
                        this.left_arrow_hover.close();
                    }
                    cx.notify();
                }
                if show_right != this.right_arrow_hover.is_open() {
                    if show_right {
                        this.right_arrow_hover.open();
                    } else {
                        this.right_arrow_hover.close();
                    }
                    cx.notify();
                }

                if this.slider_dragging {
                    let (left, width) = *this.slider_track_bounds.lock();
                    let target = slider_x_to_zoom(x, left, width);
                    this.set_zoom_target(target, cx);
                    return;
                }

                if this.video_player.is_scrubbing() {
                    if let Some(duration) = this.video_player.duration_ms() {
                        let (left, width) = *this.video_track_bounds.lock();
                        let target_ms = video_track_x_to_timestamp_ms(x, left, width, duration);
                        this.video_player.scrub_to(target_ms);
                        let _ = this.poll_video_playback(cx);
                        cx.notify();
                    }
                    return;
                }

                // Global zoomed-pan tracking across the whole window so dragging never
                // stalls if the cursor brushes over the titlebar or filmstrip.
                if this.canvas_dragging && this.can_pan_current_photo() && !ev.modifiers.alt {
                    this.apply_pan_drag((x, y), cx);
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
                cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
                    this.canvas_dragging = false;
                    this.drag_origin = None;
                    this.pending_drag_out = None;
                    this.slider_dragging = false;
                    if this.video_player.is_scrubbing() {
                        this.video_player.end_scrub();
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                // Ignore drops triggered when releasing our own outbound OLE drag back over
                // LumaView's window — prevents clearing the canvas or rescanning the folder!
                let recent_self_drag = this.outbound_drag_active
                    || this
                        .outbound_drag_finished_at
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(450));
                if recent_self_drag {
                    log::info!("Ignoring self-drop back onto LumaView window");
                    return;
                }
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
            // 5. Floating animated Toast / OSD capsule (anchored cleanly above bottom dock & video controls, BELOW menus!)
            .when_some(
                (!modal_overlay_visible)
                    .then(|| self.toast.render(&palette))
                    .flatten(),
                |el, toast_pill| {
                    el.child(
                        div()
                            .absolute()
                            .bottom(px(bottom_toast_offset))
                            .left_0()
                            .right_0()
                            .flex()
                            .justify_center()
                            .child(toast_pill),
                    )
                },
            )
            // 6. Floating animated dropdown menus, context menu & secondary submenus (ALWAYS above canvas toast!)
            .when(self.menu_presence.should_render(), |el| {
                el.child(self.render_active_menus(&palette, cx))
            })
            // 7. Animated Modals (Settings, Shortcuts Help, First-Run Default App Prompt, Rename)
            .when(self.settings_presence.should_render(), |el| {
                el.child(self.render_settings_modal(&palette, cx))
            })
            .when(self.shortcuts_presence.should_render(), |el| {
                el.child(self.render_shortcuts_modal(&palette, cx))
            })
            .when(self.first_run_presence.should_render(), |el| {
                el.child(self.render_first_run_modal(&palette, cx))
            })
            .when(self.rename_presence.should_render(), |el| {
                el.child(self.render_rename_modal(&palette, cx))
            })
            // 8. In-modal Toast feedback (renders ABOVE active modals so Settings/Rename actions show instant feedback)
            .when_some(
                modal_overlay_visible
                    .then(|| self.toast.render(&palette))
                    .flatten(),
                |el, toast_pill| {
                    el.child(
                        div()
                            .absolute()
                            .bottom(px(MODAL_TOAST_BOTTOM_OFFSET))
                            .left_0()
                            .right_0()
                            .flex()
                            .justify_center()
                            .child(toast_pill),
                    )
                },
            )
    }
}

impl Drop for LumaViewApp {
    fn drop(&mut self) {
        self.video_player.close();
        if self.window_bounds_dirty_since.take().is_some() {
            self.persist_config();
        }
    }
}

pub fn format_video_clock(ms: u64) -> String {
    let total_seconds = ms / 1000;
    let hours = total_seconds / 3600;
    let mins = (total_seconds % 3600) / 60;
    let secs = total_seconds % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

pub fn format_short_duration(ms: u64) -> String {
    let total_seconds = ms.saturating_add(500) / 1000;
    let mins = total_seconds / 60;
    let secs = total_seconds % 60;
    format!("{mins}:{secs:02}")
}

pub const MODAL_TOAST_BOTTOM_OFFSET: f32 = 28.0;

pub fn toast_should_render_above_modals(
    settings_open: bool,
    shortcuts_open: bool,
    first_run_open: bool,
    rename_open: bool,
) -> bool {
    settings_open || shortcuts_open || first_run_open || rename_open
}

pub fn compute_toast_bottom_offset(
    filmstrip_visible: bool,
    filmstrip_h: f32,
    video_controls_visible: bool,
) -> f32 {
    let base = if filmstrip_visible {
        52.0 + filmstrip_h
    } else {
        54.0
    };
    if video_controls_visible {
        base + 58.0
    } else {
        base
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
        build_focus_peaking_overlay(frame, 0.58, [90, 235, 65, 185])
    } else {
        vec![0u8; frame.bgra_pixels.len()]
    };
    if clipping {
        paint_clipping(frame, &mut combined);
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

#[cfg(test)]
mod tests {
    use super::{
        compute_toast_bottom_offset, format_short_duration, format_video_clock,
        toast_should_render_above_modals,
    };

    #[test]
    fn video_clock_and_short_badge_formatting_cover_subminute_and_hour_durations() {
        assert_eq!(format_video_clock(0), "00:00");
        assert_eq!(format_video_clock(17_400), "00:17");
        assert_eq!(format_video_clock(3_725_000), "1:02:05");
        assert_eq!(format_short_duration(17_400), "0:17");
        assert_eq!(format_short_duration(125_600), "2:06");
    }

    #[test]
    fn toast_offset_clears_video_controls_hud_when_active() {
        assert_eq!(compute_toast_bottom_offset(true, 88.0, false), 140.0);
        assert_eq!(compute_toast_bottom_offset(true, 88.0, true), 198.0);
        assert_eq!(compute_toast_bottom_offset(false, 0.0, true), 112.0);
    }

    #[test]
    fn toast_renders_above_modals_whenever_any_modal_is_visible() {
        assert!(!toast_should_render_above_modals(false, false, false, false));
        assert!(toast_should_render_above_modals(true, false, false, false));
        assert!(toast_should_render_above_modals(false, true, false, false));
        assert!(toast_should_render_above_modals(false, false, true, false));
        assert!(toast_should_render_above_modals(false, false, false, true));
    }
}
