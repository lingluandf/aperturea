//! Root GPUI application entity orchestrating core state, 4-tier cache, 120Hz animations,
//! native Windows drag-out copy, file associations, and all UI views.

mod file_ops;
mod navigation;
mod presentation;
mod scan;
pub(crate) mod zoom;

use std::collections::{HashMap, HashSet, VecDeque};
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
use lumaview_platform_win::cursor::{HandCursorMode, apply_hand_cursor_override};
use lumaview_platform_win::display::read_primary_monitor_icc;
use lumaview_platform_win::editors::{ExternalEditor, discover_installed_editors};
use lumaview_platform_win::single_instance::SingleInstanceServer;
use parking_lot::Mutex;
use smallvec::SmallVec;

use crate::components::toast::ToastState;
use crate::icons;
use crate::interaction::{
    BoundedThumbAtlas, DoubleClickTracker, FilmstripDragIntent, RenameTextBuffer,
    TextureRetirementQueue, classify_filmstrip_drag, exceeds_drag_threshold,
    should_block_canvas_shortcut_any, slider_x_to_zoom, video_track_x_to_timestamp_ms,
};
use crate::motion::{
    PresenceAnim, SafeTriangle, SpringConfig, SpringState, ZOOM_EASE_RATE, ZOOM_EPSILON,
    ZoomPanLink, compute_frame_dt,
};
use crate::theme::{ThemePalette, brand_accent, palette_for, with_alpha};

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
    pub has_alpha: bool,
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

    // Zoom & Pan physics (120Hz log-zoom spring + cursor-locked pan + flick inertia + rubber-band edge bounce)
    pub zoom_fit_mode: bool,
    pub zoom_fit_animating: bool,
    /// Stored in logarithmic space (`ln(zoom)`) for perceptually uniform scale curves.
    pub zoom_spring: SpringState,
    pub zoom_pan_link: Option<ZoomPanLink>,
    pub pan_x: SpringState,
    pub pan_y: SpringState,
    pub pan_velocity: (f32, f32),
    pub pan_inertia_active: bool,
    pub pan_samples: VecDeque<(Instant, (f32, f32))>,
    pub last_pan_move_at: Instant,
    pub double_click_tracker: DoubleClickTracker,
    pub canvas_dragging: bool,
    pub pan_drag_engaged: bool,
    pub pan_drag_total_travel: f32,
    pub drag_origin: Option<(f32, f32)>,
    pub drag_pan_start: (f32, f32),
    pub drag_out_dispatched: bool,
    pub pending_drag_out: Option<(PhotoEntry, (f32, f32))>,
    pub slider_dragging: bool,
    pub slider_drag_origin_x: f32,
    pub slider_drag_engaged: bool,
    pub slider_track_bounds: Arc<Mutex<(f32, f32)>>,
    pub viewport_size: (f32, f32),
    pub canvas_size: (f32, f32),
    pub display_scale_factor: f32,
    pub pointer_pos: (f32, f32),

    // Transform micro-animations & virtualized draggable filmstrip state
    pub flip_h_anim: SpringState,
    pub flip_v_anim: SpringState,
    pub rotate_pulse: SpringState,
    pub filmstrip_scroll_x: SpringState,
    pub filmstrip_viewport_bounds: Arc<Mutex<(f32, f32, f32)>>,
    pub filmstrip_scrollbar_bounds: Arc<Mutex<(f32, f32)>>,
    pub filmstrip_dragging: bool,
    pub filmstrip_scrollbar_dragging: bool,
    pub filmstrip_drag_origin: Option<(f32, f32)>,
    pub filmstrip_drag_scroll_start: f32,
    pub filmstrip_drag_intent: FilmstripDragIntent,
    pub filmstrip_drag_entry: Option<PhotoEntry>,
    pub filmstrip_velocity: f32,
    pub filmstrip_inertia_active: bool,
    pub last_filmstrip_move_at: Instant,
    pub filmstrip_hovered_index: Option<usize>,
    pub(crate) filmstrip_thumb_in_flight: HashSet<PathBuf>,
    pub(crate) video_auto_hid_filmstrip: bool,
    pub left_arrow_hover: PresenceAnim,
    pub right_arrow_hover: PresenceAnim,

    // Universal hover tooltips, auto-hiding video HUD, and immersive fullscreen chrome
    pub active_tooltip: Option<(&'static str, &'static str, Option<&'static str>)>,
    pub video_hud_presence: PresenceAnim,
    pub video_hud_hovered: bool,
    pub last_video_activity_at: Instant,
    pub video_hover_ratio: Option<f32>,
    pub video_center_osd: Option<(&'static [u8], Instant)>,
    pub fullscreen_chrome_presence: PresenceAnim,
    pub fullscreen_chrome_hovered: bool,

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
    pub delete_confirm_presence: PresenceAnim,
    pub pending_delete_confirm: Option<file_ops::PendingDeleteConfirm>,
    pub skip_delete_confirm_session: bool,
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
    pub was_animating: bool,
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
            zoom_fit_animating: false,
            zoom_spring: SpringState::new(0.0),
            zoom_pan_link: None,
            pan_x: SpringState::new(0.0),
            pan_y: SpringState::new(0.0),
            pan_velocity: (0.0, 0.0),
            pan_inertia_active: false,
            pan_samples: VecDeque::with_capacity(12),
            last_pan_move_at: Instant::now(),
            double_click_tracker: DoubleClickTracker::new(),
            canvas_dragging: false,
            pan_drag_engaged: false,
            pan_drag_total_travel: 0.0,
            drag_origin: None,
            drag_pan_start: (0.0, 0.0),
            drag_out_dispatched: false,
            pending_drag_out: None,
            slider_dragging: false,
            slider_drag_origin_x: 0.0,
            slider_drag_engaged: false,
            slider_track_bounds: Arc::new(Mutex::new((1078.0, 112.0))),
            viewport_size: (1280.0, 820.0),
            canvas_size: (1280.0, 680.0),
            display_scale_factor: 1.0,
            pointer_pos: (640.0, 340.0),
            flip_h_anim: SpringState::new(1.0),
            flip_v_anim: SpringState::new(1.0),
            rotate_pulse: SpringState::new(1.0),
            filmstrip_scroll_x: SpringState::new(0.0),
            filmstrip_viewport_bounds: Arc::new(Mutex::new((16.0, 680.0, 1200.0))),
            filmstrip_scrollbar_bounds: Arc::new(Mutex::new((30.0, 1160.0))),
            filmstrip_dragging: false,
            filmstrip_scrollbar_dragging: false,
            filmstrip_drag_origin: None,
            filmstrip_drag_scroll_start: 0.0,
            filmstrip_drag_intent: FilmstripDragIntent::Undecided,
            filmstrip_drag_entry: None,
            filmstrip_velocity: 0.0,
            filmstrip_inertia_active: false,
            last_filmstrip_move_at: Instant::now(),
            filmstrip_hovered_index: None,
            filmstrip_thumb_in_flight: HashSet::new(),
            video_auto_hid_filmstrip: false,
            left_arrow_hover: PresenceAnim::closed(),
            right_arrow_hover: PresenceAnim::closed(),
            active_tooltip: None,
            video_hud_presence: PresenceAnim::opened().with_config(SpringConfig::gentle()),
            video_hud_hovered: false,
            last_video_activity_at: Instant::now(),
            video_hover_ratio: None,
            video_center_osd: None,
            fullscreen_chrome_presence: PresenceAnim::closed().with_config(SpringConfig::snappy()),
            fullscreen_chrome_hovered: false,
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
            delete_confirm_presence: PresenceAnim::closed().with_config(SpringConfig::snappy()),
            pending_delete_confirm: None,
            skip_delete_confirm_session: false,
            toast: ToastState::default(),
            first_run_preset: AssocPreset::AllWithRaw,
            editors,
            assoc_statuses: Vec::new(),
            rename_buffer: RenameTextBuffer::default(),
            rename_error: None,
            settings_tab: 0,
            last_frame_time: Instant::now(),
            was_animating: false,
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
            || self.delete_confirm_presence.is_open()
    }

    pub fn set_hover_tooltip(
        &mut self,
        hovered: bool,
        label: &'static str,
        shortcut: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        self.set_hover_tooltip_id(label, hovered, label, shortcut, cx);
    }

    pub fn set_hover_tooltip_id(
        &mut self,
        owner_id: &'static str,
        hovered: bool,
        label: &'static str,
        shortcut: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            self.active_tooltip = Some((owner_id, label, shortcut));
            cx.notify();
        } else if self
            .active_tooltip
            .is_some_and(|(cur_id, _, _)| cur_id == owner_id)
        {
            self.active_tooltip = None;
            cx.notify();
        }
    }

    pub fn note_video_activity(&mut self) {
        self.last_video_activity_at = Instant::now();
        if !self.video_hud_presence.is_open() {
            self.video_hud_presence.open();
        }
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
        // Match the proxy to the actual viewport instead of decoding every photo to a fixed
        // 2.5K surface. A normal 1280px window now uses a 1920px proxy, while large/QHD
        // windows retain the 2560px ceiling. This cuts cold decode, RAM and GPU upload work
        // on laptops without reducing the detail budget on large displays.
        let viewport_edge = self.viewport_size.0.max(self.viewport_size.1).max(1.0);
        ((viewport_edge * 1.5).round() as u32).clamp(1536, 2560)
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
        self.open_submenu_directed(sub, false, cx);
    }

    pub fn open_submenu_directed(
        &mut self,
        sub: ActiveSubmenu,
        flip_left: bool,
        cx: &mut Context<Self>,
    ) {
        if self.active_submenu == sub && self.submenu_presence.is_open() {
            return;
        }
        self.active_submenu = sub;
        self.submenu_presence.snap(false);
        self.submenu_presence.open();
        let (px, py) = self.pointer_pos;
        let dx = if flip_left { -250.0 } else { 250.0 };
        self.submenu_safe_triangle = Some(SafeTriangle::new(
            (px, py),
            (px + dx, (py - 180.0).max(0.0)),
            (px + dx, py + 260.0),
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
                        self.reset_loading_preview();
                        self.pending_nav_since = None;
                        self.last_decode_error = None;
                        if self.zoom_fit_mode && !self.zoom_fit_animating {
                            let fit = self.compute_fit_zoom();
                            self.snap_zoom_to(fit);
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
        self.note_video_activity();
        self.video_player.toggle_play();
        if !self.video_player.is_playing() && (self.focus_peaking || self.clipping_warning) {
            self.refresh_overlay(false, cx);
        }
        cx.notify();
    }

    pub fn toggle_video_playback_with_osd(&mut self, cx: &mut Context<Self>) {
        self.toggle_video_playback(cx);
        let ic = if self.video_player.is_playing() {
            icons::ICON_PLAY
        } else {
            icons::ICON_PAUSE
        };
        self.video_center_osd = Some((ic, Instant::now()));
        cx.notify();
    }

    pub fn seek_video_by(&mut self, delta_ms: i64, cx: &mut Context<Self>) {
        let Some(path) = self.current_video_path() else {
            return;
        };
        if self.video_player.current_path() != Some(path.as_path()) {
            self.video_player.open(path);
        }
        self.note_video_activity();
        self.video_player.seek_by(delta_ms);
        let secs = delta_ms / 1000;
        let msg = if secs > 0 {
            format!("快进 +{secs} 秒")
        } else {
            format!("快退 {secs} 秒")
        };
        self.show_toast(msg, None, cx);
    }

    pub fn toggle_video_mute(&mut self, cx: &mut Context<Self>) {
        if self.current_video_path().is_none() || !self.video_player.has_audio() {
            return;
        }
        self.note_video_activity();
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

        // 3. Slideshow timer (video-aware: never abruptly interrupts an actively playing video!)
        if self.slideshow_running
            && self.state.entries.len() > 1
            && !(self.current_video_path().is_some() && self.video_player.is_playing())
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
        let raw_dt = now
            .saturating_duration_since(self.last_frame_time)
            .as_secs_f32();
        let dt = compute_frame_dt(raw_dt, self.was_animating);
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
        animating |= self.delete_confirm_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.left_arrow_hover.tick_with_reduced_motion(dt, rm);
        animating |= self.right_arrow_hover.tick_with_reduced_motion(dt, rm);
        animating |= self.video_hud_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.fullscreen_chrome_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.toast.tick(dt);

        // Smooth click/wheel/Fit log-zoom, cursor-locked pan coupling, flick inertia & edge bounce
        if rm {
            let zt = self.zoom_spring.target();
            self.zoom_spring.snap_to(zt);
            self.zoom_pan_link = None;
            let pxt = self.pan_x.target();
            let pyt = self.pan_y.target();
            self.pan_x.snap_to(pxt);
            self.pan_y.snap_to(pyt);
            self.flip_h_anim.snap_to(1.0);
            self.flip_v_anim.snap_to(1.0);
            self.rotate_pulse.snap_to(1.0);
            let fst = self.filmstrip_scroll_x.target();
            self.filmstrip_scroll_x.snap_to(fst);
            self.zoom_fit_animating = false;
            self.pan_inertia_active = false;
            self.filmstrip_inertia_active = false;
        } else {
            let zoom_moving = self
                .zoom_spring
                .step_exponential(dt, ZOOM_EASE_RATE, ZOOM_EPSILON);
            animating |= zoom_moving;
            if let Some(link) = self.zoom_pan_link {
                let z = self.zoom_value();
                let disp = self
                    .current_photo
                    .as_ref()
                    .map(|p| self.display_size_for_zoom(p, z))
                    .unwrap_or((1.0, 1.0));
                let (px, py) = crate::interaction::compute_zoom_pan_for_frame(
                    link,
                    z,
                    zoom_moving,
                    disp,
                    self.active_pan_viewport(),
                );
                self.pan_x.snap_to(px);
                self.pan_y.snap_to(py);
                if !zoom_moving {
                    self.zoom_pan_link = None;
                    if self.zoom_fit_animating {
                        self.zoom_fit_animating = false;
                    }
                }
            } else {
                if self.zoom_fit_animating && !zoom_moving {
                    self.zoom_fit_animating = false;
                }
                animating |= self.pan_x.step(dt, SpringConfig::pan_bounce());
                animating |= self.pan_y.step(dt, SpringConfig::pan_bounce());
                animating |= self.step_pan_inertia(dt);
            }
            animating |= self.flip_h_anim.step(dt, SpringConfig::transform());
            animating |= self.flip_v_anim.step(dt, SpringConfig::transform());
            animating |= self.rotate_pulse.step(dt, SpringConfig::transform());
            animating |= self.filmstrip_scroll_x.step(dt, SpringConfig::filmstrip());
            animating |= self.step_filmstrip_inertia(dt);
        }

        // Auto-hide Video HUD after 2.5s of mouse stillness while actively playing
        if self.current_video_path().is_some() {
            let should_auto_hide = self.video_player.is_playing()
                && !self.video_hud_hovered
                && !self.video_player.is_scrubbing()
                && !self.has_blocking_overlay()
                && self.last_video_activity_at.elapsed() >= Duration::from_millis(2500);
            if should_auto_hide && self.video_hud_presence.is_open() {
                self.video_hud_presence.close();
                animating = true;
            } else if !self.video_player.is_playing() && !self.video_hud_presence.is_open() {
                self.video_hud_presence.open();
                animating = true;
            }
        }
        if let Some((_, since)) = self.video_center_osd {
            if since.elapsed() < Duration::from_millis(460) {
                animating = true;
            } else {
                self.video_center_osd = None;
            }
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

        self.was_animating = animating && !self.outbound_drag_active;
        if self.was_animating {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
    }

    pub fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;

        // Safe Delete Confirmation Modal keyboard handling (Enter confirms, Esc cancels)
        if self.delete_confirm_presence.is_open() {
            match key {
                "escape" => {
                    cx.stop_propagation();
                    self.cancel_pending_delete(cx);
                }
                "enter" => {
                    cx.stop_propagation();
                    self.confirm_pending_delete(cx);
                }
                _ => cx.stop_propagation(),
            }
            return;
        }

        // If Rename modal is open, route editing keys cleanly (IME composition flows through EntityInputHandler)
        if self.rename_presence.is_open() {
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
                "a" if ctrl => {
                    cx.stop_propagation();
                    self.rename_buffer.select_all();
                    cx.notify();
                }
                "c" if ctrl => {
                    cx.stop_propagation();
                    let sel = if self.rename_buffer.has_selection() {
                        self.rename_buffer.selected_text().to_owned()
                    } else {
                        self.rename_buffer.text().to_owned()
                    };
                    if let Ok(mut cb) = arboard::Clipboard::new() {
                        let _ = cb.set_text(sel);
                    }
                }
                "x" if ctrl => {
                    cx.stop_propagation();
                    if self.rename_buffer.has_selection() {
                        let sel = self.rename_buffer.selected_text().to_owned();
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(sel);
                        }
                        self.rename_buffer.backspace();
                        self.rename_error = validate_windows_stem(self.rename_buffer.text())
                            .err()
                            .map(|e| e.to_string());
                        cx.notify();
                    }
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
                    self.rename_buffer.move_left_ext(shift);
                    cx.notify();
                }
                "right" => {
                    cx.stop_propagation();
                    self.rename_buffer.move_right_ext(shift);
                    cx.notify();
                }
                "home" => {
                    cx.stop_propagation();
                    self.rename_buffer.move_home_ext(shift);
                    cx.notify();
                }
                "end" => {
                    cx.stop_propagation();
                    self.rename_buffer.move_end_ext(shift);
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

        // Prevent canvas shortcuts from leaking behind ANY open modal or popup menu!
        if should_block_canvas_shortcut_any(
            self.settings_presence.is_open(),
            self.first_run_presence.is_open(),
            self.delete_confirm_presence.is_open(),
            self.menu_presence.is_open(),
            key,
        ) {
            return;
        }

        let is_video = self.current_video_path().is_some();
        let has_photo = self.active_entry().is_some();

        match key {
            "space" if is_video => self.toggle_video_playback_with_osd(cx),
            "up" if is_video => self.seek_video_by(10_000, cx),
            "down" if is_video => self.seek_video_by(-10_000, cx),
            "m" if !ctrl && is_video => self.toggle_video_mute(cx),
            "right" | "pagedown" => self.step_image(1, cx),
            "left" | "pageup" => self.step_image(-1, cx),
            "home" => self.navigate_to(0, false, cx),
            "end" if !self.state.entries.is_empty() => {
                self.navigate_to(self.state.entries.len() - 1, false, cx);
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
            "h" if !ctrl && has_photo && !is_video => {
                self.apply_transform_action(|t| t.toggle_flip_h(), "flip_h", cx);
            }
            "v" if !ctrl && has_photo && !is_video => {
                self.apply_transform_action(|t| t.toggle_flip_v(), "flip_v", cx);
            }
            "r" if has_photo && !is_video => {
                if shift {
                    self.apply_transform_action(|t| t.rotate_ccw(), "rotate", cx);
                } else {
                    self.apply_transform_action(|t| t.rotate_cw(), "rotate", cx);
                }
            }
            "s" if ctrl && has_photo && !is_video => self.save_visible_dialog(cx),
            "0" if has_photo && !is_video => {
                if ctrl {
                    self.apply_transform_action(|t| t.reset(), "reset", cx);
                } else {
                    self.zoom_to_fit(cx);
                }
            }
            "1" if !ctrl && has_photo && !is_video => self.zoom_to_actual(cx),
            "=" | "+" if has_photo && !is_video => self.step_zoom_button(true, cx),
            "-" if has_photo && !is_video => self.step_zoom_button(false, cx),
            "space" | "t" if has_photo && !is_video => self.cycle_active_layer(cx),
            "i" if has_photo => {
                self.inspector_presence.toggle();
                cx.notify();
            }
            "g" if has_photo => {
                self.video_auto_hid_filmstrip = false;
                self.filmstrip_presence.toggle();
                self.config.show_filmstrip = self.filmstrip_presence.is_open();
                self.persist_config();
                if self.filmstrip_presence.is_open() {
                    self.center_filmstrip_on_active(false);
                }
                cx.notify();
            }
            "p" if !ctrl && has_photo && !is_video => self.toggle_focus_peaking(cx),
            "e" if !ctrl && has_photo && !is_video => self.toggle_clipping_warning(cx),
            "c" if ctrl && has_photo && !is_video => self.copy_image_to_clipboard(cx),
            "c" if has_photo && !is_video => self.toggle_compare_2up(cx),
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
            "f2" if has_photo => self.open_rename_modal(cx),
            "f5" if self.state.entries.len() > 1 => {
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
            "delete" if has_photo => self.request_delete_current(cx),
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

    /// Computes and applies the native Win32 two-state hand cursor (Open Palm ✋ / Closed Grab ✊)
    /// modeled directly after Windows 11 Photos, yielding cleanly to GPUI's native pointers over
    /// buttons, menus, modals, sliders, titlebar, statusbar, and resize borders.
    pub fn sync_native_hand_cursor(&self) {
        let mode = if self.has_blocking_overlay() || self.outbound_drag_active {
            HandCursorMode::Default
        } else if (self.canvas_dragging && self.can_pan_current_photo()) || self.filmstrip_dragging
        {
            HandCursorMode::ClosedHand
        } else if self.slider_dragging
            || self.filmstrip_scrollbar_dragging
            || self.video_player.is_scrubbing()
            || self.active_tooltip.is_some()
        {
            HandCursorMode::Default
        } else {
            let (px_x, px_y) = self.pointer_pos;
            let (fs_left, fs_top, fs_w) = *self.filmstrip_viewport_bounds.lock();
            let fs_scrollable = self.filmstrip_presence.is_open()
                && !self.state.entries.is_empty()
                && crate::interaction::filmstrip_max_scroll(self.state.entries.len(), fs_w) > 1.0;
            let in_filmstrip = fs_scrollable
                && px_x >= fs_left
                && px_x <= fs_left + fs_w
                && px_y >= fs_top
                && px_y <= fs_top + crate::interaction::FILMSTRIP_TILE_H + 8.0;

            let top_offset = if self.is_fullscreen && !self.fullscreen_chrome_presence.should_render() {
                0.0
            } else {
                48.0
            };
            let in_canvas = px_x >= 0.0
                && px_x < self.canvas_size.0
                && px_y >= top_offset
                && px_y < top_offset + self.canvas_size.1;

            if in_filmstrip || (in_canvas && self.can_pan_current_photo()) {
                HandCursorMode::OpenHand
            } else {
                HandCursorMode::Default
            }
        };
        apply_hand_cursor_override(mode, self.display_scale_factor);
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
                self.is_fullscreen = false;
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
                self.is_fullscreen = false;
                if !self.config.window_maximized {
                    self.config.window_maximized = true;
                    self.window_bounds_dirty_since = Some(Instant::now());
                }
            }
            gpui::WindowBounds::Fullscreen(_) => {
                self.is_fullscreen = true;
            }
        }
        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width).max(320.0);
        let vp_h = f32::from(vp.height).max(240.0);
        self.viewport_size = (vp_w, vp_h);
        let new_dpi = window.scale_factor().max(1.0);
        if (new_dpi - self.display_scale_factor).abs() > 0.01 {
            self.display_scale_factor = new_dpi;
            if self.zoom_fit_mode && !self.zoom_fit_animating {
                let fit = self.compute_fit_zoom();
                self.snap_zoom_to(fit);
            }
        }
        self.sync_native_hand_cursor();

        let show_chrome = !self.is_fullscreen
            || self.fullscreen_chrome_presence.should_render()
            || self.has_blocking_overlay();
        let top_h = if show_chrome { 48.0 } else { 0.0 };
        let bottom_h = if show_chrome { 42.0 } else { 0.0 };
        let filmstrip_h = if show_chrome && !self.state.entries.is_empty() {
            self.filmstrip_presence.progress() * 94.0
        } else {
            0.0
        };
        let inspector_w = self.inspector_presence.progress() * 326.0;
        self.canvas_size = (
            (vp_w - inspector_w).max(240.0),
            (vp_h - top_h - bottom_h - filmstrip_h).max(200.0),
        );

        let palette = self.palette();
        let modal_overlay_visible = toast_should_render_above_modals(
            self.settings_presence.should_render(),
            self.shortcuts_presence.should_render(),
            self.first_run_presence.should_render(),
            self.rename_presence.should_render() || self.delete_confirm_presence.should_render(),
        );
        let video_controls_visible = self.current_video_path().is_some()
            && self.state.compare.is_none()
            && self.current_photo.is_some()
            && self.video_hud_presence.should_render();
        let bottom_toast_offset = compute_toast_bottom_offset(
            show_chrome && self.filmstrip_presence.should_render() && !self.state.entries.is_empty(),
            filmstrip_h,
            video_controls_visible,
        );

        // Compute optional floating hover tooltip (anchored cleanly without overlapping thumbnails!)
        enum FloatingTip {
            Button {
                label: String,
                shortcut: Option<&'static str>,
            },
            FilmstripTile {
                label: String,
                center_x: f32,
                above_y: f32,
            },
        }
        let floating_tip: Option<FloatingTip> = if !self.has_blocking_overlay()
            && !self.canvas_dragging
            && !self.filmstrip_dragging
            && !self.filmstrip_scrollbar_dragging
            && !self.slider_dragging
        {
            if let Some((_, lbl, sc)) = self.active_tooltip {
                Some(FloatingTip::Button {
                    label: lbl.to_owned(),
                    shortcut: sc,
                })
            } else if let Some(idx) = self.filmstrip_hovered_index
                && self.filmstrip_presence.is_open()
            {
                self.state.entries.get(idx).map(|e| {
                    let (vp_left, vp_top, vp_w_strip) = *self.filmstrip_viewport_bounds.lock();
                    let total = self.state.entries.len();
                    let content_w = crate::interaction::filmstrip_content_width(total);
                    let max_scroll = crate::interaction::filmstrip_max_scroll(total, vp_w_strip);
                    let scrollable = max_scroll > 1.0;
                    let scroll_px = if scrollable {
                        self.filmstrip_scroll_x.value()
                    } else {
                        0.0
                    };
                    let center_off = if scrollable {
                        0.0
                    } else {
                        ((vp_w_strip - content_w) * 0.5).max(0.0)
                    };
                    let tile_center_x = vp_left
                        + center_off
                        + crate::interaction::FILMSTRIP_PAD_X
                        + idx as f32 * crate::interaction::FILMSTRIP_PITCH
                        + crate::interaction::FILMSTRIP_TILE_W * 0.5
                        - scroll_px;
                    FloatingTip::FilmstripTile {
                        label: format!("{}  ·  {} / {}", e.display_name(), idx + 1, total),
                        center_x: tile_center_x,
                        above_y: (vp_top - 36.0).max(56.0),
                    }
                })
            } else {
                None
            }
        } else {
            None
        };

        let root_hand_cursor = self.slider_dragging || self.filmstrip_scrollbar_dragging;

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
            .when(root_hand_cursor, |el| el.cursor_pointer())
            .on_key_down(cx.listener(Self::handle_key_down))
            // Global mouse-move & mouse-up capture for filmstrip drag/scrollbar, zoom slider,
            // video scrub, zoomed pan, edge arrows, immersive fullscreen reveal, and drag-out copy
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                let x = f32::from(ev.position.x);
                let y = f32::from(ev.position.y);
                let moved = (x - this.pointer_pos.0).hypot(y - this.pointer_pos.1);
                this.pointer_pos = (x, y);
                this.sync_native_hand_cursor();

                // Wake auto-hidden Video HUD on purposeful pointer motion
                if this.current_video_path().is_some() && moved > 2.5 {
                    let was_hidden = !this.video_hud_presence.is_open();
                    this.note_video_activity();
                    if was_hidden {
                        cx.notify();
                    }
                }

                // In immersive fullscreen (F11), hovering near top/bottom edge glides chrome in
                if this.is_fullscreen {
                    let near_edge = y < 56.0 || y > this.viewport_size.1 - 64.0;
                    if near_edge != this.fullscreen_chrome_hovered {
                        this.fullscreen_chrome_hovered = near_edge;
                        if near_edge {
                            this.fullscreen_chrome_presence.open();
                        } else {
                            this.fullscreen_chrome_presence.close();
                        }
                        cx.notify();
                    }
                }

                // 1. Filmstrip bottom scrollbar dragging
                if this.filmstrip_scrollbar_dragging {
                    this.apply_filmstrip_scrollbar_scrub(x, cx);
                    return;
                }

                // 2. Virtualized Filmstrip horizontal drag vs vertical drag-up OLE copy separation
                if this.filmstrip_dragging
                    && let Some(origin) = this.filmstrip_drag_origin
                {
                    let (_, strip_top, _) = *this.filmstrip_viewport_bounds.lock();
                    if this.filmstrip_drag_intent == FilmstripDragIntent::Undecided {
                        this.filmstrip_drag_intent =
                            classify_filmstrip_drag(origin, (x, y), strip_top);
                    }
                    match this.filmstrip_drag_intent {
                        FilmstripDragIntent::DragOutFile => {
                            this.filmstrip_dragging = false;
                            this.filmstrip_drag_origin = None;
                            if let Some(entry) = this.filmstrip_drag_entry.take() {
                                this.trigger_drag_out_for_entry(&entry, cx);
                            }
                            return;
                        }
                        FilmstripDragIntent::PanStrip => {
                            this.apply_filmstrip_pan_drag(x, cx);
                            return;
                        }
                        FilmstripDragIntent::Undecided => return,
                    }
                }

                // 3. Floating edge arrows (strictly inside canvas width [0..cw], narrow 9% band,
                //    never stuck open when cursor enters right Inspector drawer or during panning!)
                let top_offset = if this.is_fullscreen && !this.fullscreen_chrome_presence.is_open() {
                    0.0
                } else {
                    48.0
                };
                let in_canvas_y = y > top_offset && y < top_offset + this.canvas_size.1;
                let cw = this.canvas_size.0.max(200.0);
                let edge_band = (cw * 0.09).clamp(48.0, 108.0);
                let allow_arrows = in_canvas_y
                    && x >= 0.0
                    && x < cw
                    && this.state.entries.len() > 1
                    && !this.has_blocking_overlay()
                    && !this.canvas_dragging
                    && !this.slider_dragging
                    && !this.video_player.is_scrubbing();
                let show_left = allow_arrows && x < edge_band;
                let show_right = allow_arrows && x > (cw - edge_band) && x < cw;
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
                    if !this.slider_drag_engaged
                        && crate::interaction::exceeds_slider_drag_threshold(
                            this.slider_drag_origin_x,
                            x,
                        )
                    {
                        this.slider_drag_engaged = true;
                    }
                    if this.slider_drag_engaged {
                        let (left, width) = *this.slider_track_bounds.lock();
                        let target = slider_x_to_zoom(x, left, width);
                        this.set_zoom_target_from_slider_drag(target, cx);
                    }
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

                // Single clean global zoomed-pan handler (1:1 inside bounds + soft edge rubber-band,
                // gated by a 4px dead-zone so double-click hand jitter never shoves the photo)
                if this.canvas_dragging && this.can_pan_current_photo() && !ev.modifiers.alt {
                    this.double_click_tracker.on_mouse_move((x, y));
                    if !this.pan_drag_engaged {
                        if let Some(origin) = this.drag_origin
                            && crate::interaction::exceeds_pan_drag_threshold(origin, (x, y))
                        {
                            this.pan_drag_engaged = true;
                            this.pan_drag_total_travel = 0.0;
                            this.zoom_pan_link = None;
                            this.pan_inertia_active = false;
                            this.pan_samples.clear();
                            let px_now = this.pan_x.value();
                            let py_now = this.pan_y.value();
                            this.pan_x.snap_to(px_now);
                            this.pan_y.snap_to(py_now);
                            this.drag_origin = Some((x, y));
                            this.drag_pan_start = (px_now, py_now);
                            this.pan_velocity = (0.0, 0.0);
                            this.last_pan_move_at = Instant::now();
                            this.pan_samples
                                .push_back((Instant::now(), (px_now, py_now)));
                            this.apply_pan_drag((x, y), cx);
                        }
                    } else {
                        this.apply_pan_drag((x, y), cx);
                    }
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
                    let was_panning = this.canvas_dragging
                        && this.pan_drag_engaged
                        && this.can_pan_current_photo();
                    let was_filmstrip_pan = this.filmstrip_dragging
                        && this.filmstrip_drag_intent == FilmstripDragIntent::PanStrip;
                    this.double_click_tracker.on_mouse_up(Instant::now());
                    this.canvas_dragging = false;
                    this.drag_origin = None;
                    this.pending_drag_out = None;
                    this.slider_dragging = false;
                    this.slider_drag_engaged = false;
                    this.filmstrip_dragging = false;
                    this.filmstrip_scrollbar_dragging = false;
                    this.filmstrip_drag_origin = None;
                    this.filmstrip_drag_entry = None;
                    if was_panning {
                        this.finish_pan_drag(cx);
                    }
                    this.pan_drag_engaged = false;
                    this.pan_drag_total_travel = 0.0;
                    if was_filmstrip_pan {
                        this.finish_filmstrip_drag(cx);
                    }
                    if this.video_player.is_scrubbing() {
                        this.video_player.end_scrub();
                        cx.notify();
                    }
                    this.sync_native_hand_cursor();
                }),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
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
            // 1. Unified 48px frameless Fluent titlebar + toolbar (auto-hides in F11 fullscreen)
            .when(show_chrome, |el| el.child(self.render_titlebar(&palette, cx)))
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
            // 3. Bottom draggable virtualized floating filmstrip dock
            .when(
                show_chrome
                    && self.filmstrip_presence.should_render()
                    && !self.state.entries.is_empty(),
                |el| el.child(self.render_filmstrip(&palette, cx)),
            )
            // 4. Bottom 42px status & zoom control bar (auto-hides in F11 fullscreen)
            .when(show_chrome, |el| el.child(self.render_statusbar(&palette, cx)))
            // 5. Floating animated Toast / OSD capsule (below menus when no modal is open)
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
            // 6. Floating animated dropdown menus, context menu & secondary submenus
            .when(self.menu_presence.should_render(), |el| {
                el.child(self.render_active_menus(&palette, cx))
            })
            // 7. Animated Modals (Settings, Shortcuts, First-Run, Rename, Safe Delete Confirmation)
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
            .when(self.delete_confirm_presence.should_render(), |el| {
                el.child(self.render_delete_confirm_modal(&palette, cx))
            })
            // 8. In-modal Toast feedback (renders ABOVE active modals)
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
            // 9. Universal Hover Tooltip / Filmstrip Thumbnail Filename Preview Pill
            .when_some(floating_tip, |el, tip| {
                let (label, shortcut, anchor_x, top_y) = match tip {
                    FloatingTip::Button { label, shortcut } => {
                        let (px_x, px_y) = self.pointer_pos;
                        let ty = if px_y < 76.0 {
                            (px_y + 22.0).min(vp_h - 36.0)
                        } else {
                            (px_y - 42.0).max(54.0)
                        };
                        (label, shortcut, px_x, ty)
                    }
                    FloatingTip::FilmstripTile {
                        label,
                        center_x,
                        above_y,
                    } => (label, None, center_x, above_y),
                };

                let pill = div()
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(7.0))
                    .bg(with_alpha(palette.surface_elevated, 0.96))
                    .border_1()
                    .border_color(palette.border)
                    .shadow_md()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .whitespace_nowrap()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(palette.text_primary)
                            .child(label),
                    )
                    .when_some(shortcut, |t, sc| {
                        t.child(
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(palette.pill_bg)
                                .text_size(px(10.5))
                                .text_color(palette.text_secondary)
                                .child(sc),
                        )
                    });

                // Exact zero-estimation centering around `anchor_x` using a symmetric flex box,
                // pinning gracefully to left/right viewport margins near screen edges.
                let half_box = 180.0f32;
                let wrapper = if anchor_x < half_box + 12.0 {
                    div().absolute().left(px(12.0)).top(px(top_y)).child(pill)
                } else if anchor_x > vp_w - half_box - 12.0 {
                    div().absolute().right(px(12.0)).top(px(top_y)).child(pill)
                } else {
                    div()
                        .absolute()
                        .left(px(anchor_x - half_box))
                        .top(px(top_y))
                        .w(px(half_box * 2.0))
                        .flex()
                        .justify_center()
                        .child(pill)
                };
                el.child(wrapper)
            })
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

pub const MODAL_TOAST_BOTTOM_OFFSET: f32 = 54.0;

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
