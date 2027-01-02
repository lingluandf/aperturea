//! Root GPUI application entity orchestrating core state, 4-tier cache, 120Hz animations,
//! native Windows drag-out copy, file associations, and all UI views.

pub mod file_ops;
mod navigation;
mod presentation;
mod scan;
pub(crate) mod zoom;

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    Bounds, Context, EntityInputHandler, ExternalPaths, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, RenderImage, UTF16Selection,
    Window, div, px,
};
use image::{Frame, RgbaImage};
use lumaview_adjust::ai_prompt::AI_STYLE_PRESETS;
use lumaview_adjust::ai_protocol::{
    build_openai_ping_request, build_openai_vision_request, parse_and_verify_ai_response,
};
use lumaview_adjust::{
    AdjustmentFingerprint, AutoContext, CancelToken, CustomLutEntry, MasterFilmPreset,
    SemanticFilmMasks, build_ai_adapted_film_params, build_ai_master_presets_with_nima,
    build_ai_natural_retouch_params_with_nima, build_ai_natural_retouch_preserving_film_with_nima,
    downsample_frame_for_drag, find_builtin_film, pick_white_balance_from_srgb,
    recommend_film_stocks, refine_params_with_nima, scan_custom_luts_in_dir,
    slider_to_approx_kelvin,
};
use lumaview_cache::vram::VramWindow;
use lumaview_cache::{CacheEngine, CacheKey, PhotoAnalysis, ResolutionTier};
use lumaview_codec::analyze::{
    HistogramData, build_focus_peaking_overlay, compute_histogram, paint_clipping,
};
use lumaview_codec::{ColorSpaceInfo, DecodeSource, DecodedFrame};
use lumaview_core::config::{
    AiAcceleratorMode, AppConfig, SmartColorEngine, ThemeMode, ai_models_dir, disk_cache_db_path,
    npu_cache_dir, safe_ram_budget_cap_mb_for_total, save_config, total_system_ram_mb,
    user_luts_dir,
};
use lumaview_core::formats::{CameraBrandHint, FormatKind, classify_path};
use lumaview_core::scanner::{ActiveLayer, PhotoEntry};
use lumaview_core::state::{ComparePane, TransformState, ViewerState, validate_windows_stem};
use lumaview_media::{VideoPlayer, VideoPlayerEvent};
use lumaview_platform_win::associations::ExtensionAssocStatus;
use lumaview_platform_win::cursor::{HandCursorMode, apply_hand_cursor_override};
use lumaview_platform_win::display::read_primary_monitor_icc;
use lumaview_platform_win::editors::{ExternalEditor, discover_installed_editors};
use lumaview_platform_win::npu_ort::{
    AiHardwarePreference, ModelPackStatus, NpuRuntimeProbe, download_missing_models,
    download_missing_pro_models, inspect_model_pack, probe_npu_runtime, warmup_npu_pro_models,
};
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
    MotionToken, PresenceAnim, SafeTriangle, SpringConfig, SpringState, TabSlideTransition,
    ZOOM_EASE_RATE, ZOOM_EPSILON, ZoomPanLink, compute_frame_dt,
};
use crate::settings::ConfigPersistenceState;
use crate::tasks::adjustment_tasks::{
    AdjustmentTaskStamp, DenoiseCacheKey, PreviewScheduleStats,
};
use crate::tasks::video_tasks::{should_auto_hide_video_hud, should_keep_video_hud_open};
use crate::theme::{ThemePalette, brand_accent, palette_for, with_alpha};
use crate::ui_state::{
    EscapeAction, OverlayTransitionCoordinator, SettingsTab, SettingsUndoAction, UiSnapshot,
    resolve_escape_action,
};

fn compact_tool_list<T: AsRef<str>>(tools: &[T]) -> String {
    if tools.is_empty() {
        return "基础参数".to_owned();
    }
    let shown = tools
        .iter()
        .take(4)
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join("·");
    if tools.len() > 4 {
        format!("{shown}·+{}项", tools.len() - 4)
    } else {
        shown
    }
}

fn compact_adjustment_toast(summary: &str) -> String {
    let mut chars = summary.chars();
    let short = chars.by_ref().take(48).collect::<String>();
    if chars.next().is_some() {
        format!("{short}…")
    } else {
        short
    }
}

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
    GallerySortMenu,
    GalleryContextMenu,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveTextInput {
    None,
    AiBaseUrl,
    AiApiKey,
    AiModel,
    AiStyleHint,
    AdjustAiPrompt,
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

pub(crate) struct PendingFullAdjustment {
    pub viewer_generation: u64,
    pub path: PathBuf,
    pub request: crate::adjustment::AdjustmentRequest,
    pub show_toast: bool,
}

pub struct LumaViewApp {
    pub adjustment: crate::adjustment::AdjustmentController,
    pub adjust_presence: PresenceAnim,
    pub adjust_slider_dragging: Option<crate::adjustment::AdjustmentAction>,
    pub adjust_slider_bounds:
        Arc<parking_lot::Mutex<HashMap<crate::adjustment::AdjustmentAction, (f32, f32)>>>,
    pub curve_canvas_bounds: Arc<parking_lot::Mutex<(f32, f32, f32, f32)>>,
    pub curve_point_dragging: Option<usize>,
    pub(crate) adjust_drag_proxy: Option<(
        u64,
        PathBuf,
        lumaview_core::scanner::FileVersion,
        TransformState,
        u8,
        Arc<DecodedFrame>,
    )>,
    pub(crate) adjust_preview_in_flight: bool,
    pub(crate) adjust_preview_started_at: Option<Instant>,
    pub(crate) adjust_preview_dirty: Option<bool>,
    pub(crate) last_drag_hist_at: Option<Instant>,
    pub(crate) preview_perf_stats: PreviewScheduleStats,
    pub(crate) full_res_debounce_at: Option<Instant>,
    pub live_histogram: Option<Arc<HistogramData>>,
    pub(crate) live_hist_seq: u64,
    pub(crate) live_hist_in_flight: bool,
    pub(crate) live_hist_pending: Option<Arc<DecodedFrame>>,
    pub active_text_input: ActiveTextInput,
    pub ai_url_buf: RenameTextBuffer,
    pub ai_key_buf: RenameTextBuffer,
    pub ai_model_buf: RenameTextBuffer,
    pub ai_style_buf: RenameTextBuffer,
    pub adjust_prompt_buf: RenameTextBuffer,
    pub ai_key_revealed: bool,
    pub ai_conn_testing: bool,
    pub ai_conn_status: Option<(bool, String)>,
    pub(crate) film_semantic_masks: Option<(u64, PathBuf, Arc<SemanticFilmMasks>)>,
    pub master_film_presets: Vec<MasterFilmPreset>,
    pub master_film_thumbnails: Option<(u64, PathBuf, HashMap<String, Arc<RenderImage>>)>,
    pub film_analysis_in_flight: bool,
    pub film_thumbnails: Option<(u64, PathBuf, HashMap<String, Arc<RenderImage>>)>,
    pub custom_luts: Vec<CustomLutEntry>,
    pub npu_probe: NpuRuntimeProbe,
    pub model_pack_status: ModelPackStatus,
    pub model_download_in_flight: bool,
    pub pro_model_download_in_flight: bool,
    pub model_download_status: Option<String>,
    pub(crate) denoised_preview_cache: Option<(DenoiseCacheKey, Arc<DecodedFrame>)>,
    pub(crate) denoise_in_flight: Option<(CancelToken, Arc<AtomicUsize>, usize)>,
    pub denoise_status: Option<String>,
    pub(crate) retinex_on_demand_in_flight: bool,
    pub retinex_status: Option<String>,
    pub focus_handle: FocusHandle,
    pub config: AppConfig,
    pub state: ViewerState,
    pub gallery: crate::views::gallery::GalleryState,
    pub current_dir: Option<PathBuf>,
    scan: scan::ScanState,
    pub cache: Arc<CacheEngine>,
    vram: VramWindow<presentation::Texture>,
    pub retired_images: TextureRetirementQueue<RenderImage>,
    pub thumb_images: BoundedThumbAtlas<RenderImage>,
    pub current_photo: Option<RenderedPhoto>,
    pub(crate) pending_full_adjustment: Option<PendingFullAdjustment>,
    full_res_frame: Option<Arc<DecodedFrame>>,
    pub(crate) full_res_source_frame: Option<(u64, PathBuf, Arc<DecodedFrame>)>,
    pub(crate) full_res_adjusted_fp: Option<AdjustmentFingerprint>,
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

    // Async clipboard, standalone-RAW drag export & rate-limited save-copy channels
    pub clipboard_tx: mpsc::Sender<Result<(), String>>,
    pub clipboard_rx: mpsc::Receiver<Result<(), String>>,
    pub drag_export_cache: Arc<Mutex<HashMap<PathBuf, PathBuf>>>,
    pub drag_export_in_flight: Arc<Mutex<HashSet<PathBuf>>>,
    pub drag_export_tx: mpsc::Sender<(PathBuf, Result<PathBuf, String>)>,
    pub drag_export_rx: mpsc::Receiver<(PathBuf, Result<PathBuf, String>)>,
    pub export_limiter: crate::app::file_ops::ExportRateLimiter,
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
    pub canvas_origin: (f32, f32),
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
    pub(crate) adjust_auto_hid_filmstrip: bool,
    pub left_arrow_hover: PresenceAnim,
    pub right_arrow_hover: PresenceAnim,

    // Universal hover tooltips, auto-hiding video HUD, and immersive fullscreen chrome
    pub active_tooltip: Option<(&'static str, &'static str, Option<&'static str>)>,
    pub video_hud_presence: PresenceAnim,
    pub video_hud_hovered: bool,
    pub last_video_activity_at: Instant,
    pub video_hover_ratio: Option<f32>,
    pub video_center_osd: Option<(&'static [u8], Instant)>,
    pub video_click_pending: bool,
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
    pub pending_settings_undo: Option<SettingsUndoAction>,

    // First-run & settings data
    pub first_run_preset: AssocPreset,
    pub editors: Vec<ExternalEditor>,
    pub assoc_statuses: Vec<ExtensionAssocStatus>,
    pub rename_buffer: RenameTextBuffer,
    pub rename_error: Option<String>,
    pub settings_tab: SettingsTab,
    pub settings_tab_anim: TabSlideTransition,
    pub settings_tab_bounds: Arc<Mutex<[(f32, f32); 5]>>,
    pub settings_tab_bar_left: Arc<Mutex<f32>>,
    pub(crate) config_persistence: ConfigPersistenceState,
    pub(crate) clear_cache_confirm_until: Option<Instant>,
    pub update_guard: crate::tasks::update_tasks::UpdateTaskGuard,
    pub pending_update_release: Option<lumaview_platform_win::update::LatestRelease>,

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
    pub fn current_relaunch_path(&self) -> Option<PathBuf> {
        if !self.is_gallery_mode()
            && let Some(entry) = self.active_entry()
        {
            return Some(entry.path_for_layer(self.state.active_layer).to_path_buf());
        }
        self.current_dir.clone()
    }

    pub fn trigger_manual_update_check(&mut self, cx: &mut Context<Self>) {
        use crate::tasks::update_tasks::UpdateTaskState;

        if let UpdateTaskState::Checking { .. } = self.update_guard.state() {
            self.show_toast("正在检查更新，请稍候…", None, cx);
            return;
        }
        if let Some(release) = self.pending_update_release.clone()
            && crate::update_center::is_available(env!("CARGO_PKG_VERSION"), &release.tag)
        {
            let theme = self.config.theme;
            let relaunch = self.current_relaunch_path();
            cx.spawn(async move |_this, cx| {
                cx.update(|cx| {
                    crate::update_center::open_update_dialog(release, theme, relaunch, cx);
                });
            })
            .detach();
            return;
        }

        let req_id = self.update_guard.begin_check();
        self.show_toast("正在检查 GitHub 最新版本…", None, cx);
        cx.notify();

        let job = cx.background_spawn(async move { crate::update_center::check_latest_release() });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let mut open_payload = None;
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(release) => {
                        if crate::update_center::is_available(
                            env!("CARGO_PKG_VERSION"),
                            &release.tag,
                        ) {
                            let tag = release.tag.clone();
                            app.update_guard.finish_check(req_id, Some(tag.clone()));
                            app.pending_update_release = Some(release.clone());
                            app.show_toast(
                                format!("发现 Aperturea {tag} 更新，正在打开更新中心"),
                                Some(app.palette().accent),
                                cx,
                            );
                            open_payload =
                                Some((release, app.config.theme, app.current_relaunch_path()));
                        } else {
                            app.update_guard.finish_check(req_id, None);
                            app.pending_update_release = None;
                            app.show_toast(
                                format!("当前已是最新版本 v{}", env!("CARGO_PKG_VERSION")),
                                Some(app.palette().accent),
                                cx,
                            );
                        }
                    }
                    Err(err) => {
                        app.update_guard.fail(req_id, err.clone());
                        app.show_toast(format!("检查更新失败：{err}"), None, cx);
                    }
                }
                cx.notify();
            });
            if let Some((release, theme, relaunch)) = open_payload {
                cx.update(|cx| {
                    crate::update_center::open_update_dialog(release, theme, relaunch, cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn ai_hw_pref(&self) -> AiHardwarePreference {
        match self.config.effective_ai_accelerator() {
            AiAcceleratorMode::Auto => AiHardwarePreference::Auto,
            AiAcceleratorMode::PreferNpu => AiHardwarePreference::PreferNpu,
            AiAcceleratorMode::PreferGpu => AiHardwarePreference::PreferGpu,
            AiAcceleratorMode::CpuOnly => AiHardwarePreference::CpuOnly,
        }
    }

    pub fn toggle_inspector_drawer(&mut self, cx: &mut Context<Self>) {
        if self.active_entry().is_none() {
            return;
        }
        self.active_tooltip = None;
        if self.inspector_presence.is_open() {
            self.close_inspector_drawer(cx);
        } else {
            if self.adjust_presence.is_open() {
                self.close_adjust_drawer(cx);
            }
            self.close_menus(cx);
            self.inspector_presence.open();
            cx.notify();
        }
    }

    pub fn close_inspector_drawer(&mut self, cx: &mut Context<Self>) {
        if self.inspector_presence.is_open() {
            self.inspector_presence.close();
            cx.notify();
        }
    }

    pub fn toggle_adjust_drawer(&mut self, cx: &mut Context<Self>) {
        if self.current_video_path().is_some() {
            self.show_toast("视频暂不支持图片调色", None, cx);
            return;
        }
        if self.active_entry().is_none() {
            return;
        }
        self.active_tooltip = None;
        if self.adjust_presence.is_open() {
            self.close_adjust_drawer(cx);
        } else {
            self.inspector_presence.close();
            self.close_menus(cx);
            // Focus Mode: auto-collapse bottom browse filmstrip to maximize canvas & edit height!
            if self.filmstrip_presence.is_open() {
                self.filmstrip_presence.close();
                self.adjust_auto_hid_filmstrip = true;
            }
            self.adjust_presence.open();
            self.adjustment.set_open(true);
            self.refresh_film_gallery_for_current_photo(cx);
            cx.notify();
        }
    }

    pub fn close_adjust_drawer(&mut self, cx: &mut Context<Self>) {
        let was_comparing = self.adjustment.is_comparing_original();
        if self.adjust_presence.is_open() {
            self.adjust_presence.close();
        }
        self.adjustment.set_open(false);
        self.adjust_slider_dragging = None;
        self.curve_point_dragging = None;
        if self.active_text_input == ActiveTextInput::AdjustAiPrompt {
            self.active_text_input = ActiveTextInput::None;
        }
        // Restore browse filmstrip cleanly if we auto-hid it when entering color editing!
        if self.adjust_auto_hid_filmstrip {
            self.adjust_auto_hid_filmstrip = false;
            if self.config.show_filmstrip && self.current_video_path().is_none() {
                self.filmstrip_presence.open();
                self.center_filmstrip_on_active(false);
            }
        }
        // If user closed the drawer while holding Compare Original, immediately restore the graded frame
        // so canvas and live histogram stay in sync with active edits.
        if was_comparing && !self.adjustment.params().is_identity() {
            self.schedule_live_adjustment_preview(false, cx);
        }
        cx.notify();
    }

    /// Recomputes live RGB+Luma histogram asynchronously from the actual rendered frame
    /// so both the Adjust drawer and Info drawer stay 100% locked in sync with live edits.
    pub(crate) fn refresh_live_histogram(
        &mut self,
        frame: Arc<DecodedFrame>,
        cx: &mut Context<Self>,
    ) {
        if self.live_hist_in_flight {
            self.live_hist_pending = Some(frame);
            return;
        }
        self.live_hist_seq = self.live_hist_seq.wrapping_add(1);
        let seq = self.live_hist_seq;
        let viewer_gen = self.state.generation;
        self.live_hist_in_flight = true;
        let job = cx.background_spawn(async move { Arc::new(compute_histogram(&frame)) });
        cx.spawn(async move |this, cx| {
            let hist = job.await;
            let _ = this.update(cx, |app, cx| {
                app.live_hist_in_flight = false;
                if app.live_hist_seq == seq && app.state.generation == viewer_gen {
                    app.live_histogram = Some(hist);
                    cx.notify();
                }
                if let Some(next) = app.live_hist_pending.take() {
                    app.refresh_live_histogram(next, cx);
                }
            });
        })
        .detach();
    }

    /// Swaps the current canvas display frame immediately without flickering,
    /// retiring the previous GPU texture safely into `self.retired_images`.
    pub(crate) fn swap_current_display_frame(
        &mut self,
        path: &std::path::Path,
        next_frame: Arc<DecodedFrame>,
        cx: &mut Context<Self>,
    ) {
        self.swap_current_display_frame_with_mode(path, next_frame, false, cx);
    }

    pub(crate) fn swap_current_display_frame_with_mode(
        &mut self,
        path: &std::path::Path,
        next_frame: Arc<DecodedFrame>,
        interactive_drag: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(photo) = self.current_photo.as_mut() else {
            return;
        };
        if photo.path != path {
            return;
        }
        photo.display_frame = Arc::clone(&next_frame);
        let next_image = frame_to_render_image(&photo.display_frame);
        let old_image = std::mem::replace(&mut photo.render_image, next_image);
        self.retired_images.retire(old_image);
        if interactive_drag {
            // Throttle live histogram during 120Hz slider scrubbing (~15Hz) so CPU stays dedicated to preview frames!
            let allow_hist = self
                .last_drag_hist_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(65));
            if allow_hist {
                self.last_drag_hist_at = Some(Instant::now());
                self.refresh_live_histogram(next_frame, cx);
            }
        } else {
            self.last_drag_hist_at = None;
            self.refresh_overlay(false, cx);
            self.refresh_live_histogram(next_frame, cx);
        }
        cx.notify();
    }

    /// Toggles before/after original view inside the adjust drawer without losing slider values.
    pub fn toggle_adjust_compare_original(&mut self, cx: &mut Context<Self>) {
        if self.adjustment.params().is_identity() && !self.adjustment.is_comparing_original() {
            return;
        }
        self.toast.dismiss();
        let next = !self.adjustment.is_comparing_original();
        self.adjustment.set_comparing_original(next);
        if next {
            if let Some(photo) = self.current_photo.as_ref() {
                let path = photo.path.clone();
                let orig = if photo.transform.is_identity() {
                    Arc::clone(&photo.raw_frame)
                } else {
                    Arc::new(lumaview_codec::transform::apply_transform_bgra(
                        &photo.raw_frame,
                        photo.transform,
                    ))
                };
                self.swap_current_display_frame(&path, orig, cx);
            }
        } else {
            self.schedule_live_adjustment_preview(false, cx);
        }
    }

    /// Single-in-flight coalesced live preview:
    /// - During active slider/curve dragging (`interactive_drag = true`), renders on a cached
    ///   <=1280px proxy (~1.5–6ms) so scrubbing stays silky-smooth at 60–120fps.
    /// - On release / click / smart grading (`interactive_drag = false`), renders crisp 2560px
    ///   immediately and NEVER gets cancelled by background full-res upgrades.
    pub fn schedule_live_adjustment_preview(
        &mut self,
        interactive_drag: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        if self.current_video_path().is_some() {
            return;
        }
        self.preview_perf_stats.record_event();
        if self.adjust_preview_in_flight {
            // Coalesce rapid pointer moves: preserve non-drag crisp upgrade over drag proxy.
            let merged = match self.adjust_preview_dirty {
                Some(false) => false,
                _ => interactive_drag,
            };
            self.adjust_preview_dirty = Some(merged);
            self.preview_perf_stats.record_coalesced();
            // Preempt slow in-flight drag frames (>18ms) so heavy ops never stall rapid scrubbing!
            if self
                .adjust_preview_started_at
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(18))
                && self.adjustment.cancel_preview_if_running()
            {
                self.preview_perf_stats.record_cancelled();
            }
            // ALWAYS repaint immediately so slider thumb & readout stay locked 1:1 to cursor!
            cx.notify();
            return;
        }

        let viewer_generation = self.state.generation;
        let path = photo.path.clone();
        let file_version = self
            .active_entry()
            .map(|e| e.version_for_layer(self.state.active_layer))
            .unwrap_or(lumaview_core::scanner::FileVersion {
                size_bytes: 0,
                mtime_secs: 0,
            });
        let transform = photo.transform;
        let request = self.adjustment.begin_preview();
        let adj_seq = request.generation;
        let task_stamp = AdjustmentTaskStamp::new(
            path.clone(),
            file_version,
            request.params().fingerprint(),
            viewer_generation,
            lumaview_adjust::RenderQuality::Preview,
        );

        let display_source = self.effective_display_source(photo, request.params());

        if request.params().is_identity() {
            self.adjust_preview_in_flight = false;
            self.adjust_preview_started_at = None;
            self.adjust_preview_dirty = None;
            self.swap_current_display_frame_with_mode(&path, display_source, interactive_drag, cx);
            return;
        }

        // Reuse cached <=1280px drag proxy EVEN when AI Denoise is active (keyed by denoise bucket + file version!)
        let denoise_bucket = if request.params().has_ai_denoise() {
            request.params().ai_denoise.round().clamp(0.0, 100.0) as u8
        } else {
            0
        };
        let render_source = if interactive_drag {
            let cached = self
                .adjust_drag_proxy
                .as_ref()
                .filter(|(g, p, v, t, db, _)| {
                    *g == viewer_generation
                        && p == &path
                        && *v == file_version
                        && *t == transform
                        && *db == denoise_bucket
                })
                .map(|(_, _, _, _, _, f)| Arc::clone(f));
            if let Some(proxy) = cached {
                proxy
            } else {
                let proxy = Arc::new(downsample_frame_for_drag(&display_source, 1280));
                self.adjust_drag_proxy = Some((
                    viewer_generation,
                    path.clone(),
                    file_version,
                    transform,
                    denoise_bucket,
                    Arc::clone(&proxy),
                ));
                proxy
            }
        } else {
            display_source
        };

        self.adjust_preview_in_flight = true;
        self.adjust_preview_started_at = Some(Instant::now());
        self.adjust_preview_dirty = None;
        cx.notify();

        let job = cx.background_spawn(async move {
            let t0 = Instant::now();
            let preview = Arc::new(request.render(&render_source).ok()?);
            let elapsed_ms = t0.elapsed().as_millis().min(u32::MAX as u128) as u32;
            Some((task_stamp, adj_seq, interactive_drag, elapsed_ms, preview))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |app, cx| {
                app.adjust_preview_in_flight = false;
                app.adjust_preview_started_at = None;
                if let Some((stamp, seq, was_drag, elapsed_ms, preview)) = result {
                    let live_version = app
                        .active_entry()
                        .map(|e| e.version_for_layer(app.state.active_layer));
                    let accepted = if was_drag {
                        // During active scrubbing, accept latest preview seq as long as photo/version/gen match
                        // so continuous 120Hz drags render every completed frame without freezing!
                        app.adjustment.accepts_preview(seq)
                            && stamp.matches_live_for_drag(
                                app.state.current_path(),
                                live_version,
                                app.state.generation,
                            )
                    } else {
                        // Settled / release frame requires exact fingerprint match!
                        app.adjustment.accepts_preview(seq)
                            && stamp.matches_live(
                                app.state.current_path(),
                                live_version,
                                app.adjustment.params().fingerprint(),
                                app.state.generation,
                            )
                    };
                    if accepted && !app.adjustment.is_comparing_original() {
                        app.preview_perf_stats.record_completed(elapsed_ms);
                        app.swap_current_display_frame_with_mode(
                            &stamp.path,
                            preview,
                            was_drag,
                            cx,
                        );
                    } else {
                        app.preview_perf_stats.record_dropped_stale();
                    }
                }
                if let Some(next_drag) = app.adjust_preview_dirty.take() {
                    app.schedule_live_adjustment_preview(next_drag, cx);
                }
            });
        })
        .detach();
    }

    /// Immediately persists non-destructive parameters to `redb` and schedules a debounced
    /// background full-resolution render (450ms after editing settles) without cancelling live preview.
    pub fn schedule_debounced_full_res(&mut self) {
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        if self.current_video_path().is_some() {
            return;
        }
        let path = photo.path.clone();
        let params = self.adjustment.params().clone();
        if let Some(entry) = self.active_entry() {
            let version = entry.version_for_layer(self.state.active_layer);
            let _ = self.cache.put_adjustment_params(
                &path,
                version.size_bytes,
                version.mtime_secs,
                &params,
            );
        }
        self.pending_full_adjustment = None;
        self.adjustment.cancel_full();
        self.full_res_debounce_at = Some(Instant::now() + Duration::from_millis(450));
    }

    /// Persists current adjustment parameters to `redb` and starts a background
    /// full-resolution render (`RenderQuality::Full`). NEVER cancels an in-flight live preview!
    pub fn apply_adjustment_preview(&mut self, cx: &mut Context<Self>) {
        self.apply_adjustment_full_background(true, cx);
    }

    pub fn apply_adjustment_full_background(
        &mut self,
        show_toast: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        if self.current_video_path().is_some() {
            return;
        }
        self.full_res_debounce_at = None;
        let viewer_generation = self.state.generation;
        let path = photo.path.clone();
        // Only exit Compare Original on explicit user Apply actions, NOT on background full-res debounce!
        if show_toast {
            self.adjustment.set_comparing_original(false);
        }
        let request = self.adjustment.begin_full();
        let is_identity = request.params().is_identity();

        if let Some(entry) = self.active_entry() {
            let version = entry.version_for_layer(self.state.active_layer);
            let _ = self.cache.put_adjustment_params(
                &path,
                version.size_bytes,
                version.mtime_secs,
                request.params(),
            );
        }

        // Fast-path reset to original without waiting for full-res decode
        if is_identity {
            self.pending_full_adjustment = None;
            self.adjustment.set_rendering_full(false);
            let orig_display = if photo.transform.is_identity() {
                Arc::clone(&photo.raw_frame)
            } else {
                Arc::new(lumaview_codec::transform::apply_transform_bgra(
                    &photo.raw_frame,
                    photo.transform,
                ))
            };
            if let Some((src_gen, src_path, src_full)) = self.full_res_source_frame.as_ref()
                && *src_gen == viewer_generation
                && src_path == &path
            {
                self.full_res_frame = Some(Arc::clone(src_full));
                self.full_res_adjusted_fp = Some(AdjustmentFingerprint::IDENTITY);
                self.retire_zoom_tiles();
            }
            self.swap_current_display_frame(&path, orig_display, cx);
            if show_toast {
                self.show_toast("已还原原图", None, cx);
            }
            return;
        }

        // Reuse already-loaded full-resolution source frame when it matches this exact view
        let full = self
            .full_res_source_frame
            .as_ref()
            .filter(|(g, p, _)| *g == viewer_generation && p == &path)
            .map(|(_, _, f)| Arc::clone(f));
        if let Some(full) = full {
            self.spawn_full_adjustment_render(
                viewer_generation,
                path,
                request,
                full,
                show_toast,
                cx,
            );
            return;
        }

        // When viewing fit-to-window (not zoomed into 1:1 tiles), run full-precision
        // `RenderQuality::Full` directly on the 2560px display source instead of triggering
        // a 180MB 45MP decode that `zoom_fit_mode` cannot accept; 1:1 zoom & Copy Export
        // still decode and render the true full-resolution frame automatically!
        if self.zoom_fit_mode {
            self.spawn_display_full_quality_render(
                viewer_generation,
                path,
                request,
                show_toast,
                cx,
            );
            return;
        }

        // Zoomed-in 1:1 path: request full-resolution decode asynchronously
        let Some(entry) = self.active_entry() else {
            self.pending_full_adjustment = None;
            return;
        };
        if entry.is_video() {
            self.pending_full_adjustment = None;
            return;
        }
        let version = entry.version_for_layer(self.state.active_layer);
        self.adjustment.set_rendering_full(true);
        self.pending_full_adjustment = Some(PendingFullAdjustment {
            viewer_generation,
            path: path.clone(),
            request,
            show_toast,
        });
        self.full_res_requested_for = Some((viewer_generation, path.clone()));
        self.cache.request_layer(
            self.state.current_index,
            viewer_generation,
            path,
            version.mtime_secs,
            version.size_bytes,
            0,
            self.state.active_layer == ActiveLayer::RawTrueSensor,
        );
        cx.notify();
    }

    pub(crate) fn spawn_display_full_quality_render(
        &mut self,
        viewer_generation: u64,
        path: PathBuf,
        request: crate::adjustment::AdjustmentRequest,
        show_toast: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        self.adjustment.set_rendering_full(true);
        let adj_seq = request.generation;
        let fingerprint = request.params().fingerprint();
        let display_source = self.effective_display_source(photo, request.params());
        let job = cx.background_spawn(async move {
            let preview = Arc::new(request.render_full(&display_source).ok()?);
            Some((viewer_generation, adj_seq, path, fingerprint, preview))
        });
        cx.spawn(async move |this, cx| {
            let Some((v_gen, seq, path, fingerprint, preview)) = job.await else {
                let _ = this.update(cx, |app, cx| {
                    if app.adjustment.accepts_full(adj_seq) {
                        app.adjustment.set_rendering_full(false);
                        cx.notify();
                    }
                });
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if !app.adjustment.accepts_full(seq)
                    || app.state.generation != v_gen
                    || app.state.current_path() != Some(path.as_path())
                {
                    return;
                }
                if !fingerprint.is_identity()
                    && let Some(entry) = app.active_entry()
                {
                    let version = entry.version_for_layer(app.state.active_layer);
                    let is_true_raw = app.state.active_layer == ActiveLayer::RawTrueSensor;
                    app.cache.put_adjusted_frame(
                        CacheKey::new(
                            path.clone(),
                            version.mtime_secs,
                            version.size_bytes,
                            ResolutionTier::from_edge(preview.width.max(preview.height)),
                            is_true_raw,
                        )
                        .with_adjustment(fingerprint),
                        Arc::clone(&preview),
                    );
                }
                app.pending_full_adjustment = None;
                app.adjustment.set_rendering_full(false);
                if !app.adjustment.is_comparing_original() {
                    app.swap_current_display_frame(&path, preview, cx);
                } else {
                    cx.notify();
                }
                if show_toast {
                    app.show_toast("已应用精修调色", Some(app.palette().accent), cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn spawn_full_adjustment_render(
        &mut self,
        viewer_generation: u64,
        path: PathBuf,
        request: crate::adjustment::AdjustmentRequest,
        full_source: Arc<DecodedFrame>,
        show_toast: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        self.adjustment.set_rendering_full(true);
        let adj_seq = request.generation;
        let fingerprint = request.params().fingerprint();
        let display_source = self.effective_display_source(photo, request.params());
        let job = cx.background_spawn(async move {
            let full = Arc::new(request.render_full(&full_source).ok()?);
            let preview = Arc::new(request.render_full(&display_source).ok()?);
            Some((viewer_generation, adj_seq, path, fingerprint, full, preview))
        });
        cx.spawn(async move |this, cx| {
            let Some((v_gen, seq, path, fingerprint, full, preview)) = job.await else {
                let _ = this.update(cx, |app, cx| {
                    if app.adjustment.accepts_full(adj_seq) {
                        app.adjustment.set_rendering_full(false);
                        cx.notify();
                    }
                });
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if !app.adjustment.accepts_full(seq)
                    || app.state.generation != v_gen
                    || app.state.current_path() != Some(path.as_path())
                {
                    return;
                }
                if !fingerprint.is_identity()
                    && let Some(entry) = app.active_entry()
                {
                    let version = entry.version_for_layer(app.state.active_layer);
                    let is_true_raw = app.state.active_layer == ActiveLayer::RawTrueSensor;
                    app.cache.put_adjusted_frame(
                        CacheKey::new(
                            path.clone(),
                            version.mtime_secs,
                            version.size_bytes,
                            ResolutionTier::FullRes,
                            is_true_raw,
                        )
                        .with_adjustment(fingerprint),
                        Arc::clone(&full),
                    );
                    app.cache.put_adjusted_frame(
                        CacheKey::new(
                            path.clone(),
                            version.mtime_secs,
                            version.size_bytes,
                            ResolutionTier::from_edge(preview.width.max(preview.height)),
                            is_true_raw,
                        )
                        .with_adjustment(fingerprint),
                        Arc::clone(&preview),
                    );
                }
                // Keep full_res_requested_for intact so render_zoom_tiles retains the full frame!
                app.full_res_requested_for = Some((v_gen, path.clone()));
                app.full_res_frame = Some(full);
                app.full_res_adjusted_fp = Some(fingerprint);
                app.retire_zoom_tiles();
                app.pending_full_adjustment = None;
                app.adjustment.set_rendering_full(false);
                if !app.adjustment.is_comparing_original() {
                    app.swap_current_display_frame(&path, preview, cx);
                } else {
                    cx.notify();
                }
                if show_toast {
                    app.show_toast(
                        "已应用全分辨率调色",
                        Some(app.palette().accent),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub fn undo_adjustment(&mut self, cx: &mut Context<Self>) {
        if self.adjustment.undo() {
            self.schedule_live_adjustment_preview(false, cx);
            self.schedule_debounced_full_res();
            cx.notify();
        }
    }

    pub fn redo_adjustment(&mut self, cx: &mut Context<Self>) {
        if self.adjustment.redo() {
            self.schedule_live_adjustment_preview(false, cx);
            self.schedule_debounced_full_res();
            cx.notify();
        }
    }

    /// Unified Dual-Track Smart Color Grading:
    /// - Route 2 (`LocalAdaptiveLut`): offline <12ms 5-basis Image-Adaptive 3D LUT + white-box params
    /// - Route 3 (`CloudVisionLlm`): OpenAI-compatible Vision LLM + hand-holding System Prompt + CandidateVerifier
    pub fn auto_adjust_current(&mut self, cx: &mut Context<Self>) {
        self.run_smart_color_current(cx);
    }

    /// Path 1: Standalone Filter-Free Natural AI Retouch (`单独自然精修`):
    /// Clears film layer while preserving user's spatial bokeh / AI denoise, and saves cleanly.
    pub fn run_natural_ai_retouch(&mut self, cx: &mut Context<Self>) {
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        if self.current_video_path().is_some() || self.adjustment.ai_in_flight {
            return;
        }
        let viewer_gen = self.state.generation;
        let path = photo.path.clone();
        let source = Arc::clone(&photo.raw_frame);
        let is_raw_source = matches!(
            photo.raw_frame.source,
            DecodeSource::RawFullSensor | DecodeSource::RawEmbeddedJpg
        );
        let keep_blur = self.adjustment.params().depth_blur;
        let keep_focus = self.adjustment.params().depth_focus;
        let keep_denoise = self.adjustment.params().ai_denoise;
        self.adjustment.ai_in_flight = true;
        let models_dir = ai_models_dir();
        let cache_dir = npu_cache_dir();
        let hw_pref = self.ai_hw_pref();
        let existing_masks = self
            .film_semantic_masks
            .as_ref()
            .filter(|(g, p, _)| *g == viewer_gen && p == &path)
            .map(|(_, _, m)| Arc::clone(m));
        cx.notify();
        let job = cx.background_spawn(async move {
            let ctx = AutoContext {
                is_raw_source,
                ..Default::default()
            };
            let masks = existing_masks.unwrap_or_else(|| {
                Arc::new(crate::film_bridge::run_local_semantic_analysis(
                    &source,
                    &models_dir,
                    &cache_dir,
                    hw_pref,
                ))
            });
            let eval_nima = |batch: &[f32]| {
                crate::film_bridge::eval_nima_batch_on_npu(&models_dir, &cache_dir, hw_pref, batch)
            };
            let mut res = build_ai_natural_retouch_params_with_nima(
                &source,
                Some(&masks),
                &ctx,
                eval_nima,
            );
            res.params.depth_blur = keep_blur;
            res.params.depth_focus = keep_focus;
            res.params.ai_denoise = keep_denoise;
            res.params = res.params.clamped();
            let presets =
                build_ai_master_presets_with_nima(&source, Some(&masks), &ctx, eval_nima);
            let master_thumbs = crate::film_bridge::render_master_preset_thumbnails(
                &source,
                &presets,
                Some(&masks),
            );
            (res, masks, presets, master_thumbs)
        });
        cx.spawn(async move |this, cx| {
            let (res, masks, presets, master_thumbs) = job.await;
            let _ = this.update(cx, |app, cx| {
                app.adjustment.ai_in_flight = false;
                if app.state.generation != viewer_gen
                    || app.state.current_path() != Some(path.as_path())
                {
                    return;
                }
                app.film_semantic_masks = Some((viewer_gen, path.clone(), Arc::clone(&masks)));
                app.adjustment.set_semantic_masks(Some(masks));
                app.master_film_presets = presets;
                app.master_film_thumbnails = Some((viewer_gen, path.clone(), master_thumbs));
                app.adjustment.ai_warnings.clear();
                app.adjustment.ai_summary = Some(format!(
                    "AI 已调动：{}",
                    compact_tool_list(&res.used_tools)
                ));
                app.adjustment.active_master_stock = None;
                app.adjustment.set_params(res.params);
                app.schedule_live_adjustment_preview(false, cx);
                app.schedule_debounced_full_res();
                app.show_toast(compact_adjustment_toast(&res.summary), Some(app.palette().accent), cx);
            });
        })
        .detach();
    }

    /// Path 2: Filter + Natural AI Retouch (`滤镜+自然精修`, preserves & saves BOTH!):
    /// Keeps the user's exact active filter (`film_id`, strength, grain, halation, bloom, skin
    /// protection) plus any bokeh/denoise intact, and runs post-film closed-loop natural retouch
    /// + NIMA aesthetic optimization ON TOP so BOTH the filter and retouch persist & export together!
    pub fn run_film_plus_natural_retouch(&mut self, cx: &mut Context<Self>) {
        if !self.adjustment.params().has_active_film_lut() {
            self.run_natural_ai_retouch(cx);
            return;
        }
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        if self.current_video_path().is_some() || self.adjustment.ai_in_flight {
            return;
        }
        let viewer_gen = self.state.generation;
        let path = photo.path.clone();
        let source = Arc::clone(&photo.raw_frame);
        let is_raw_source = matches!(
            photo.raw_frame.source,
            DecodeSource::RawFullSensor | DecodeSource::RawEmbeddedJpg
        );
        let current_params = self.adjustment.params().clamped();
        self.adjustment.ai_in_flight = true;
        let models_dir = ai_models_dir();
        let cache_dir = npu_cache_dir();
        let hw_pref = self.ai_hw_pref();
        let existing_masks = self
            .film_semantic_masks
            .as_ref()
            .filter(|(g, p, _)| *g == viewer_gen && p == &path)
            .map(|(_, _, m)| Arc::clone(m));
        cx.notify();
        let job = cx.background_spawn(async move {
            let ctx = AutoContext {
                is_raw_source,
                ..Default::default()
            };
            let masks = existing_masks.unwrap_or_else(|| {
                Arc::new(crate::film_bridge::run_local_semantic_analysis(
                    &source,
                    &models_dir,
                    &cache_dir,
                    hw_pref,
                ))
            });
            let eval_nima = |batch: &[f32]| {
                crate::film_bridge::eval_nima_batch_on_npu(&models_dir, &cache_dir, hw_pref, batch)
            };
            let res = build_ai_natural_retouch_preserving_film_with_nima(
                &source,
                &current_params,
                Some(&masks),
                &ctx,
                eval_nima,
            );
            (res, masks)
        });
        cx.spawn(async move |this, cx| {
            let (res, masks) = job.await;
            let _ = this.update(cx, |app, cx| {
                app.adjustment.ai_in_flight = false;
                if app.state.generation != viewer_gen
                    || app.state.current_path() != Some(path.as_path())
                {
                    return;
                }
                app.film_semantic_masks = Some((viewer_gen, path.clone(), Arc::clone(&masks)));
                app.adjustment.set_semantic_masks(Some(masks));
                app.adjustment.ai_warnings.clear();
                app.adjustment.ai_summary = Some(format!(
                    "AI 已调动：{}",
                    compact_tool_list(&res.used_tools)
                ));
                // Keep `active_master_stock = None` so the user's combined filter+retouch stays locked!
                app.adjustment.active_master_stock = None;
                app.adjustment.set_params(res.params);
                app.schedule_live_adjustment_preview(false, cx);
                app.schedule_debounced_full_res();
                app.show_toast(
                    compact_adjustment_toast(&res.summary),
                    Some(app.palette().accent),
                    cx,
                );
            });
        })
        .detach();
    }

    pub fn run_smart_color_current(&mut self, cx: &mut Context<Self>) {
        if self.config.smart_color_engine == SmartColorEngine::LocalAdaptiveLut {
            self.run_natural_ai_retouch(cx);
            return;
        }
        self.run_cloud_ai_retouch(cx);
    }

    pub fn run_cloud_ai_retouch(&mut self, cx: &mut Context<Self>) {
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        if self.current_video_path().is_some() || self.adjustment.ai_in_flight {
            return;
        }
        let viewer_gen = self.state.generation;
        let path = photo.path.clone();
        let source = Arc::clone(&photo.raw_frame);
        let is_raw_source = matches!(
            photo.raw_frame.source,
            DecodeSource::RawFullSensor | DecodeSource::RawEmbeddedJpg
        );
        {
                if !self.config.cloud_vision.is_ready() {
                    self.open_settings_modal_tab(SettingsTab::SmartColor, cx);
                    self.show_toast(
                        "请先配置视觉大模型 API Key（或使用本地 NPU/GPU 大师滤镜）",
                        None,
                        cx,
                    );
                    return;
                }
                let endpoint = self.config.cloud_vision.completions_endpoint();
                let api_key = self.config.cloud_vision.api_key.clone();
                let model = self.config.cloud_vision.model.clone();
                let timeout_ms = (self.config.cloud_vision.timeout_secs.clamp(8, 120)) * 1000;
                let custom_prompt = self.adjust_prompt_buf.text().trim().to_owned();
                let preset_prompt = AI_STYLE_PRESETS
                    .get(self.adjustment.ai_style_preset_idx)
                    .map(|(_, p)| *p)
                    .unwrap_or("");
                let default_hint = self.config.cloud_vision.style_hint.trim().to_owned();
                let style_hint = if !custom_prompt.is_empty() {
                    if preset_prompt.is_empty() {
                        custom_prompt
                    } else {
                        format!("{preset_prompt}；用户补充要求：{custom_prompt}")
                    }
                } else if !preset_prompt.is_empty() {
                    preset_prompt.to_owned()
                } else {
                    default_hint
                };

                self.adjustment.ai_in_flight = true;
                self.adjustment.ai_summary = Some("云端视觉大模型正在审图并生成参数…".to_owned());
                self.adjustment.ai_warnings.clear();
                cx.notify();

                let job = cx.background_spawn(async move {
                    let body = build_openai_vision_request(&model, &source, is_raw_source, &style_hint)
                        .map_err(|e| e.to_string())?;
                    let bearer = (!api_key.trim().is_empty()).then_some(api_key.trim());
                    let resp = lumaview_platform_win::http::post_json(
                        &endpoint,
                        bearer,
                        &body,
                        timeout_ms,
                    )
                    .map_err(|e| e.to_string())?;
                    parse_and_verify_ai_response(resp.status, &resp.body, &source)
                });
                cx.spawn(async move |this, cx| {
                    let res = job.await;
                    let _ = this.update(cx, |app, cx| {
                        app.adjustment.ai_in_flight = false;
                        if app.state.generation != viewer_gen
                            || app.state.current_path() != Some(path.as_path())
                        {
                            return;
                        }
                        match res {
                            Ok(ai) => {
                                let toast_msg = if ai.warnings.is_empty() {
                                    format!("AI 视觉调色 · {}", ai.summary)
                                } else {
                                    format!("AI 视觉调色 · {}（{}）", ai.summary, ai.warnings[0])
                                };
                                app.adjustment.ai_summary = Some(ai.summary);
                                app.adjustment.ai_warnings = ai.warnings;
                                app.adjustment.active_master_stock = None;
                                app.adjustment.set_params(ai.params);
                                app.schedule_live_adjustment_preview(false, cx);
                                app.schedule_debounced_full_res();
                                app.show_toast(toast_msg, Some(app.palette().accent), cx);
                            }
                            Err(err) => {
                                app.adjustment.ai_summary = None;
                                app.show_toast(format!("云端 AI 调色失败：{err}"), None, cx);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
    }

    /// Refreshes live 144px film gallery thumbnails + runs background local semantic scene analysis
    /// (on Intel AI Boost NPU if models are installed, or <4ms pure-Rust fallback) for the active photo.
    pub fn refresh_film_gallery_for_current_photo(&mut self, cx: &mut Context<Self>) {
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        if self.current_video_path().is_some() {
            return;
        }
        let viewer_gen = self.state.generation;
        let path = photo.path.clone();
        let source = if photo.transform.is_identity() {
            Arc::clone(&photo.raw_frame)
        } else {
            Arc::new(lumaview_codec::transform::apply_transform_bgra(
                &photo.raw_frame,
                photo.transform,
            ))
        };

        self.custom_luts = scan_custom_luts_in_dir(&user_luts_dir());
        self.model_pack_status = inspect_model_pack(&ai_models_dir());

        // 1. Live film thumbnails (all 20 stocks + custom LUTs in ~10ms!)
        let thumbs_ready = self
            .film_thumbnails
            .as_ref()
            .is_some_and(|(g, p, _)| *g == viewer_gen && p == &path);
        if !thumbs_ready {
            let custom = self.custom_luts.clone();
            let src_thumb = Arc::clone(&source);
            let thumb_job = cx.background_spawn(async move {
                crate::film_bridge::render_film_gallery_thumbnails(&src_thumb, &custom)
            });
            let path_t = path.clone();
            cx.spawn(async move |this, cx| {
                let map = thumb_job.await;
                let _ = this.update(cx, |app, cx| {
                    if app.state.generation == viewer_gen
                        && app.state.current_path() == Some(path_t.as_path())
                    {
                        app.film_thumbnails = Some((viewer_gen, path_t, map));
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        // 2. Semantic scene analysis + Top-3 AI Master Film closed-loop pre-solver on Intel NPU!
        let masks_ready = self
            .film_semantic_masks
            .as_ref()
            .is_some_and(|(g, p, _)| *g == viewer_gen && p == &path);
        if !masks_ready && !self.film_analysis_in_flight {
            if self.master_film_presets.is_empty() {
                // Lightweight Frame-0 placeholders (<2ms) so 3 Master cards never flash empty
                self.master_film_presets = recommend_film_stocks(&source, None)
                    .into_iter()
                    .map(|rec| {
                        let meta = find_builtin_film(rec.stock_id);
                        let p = lumaview_adjust::AdjustmentParams {
                            film_id: rec.stock_id.to_string(),
                            enabled_film: true,
                            film_strength: meta.map(|m| m.default_strength).unwrap_or(0.90),
                            ..Default::default()
                        };
                        MasterFilmPreset {
                            stock_id: rec.stock_id,
                            master_badge: rec.master_badge,
                            score: rec.score,
                            reason: rec.reason.clone(),
                            params: p,
                            diagnosis: String::new(),
                            used_tools: Vec::new(),
                            tune_tags: rec.reason,
                            summary: String::new(),
                            nima_score: None,
                        }
                    })
                    .collect();
            }
            self.film_analysis_in_flight = true;
            let models_dir = ai_models_dir();
            let cache_dir = npu_cache_dir();
            let hw_pref = self.ai_hw_pref();
            let is_raw_source = matches!(
                photo.raw_frame.source,
                DecodeSource::RawFullSensor | DecodeSource::RawEmbeddedJpg
            );
            let src_ai = Arc::clone(&source);
            let ai_job = cx.background_spawn(async move {
                let masks = Arc::new(crate::film_bridge::run_local_semantic_analysis(
                    &src_ai,
                    &models_dir,
                    &cache_dir,
                    hw_pref,
                ));
                let ctx = AutoContext {
                    is_raw_source,
                    ..Default::default()
                };
                let presets = build_ai_master_presets_with_nima(
                    &src_ai,
                    Some(&masks),
                    &ctx,
                    |batch| {
                        crate::film_bridge::eval_nima_batch_on_npu(
                            &models_dir,
                            &cache_dir,
                            hw_pref,
                            batch,
                        )
                    },
                );
                let master_thumbs = crate::film_bridge::render_master_preset_thumbnails(
                    &src_ai,
                    &presets,
                    Some(&masks),
                );
                (masks, presets, master_thumbs)
            });
            let path_a = path.clone();
            cx.spawn(async move |this, cx| {
                let (masks, presets, master_thumbs) = ai_job.await;
                let _ = this.update(cx, |app, cx| {
                    app.film_analysis_in_flight = false;
                    if app.state.generation == viewer_gen
                        && app.state.current_path() == Some(path_a.as_path())
                    {
                        let params = app.adjustment.params();
                        let upgrade_preview = masks.stats.used_neural_models
                            && (params.has_active_film_lut() || params.has_ai_spatial_ops());
                        app.film_semantic_masks =
                            Some((viewer_gen, path_a.clone(), Arc::clone(&masks)));
                        app.adjustment.set_semantic_masks(Some(masks));
                        app.master_film_presets = presets;
                        app.master_film_thumbnails = Some((viewer_gen, path_a, master_thumbs));
                        if upgrade_preview {
                            app.schedule_live_adjustment_preview(false, cx);
                            app.schedule_debounced_full_res();
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// Instantly applies one of the 3 pre-solved **「AI 大师滤镜」** presets (0ms apply when
    /// NPU analysis is already warm, or runs full NPU closed-loop solve on demand if clicked early).
    pub fn apply_master_film_preset(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(preset) = self.master_film_presets.get(idx).cloned() else {
            return;
        };
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        if self.current_video_path().is_some() {
            return;
        }
        let masks_ready = self
            .film_semantic_masks
            .as_ref()
            .is_some_and(|(g, p, _)| *g == self.state.generation && p == &photo.path);
        if !masks_ready || preset.summary.is_empty() {
            self.apply_film_stock(preset.stock_id.to_string(), true, cx);
            return;
        }

        self.adjustment.ai_warnings.clear();
        self.adjustment.ai_summary = Some(format!(
            "AI 已调动：{}",
            compact_tool_list(&preset.used_tools)
        ));
        self.adjustment.active_master_stock = Some(preset.stock_id.to_string());
        self.adjustment.set_params(preset.params);
        self.schedule_live_adjustment_preview(false, cx);
        self.schedule_debounced_full_res();
        self.show_toast(preset.summary, Some(self.palette().accent), cx);
        cx.notify();
    }

    /// Selects a built-in or custom `.cube`/HaldCLUT film stock:
    /// - `use_ai_adapt = false`: pure Custom Film mode (preserves user's manual Pro sliders, or
    ///   resets cleanly if switching away from an untouched AI Master Filter so old HSL doesn't leak).
    /// - `use_ai_adapt = true`: runs full NPU Closed-Loop **「AI 大师精修」** on this film/LUT!
    pub fn apply_film_stock(
        &mut self,
        film_id: String,
        use_ai_adapt: bool,
        cx: &mut Context<Self>,
    ) {
        if film_id.trim().is_empty() {
            self.adjustment.clear_film();
            self.schedule_live_adjustment_preview(false, cx);
            self.schedule_debounced_full_res();
            cx.notify();
            return;
        }
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        if self.current_video_path().is_some() {
            return;
        }
        let viewer_gen = self.state.generation;
        let path = photo.path.clone();

        if !use_ai_adapt {
            let mut next = if self.adjustment.active_master_stock.is_some() {
                // Switching from untouched AI Master Filter to Custom Library: start pure!
                lumaview_adjust::AdjustmentParams::default()
            } else {
                self.adjustment.params().clone()
            };
            let meta = find_builtin_film(&film_id);
            next.film_id = film_id;
            next.enabled_film = true;
            next.film_strength = meta.map(|m| m.default_strength).unwrap_or(0.90);
            next.film_ai_adapt = 0.0;
            next.film_grain = meta.map(|m| m.default_grain).unwrap_or(16.0);
            next.film_grain_size = meta.map(|m| m.default_grain_size).unwrap_or(1.0);
            next.film_halation = meta.map(|m| m.default_halation).unwrap_or(12.0);
            next.film_bloom = meta.map(|m| m.default_bloom).unwrap_or(10.0);
            next.film_skin_protect = meta.map(|m| m.default_skin_protect).unwrap_or(0.55);
            self.adjustment.active_master_stock = None;
            self.adjustment.ai_summary = None;
            self.adjustment.ai_warnings.clear();
            self.adjustment.set_params(next.clamped());
            self.schedule_live_adjustment_preview(false, cx);
            self.schedule_debounced_full_res();
            cx.notify();
            return;
        }

        let source = Arc::clone(&photo.raw_frame);
        let is_raw_source = matches!(
            photo.raw_frame.source,
            DecodeSource::RawFullSensor | DecodeSource::RawEmbeddedJpg
        );
        let base = self.adjustment.params().clone();
        let existing_masks = self
            .film_semantic_masks
            .as_ref()
            .filter(|(g, p, _)| *g == viewer_gen && p == &path)
            .map(|(_, _, m)| Arc::clone(m));
        let models_dir = ai_models_dir();
        let cache_dir = npu_cache_dir();
        let hw_pref = self.ai_hw_pref();

        self.adjustment.ai_in_flight = true;
        cx.notify();

        let target_film_id = film_id.clone();
        let job = cx.background_spawn(async move {
            let masks = existing_masks.unwrap_or_else(|| {
                Arc::new(crate::film_bridge::run_local_semantic_analysis(
                    &source,
                    &models_dir,
                    &cache_dir,
                    hw_pref,
                ))
            });
            let ctx = AutoContext {
                is_raw_source,
                ..Default::default()
            };
            let eval_nima = |batch: &[f32]| {
                crate::film_bridge::eval_nima_batch_on_npu(&models_dir, &cache_dir, hw_pref, batch)
            };
            let base_adapted =
                build_ai_adapted_film_params(&source, &target_film_id, &base, Some(&masks), &ctx);
            let proxy_224 = downsample_frame_for_drag(&source, 224);
            let adapted = refine_params_with_nima(&proxy_224, base_adapted, &masks, eval_nima);
            let presets =
                build_ai_master_presets_with_nima(&source, Some(&masks), &ctx, eval_nima);
            let master_thumbs = crate::film_bridge::render_master_preset_thumbnails(
                &source,
                &presets,
                Some(&masks),
            );
            (adapted, masks, presets, master_thumbs)
        });
        cx.spawn(async move |this, cx| {
            let (adapted, masks, presets, master_thumbs) = job.await;
            let _ = this.update(cx, |app, cx| {
                app.adjustment.ai_in_flight = false;
                if app.state.generation != viewer_gen
                    || app.state.current_path() != Some(path.as_path())
                {
                    return;
                }
                app.film_semantic_masks = Some((viewer_gen, path.clone(), Arc::clone(&masks)));
                app.adjustment.set_semantic_masks(Some(masks));
                app.master_film_presets = presets;
                app.master_film_thumbnails = Some((viewer_gen, path.clone(), master_thumbs));
                app.adjustment.ai_warnings.clear();
                app.adjustment.ai_summary = Some(format!(
                    "AI 已调动：{}",
                    compact_tool_list(&adapted.used_tools)
                ));
                app.adjustment.active_master_stock = Some(film_id);
                app.adjustment.set_params(adapted.params);
                app.schedule_live_adjustment_preview(false, cx);
                app.schedule_debounced_full_res();
                app.show_toast(
                    compact_adjustment_toast(&adapted.summary),
                    Some(app.palette().accent),
                    cx,
                );
            });
        })
        .detach();
    }

    pub fn import_custom_lut_dialog(&mut self, cx: &mut Context<Self>) {
        let dest_dir = user_luts_dir();
        let job = cx.background_spawn(async move {
            let picked = rfd::FileDialog::new()
                .set_title("导入外部胶片 LUT（支持 .cube 或 RawTherapee HaldCLUT .png）")
                .add_filter("3D LUT / HaldCLUT", &["cube", "png"])
                .pick_file()?;
            if let Err(e) = std::fs::create_dir_all(&dest_dir) {
                return Some(Err(format!("无法创建滤镜目录: {e}")));
            }
            let file_name = picked.file_name()?.to_owned();
            let target = dest_dir.join(&file_name);
            if picked != target
                && let Err(e) = std::fs::copy(&picked, &target)
            {
                return Some(Err(format!("复制滤镜文件失败: {e}")));
            }
            // Validate LUT parses cleanly before adding!
            if let Err(e) = lumaview_adjust::lut_io::load_external_lut_cached(&target) {
                let _ = std::fs::remove_file(&target);
                return Some(Err(e));
            }
            Some(Ok(target))
        });
        cx.spawn(async move |this, cx| {
            let Some(res) = job.await else {
                return;
            };
            let _ = this.update(cx, |app, cx| match res {
                Ok(target) => {
                    app.custom_luts = scan_custom_luts_in_dir(&user_luts_dir());
                    app.film_thumbnails = None;
                    app.refresh_film_gallery_for_current_photo(cx);
                    let id = format!("custom:{}", target.to_string_lossy());
                    app.adjustment.film_category = crate::adjustment::FilmFilterCategory::Custom;
                    app.apply_film_stock(id, false, cx);
                }
                Err(e) => {
                    app.show_toast(format!("导入 LUT 失败：{e}"), None, cx);
                }
            });
        })
        .detach();
    }

    pub fn open_custom_luts_folder(&mut self, cx: &mut Context<Self>) {
        let dir = user_luts_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::process::Command::new("explorer").arg(&dir).spawn();
        self.show_toast(
            "已打开自定义 LUT 目录（拖入 .cube / .png 即可）",
            None,
            cx,
        );
    }

    pub fn open_ai_models_folder(&mut self, cx: &mut Context<Self>) {
        let dir = ai_models_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::process::Command::new("explorer").arg(&dir).spawn();
        self.show_toast("已打开本地 NPU AI 模型目录", None, cx);
    }

    /// One-click on-demand download of the lightweight (~27 MB) MIT/Apache-2.0 local neural
    /// model pack (`SegFormer-B0` + `MediaPipe Selfie Multiclass` + `FiveK 3D LUT`) into
    /// `%APPDATA%\LumaView\models\`, then immediately triggers Intel AI Boost NPU analysis!
    pub fn download_local_ai_models(&mut self, cx: &mut Context<Self>) {
        if self.model_download_in_flight {
            return;
        }
        self.model_download_in_flight = true;
        self.model_download_status = Some("正在从镜像站下载本地 NPU 语义模型包 (~27 MB)…".to_string());
        cx.notify();

        let models_dir = ai_models_dir();
        let job = cx.background_spawn(async move {
            download_missing_models(&models_dir, |_, _, _| {}).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |app, cx| {
                app.model_download_in_flight = false;
                match res {
                    Ok(status) => {
                        app.model_pack_status = status;
                        app.model_download_status = Some(
                            "模型包已就绪！已启用 Intel AI Boost NPU 本地语义加速".to_string(),
                        );
                        app.film_semantic_masks = None;
                        app.refresh_film_gallery_for_current_photo(cx);
                        app.show_toast(
                            "本地 NPU 语义模型包下载完成，正在分析当前画面",
                            Some(app.palette().accent),
                            cx,
                        );
                    }
                    Err(err) => {
                        app.model_download_status = Some(format!("下载失败：{err}"));
                        app.show_toast(format!("模型包下载失败：{err}"), None, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Downloads the optional 5-model **NPU Pro Studio** pack (~199.2 MB, MIT/Apache-2.0)
    /// and pre-compiles static OpenVINO NPU `.blob` caches immediately so first real use is instant!
    pub fn download_pro_ai_models(&mut self, cx: &mut Context<Self>) {
        if self.pro_model_download_in_flight || self.model_download_in_flight {
            return;
        }
        self.pro_model_download_in_flight = true;
        self.model_download_status =
            Some("正在下载 NPU Pro 视觉专业包 (~199 MB · 景深/抠图/暗光/审美/降噪)…".to_string());
        cx.notify();

        let models_dir = ai_models_dir();
        let cache_dir = npu_cache_dir();
        let hw_pref = self.ai_hw_pref();
        let job = cx.background_spawn(async move {
            let status = download_missing_pro_models(&models_dir, |_, _, _| {})
                .map_err(|e| e.to_string())?;
            let warmed = warmup_npu_pro_models(&models_dir, &cache_dir, hw_pref, |_, _, _| {});
            Ok::<_, String>((status, warmed))
        });
        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |app, cx| {
                app.pro_model_download_in_flight = false;
                match res {
                    Ok((status, warmed)) => {
                        app.model_pack_status = status;
                        app.model_download_status = Some(format!(
                            "NPU Pro 专业包已就绪（已预热 {warmed}/5 项 NPU 缓存）"
                        ));
                        app.film_semantic_masks = None;
                        app.master_film_presets.clear();
                        app.master_film_thumbnails = None;
                        if app.adjust_presence.is_open() {
                            app.refresh_film_gallery_for_current_photo(cx);
                        }
                        app.show_toast(
                            "NPU Pro 5 大视觉模型已就绪，正在用 3D 景深与审美闭环重新精算",
                            Some(app.palette().accent),
                            cx,
                        );
                    }
                    Err(err) => {
                        app.model_download_status = Some(format!("Pro 包下载失败：{err}"));
                        app.show_toast(format!("NPU Pro 包下载失败：{err}"), None, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn cancel_preview_denoise(&mut self) {
        if let Some((token, _, _)) = self.denoise_in_flight.take() {
            token.cancel();
        }
        self.denoise_status = None;
    }

    fn build_denoise_cache_key(
        &self,
        path: PathBuf,
        transform: TransformState,
        bucket: u8,
    ) -> DenoiseCacheKey {
        let file_version = self
            .active_entry()
            .map(|e| e.version_for_layer(self.state.active_layer))
            .unwrap_or(lumaview_core::scanner::FileVersion {
                size_bytes: 0,
                mtime_secs: 0,
            });
        let device_pref_code = match self.ai_hw_pref() {
            AiHardwarePreference::Auto => 0,
            AiHardwarePreference::PreferNpu => 1,
            AiHardwarePreference::PreferGpu => 2,
            AiHardwarePreference::CpuOnly => 3,
        };
        DenoiseCacheKey {
            generation: self.state.generation,
            path,
            file_version,
            transform,
            strength_bucket: bucket,
            model_version: lumaview_adjust::DRUNET_MODEL_VERSION,
            device_pref_code,
        }
    }

    pub(crate) fn effective_display_source(
        &self,
        photo: &RenderedPhoto,
        params: &lumaview_adjust::AdjustmentParams,
    ) -> Arc<DecodedFrame> {
        if params.has_ai_denoise() {
            let bucket = params.ai_denoise.round().clamp(0.0, 100.0) as u8;
            let key = self.build_denoise_cache_key(photo.path.clone(), photo.transform, bucket);
            if let Some((cached_key, frame)) = self.denoised_preview_cache.as_ref()
                && cached_key == &key
            {
                return Arc::clone(frame);
            }
        }
        if photo.transform.is_identity() {
            Arc::clone(&photo.raw_frame)
        } else {
            Arc::new(lumaview_codec::transform::apply_transform_bgra(
                &photo.raw_frame,
                photo.transform,
            ))
        }
    }

    /// Triggers tiled `DRUNet Color` AI denoising on Intel AI Boost NPU 4000 / DirectML GPU for the
    /// active photo preview with cooperative cancel, fast <=1440px preview tiering (~2.5× faster!),
    /// and model/device/version-isolated caching (full export always runs full resolution).
    pub fn trigger_preview_drunet_denoise(&mut self, cx: &mut Context<Self>) {
        let Some(photo) = self.current_photo.as_ref() else {
            return;
        };
        if self.current_video_path().is_some() {
            return;
        }
        let params = self.adjustment.params().clamped();
        if !params.has_ai_denoise() {
            self.cancel_preview_denoise();
            self.schedule_live_adjustment_preview(false, cx);
            self.schedule_debounced_full_res();
            cx.notify();
            return;
        }
        let strength = params.ai_denoise;
        let bucket = strength.round().clamp(0.0, 100.0) as u8;
        let viewer_gen = self.state.generation;
        let path = photo.path.clone();
        let transform = photo.transform;
        let raw_frame = Arc::clone(&photo.raw_frame);
        let cache_key = self.build_denoise_cache_key(path.clone(), transform, bucket);

        if self
            .denoised_preview_cache
            .as_ref()
            .is_some_and(|(k, _)| k == &cache_key)
        {
            self.schedule_live_adjustment_preview(false, cx);
            self.schedule_debounced_full_res();
            return;
        }

        if !self.model_pack_status.has_drunet {
            self.denoise_status = Some("未下载 DRUNet 模型（请在设置中下载 Pro 包）".to_string());
            self.show_toast(
                "请先在「偏好设置 → 智能调色与 AI」下载 NPU Pro 专业包以启用 AI 降噪",
                None,
                cx,
            );
            cx.notify();
            return;
        }

        self.cancel_preview_denoise();
        let transformed = if transform.is_identity() {
            raw_frame
        } else {
            Arc::new(lumaview_codec::transform::apply_transform_bgra(
                &raw_frame,
                transform,
            ))
        };
        // Fast preview tiering: <=1440px matches 1:1 desktop viewport pixels while reducing
        // 512x512 NPU tiles from 15-20 down to 6-9 (~2.5x lower interactive wait!). Full-res
        // export & 1:1 zoom still run full native resolution.
        let base_src = if transformed.width.max(transformed.height) > 1440 {
            Arc::new(downsample_frame_for_drag(&transformed, 1440))
        } else {
            transformed
        };
        let total_tiles =
            lumaview_adjust::compute_drunet_tile_grid(base_src.width, base_src.height).len();
        let token = CancelToken::new();
        let done_counter = Arc::new(AtomicUsize::new(0));
        self.denoise_in_flight = Some((token.clone(), Arc::clone(&done_counter), total_tiles));
        self.denoise_status = Some(format!("NPU 降噪 0/{total_tiles} 块…"));
        cx.notify();

        let models_dir = ai_models_dir();
        let cache_dir = npu_cache_dir();
        let hw_pref = self.ai_hw_pref();
        let done_bg = Arc::clone(&done_counter);
        let token_bg = token.clone();
        let job = cx.background_spawn(async move {
            crate::film_bridge::run_drunet_denoise_frame(
                &base_src,
                strength,
                &models_dir,
                &cache_dir,
                hw_pref,
                Some(&token_bg),
                |done, _tot| {
                    done_bg.store(done, Ordering::Release);
                },
            )
        });

        // Lightweight progress ticker polling `done_counter` every 120ms until job finishes
        let done_poll = Arc::clone(&done_counter);
        let token_poll = token.clone();
        cx.spawn(async move |this, cx| {
            while !token_poll.is_cancelled() {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let done = done_poll.load(Ordering::Acquire);
                let still_running = this
                    .update(cx, |app, cx| {
                        let active = app.denoise_in_flight.is_some();
                        if active && done < total_tiles {
                            app.denoise_status = Some(format!("NPU 降噪 {done}/{total_tiles} 块…"));
                            cx.notify();
                        }
                        active
                    })
                    .unwrap_or(false);
                if !still_running || done >= total_tiles {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |app, cx| {
                let is_current = !token.is_cancelled()
                    && app.state.generation == viewer_gen
                    && app.state.current_path() == Some(path.as_path());
                if is_current {
                    app.denoise_in_flight = None;
                }
                match res {
                    Ok((denoised, dev, ms)) if is_current => {
                        let dev_short = if dev.contains("NPU") {
                            "NPU"
                        } else if dev.contains("DirectML") || dev.contains("GPU") {
                            "GPU"
                        } else {
                            "AI"
                        };
                        app.denoised_preview_cache = Some((cache_key, Arc::new(denoised)));
                        app.denoise_status = Some(format!("{dev_short} 降噪完成 ({ms}ms)"));
                        app.schedule_live_adjustment_preview(false, cx);
                        app.schedule_debounced_full_res();
                        app.show_toast(
                            format!("DRUNet {dev_short} 降噪完成 · 强度 {bucket} ({ms}ms)"),
                            Some(app.palette().accent),
                            cx,
                        );
                    }
                    Err(lumaview_adjust::AdjustError::Cancelled) => {}
                    Err(e) if is_current => {
                        // Preserve previous valid canvas frame on failure and keep normal tone sliders usable
                        app.denoise_status = Some(format!("降噪失败（已保留上一有效画面）：{e}"));
                        app.show_toast(format!("AI 降噪失败：{e}"), None, cx);
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Lazily computes `Retinexformer` guided illumination gain on NPU when the user commits
    /// `AI 暗光重构` > 0 on a bright daytime photo where initial Retinexformer was smart-skipped (`0ms`)!
    /// Returns `true` if a background NPU pass was started (caller should wait for completion callback).
    pub fn trigger_retinexformer_on_demand_if_needed(&mut self, cx: &mut Context<Self>) -> bool {
        if self.retinex_on_demand_in_flight {
            return true;
        }
        if !self.model_pack_status.has_retinexformer {
            return false;
        }
        let Some(photo) = self.current_photo.as_ref() else {
            return false;
        };
        if !self.adjustment.params().enabled_ai_spatial
            || self.adjustment.params().neural_relight < 0.5
        {
            self.retinex_status = None;
            return false;
        }
        let viewer_gen = self.state.generation;
        let path = photo.path.clone();
        let already_has_field = self
            .film_semantic_masks
            .as_ref()
            .is_some_and(|(g, p, m)| *g == viewer_gen && p == &path && m.retinex_gain.is_some());
        if already_has_field {
            return false;
        }

        self.retinex_on_demand_in_flight = true;
        self.retinex_status = Some("正在计算暗光重构光照场…".to_string());
        cx.notify();
        let source = if photo.transform.is_identity() {
            Arc::clone(&photo.raw_frame)
        } else {
            Arc::new(lumaview_codec::transform::apply_transform_bgra(
                &photo.raw_frame,
                photo.transform,
            ))
        };
        let models_dir = ai_models_dir();
        let cache_dir = npu_cache_dir();
        let hw_pref = self.ai_hw_pref();
        let job = cx.background_spawn(async move {
            crate::film_bridge::run_retinexformer_on_demand(&source, &models_dir, &cache_dir, hw_pref)
        });
        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |app, cx| {
                app.retinex_on_demand_in_flight = false;
                if app.state.generation != viewer_gen
                    || app.state.current_path() != Some(path.as_path())
                {
                    return;
                }
                if let Some((field, dev, ms)) = res {
                    let dev_short = if dev.contains("NPU") {
                        "NPU"
                    } else if dev.contains("DirectML") || dev.contains("GPU") {
                        "GPU"
                    } else {
                        "AI"
                    };
                    let mut updated = app
                        .film_semantic_masks
                        .as_ref()
                        .filter(|(g, p, _)| *g == viewer_gen && p == &path)
                        .map(|(_, _, m)| (**m).clone())
                        .unwrap_or_else(|| {
                            lumaview_adjust::build_fallback_heuristic_masks(
                                &app.current_photo.as_ref().unwrap().raw_frame,
                            )
                        });
                    updated.retinex_gain = Some(field);
                    updated.stats.has_retinex_field = true;
                    let arc = Arc::new(updated);
                    app.film_semantic_masks = Some((viewer_gen, path.clone(), Arc::clone(&arc)));
                    app.adjustment.set_semantic_masks(Some(arc));
                    app.retinex_status = Some(format!("{dev_short} 暗光重构已就绪 ({ms}ms)"));
                    app.schedule_live_adjustment_preview(false, cx);
                    app.schedule_debounced_full_res();
                } else {
                    app.retinex_status = None;
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    pub(crate) fn after_adjust_slider_committed(
        &mut self,
        action: crate::adjustment::AdjustmentAction,
        cx: &mut Context<Self>,
    ) {
        if self.preview_perf_stats.events > 0 {
            log::info!(
                "[AdjustPerf] action={action:?} events={} coalesced={} cancelled={} completed={} dropped={} last={}ms avg={:.1}ms",
                self.preview_perf_stats.events,
                self.preview_perf_stats.coalesced,
                self.preview_perf_stats.cancelled,
                self.preview_perf_stats.completed,
                self.preview_perf_stats.dropped_stale,
                self.preview_perf_stats.last_render_ms,
                self.preview_perf_stats.avg_render_ms(),
            );
            self.preview_perf_stats.reset_session();
        }
        match action {
            crate::adjustment::AdjustmentAction::SetAiDenoise => {
                self.trigger_preview_drunet_denoise(cx);
            }
            crate::adjustment::AdjustmentAction::SetNeuralRelight => {
                if !self.trigger_retinexformer_on_demand_if_needed(cx) {
                    self.schedule_live_adjustment_preview(false, cx);
                    self.schedule_debounced_full_res();
                }
            }
            _ => {
                self.schedule_live_adjustment_preview(false, cx);
                self.schedule_debounced_full_res();
            }
        }
    }

    pub fn test_cloud_vision_connection(&mut self, cx: &mut Context<Self>) {
        if self.ai_conn_testing {
            return;
        }
        if !self.config.cloud_vision.is_ready() {
            self.ai_conn_status = Some((false, "请先填写 Base URL、模型名与 API Key".to_owned()));
            cx.notify();
            return;
        }
        let endpoint = self.config.cloud_vision.completions_endpoint();
        let api_key = self.config.cloud_vision.api_key.clone();
        let model = self.config.cloud_vision.model.clone();
        self.ai_conn_testing = true;
        self.ai_conn_status = Some((true, "正在测试接口连通性…".to_owned()));
        cx.notify();

        let job = cx.background_spawn(async move {
            let t0 = Instant::now();
            let payload = build_openai_ping_request(&model);
            let bearer = (!api_key.trim().is_empty()).then_some(api_key.trim());
            let resp = lumaview_platform_win::http::post_json(
                &endpoint,
                bearer,
                &payload,
                15_000,
            )
            .map_err(|e| e.to_string())?;
            let ms = t0.elapsed().as_millis();
            if (200..300).contains(&resp.status) {
                Ok(format!("连接成功 ({ms} ms · HTTP {})", resp.status))
            } else {
                let hint = match resp.status {
                    401 => "API Key 无效或未授权 (401)",
                    402 => "账户余额不足 (402)，请充值或切换其他模型",
                    403 => "无权访问该模型 (403)",
                    404 => "接口地址或模型名不存在 (404)",
                    429 => "请求过快或额度受限 (429)",
                    _ => "连接失败",
                };
                Err(format!("{hint} · HTTP {}", resp.status))
            }
        });
        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |app, cx| {
                app.ai_conn_testing = false;
                match res {
                    Ok(msg) => app.ai_conn_status = Some((true, msg)),
                    Err(err) => app.ai_conn_status = Some((false, err)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn reset_adjustments_current(&mut self, cx: &mut Context<Self>) {
        self.cancel_preview_denoise();
        self.adjustment
            .dispatch(crate::adjustment::AdjustmentAction::Reset, 0.0);
        self.schedule_live_adjustment_preview(false, cx);
        self.schedule_debounced_full_res();
        self.show_toast("已重置所有调色参数", None, cx);
    }

    pub(crate) fn update_adjust_slider_from_x(
        &mut self,
        action: crate::adjustment::AdjustmentAction,
        x: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(spec) = action.spec() else {
            return;
        };
        let bounds = self.adjust_slider_bounds.lock().get(&action).copied();
        let Some((left, width)) = bounds else {
            return;
        };
        let ratio = ((x - left) / width.max(1.0)).clamp(0.0, 1.0);
        let value = spec.ratio_to_value(ratio);
        if (action.value_from(self.adjustment.params()) - value).abs() < 1e-4 {
            return;
        }
        self.adjustment.dispatch(action, value);
        // Heavy neural/spatial sliders (`光学景深虚化`, `AI 暗光重构`, `NPU AI 降噪`) scrub at
        // 120fps with zero stutter and trigger a single crisp render right when the mouse releases!
        if action.defers_render_until_release() {
            cx.notify();
            return;
        }
        self.schedule_live_adjustment_preview(true, cx);
    }

    pub(crate) fn update_curve_point_from_pos(
        &mut self,
        idx: usize,
        win_x: f32,
        win_y: f32,
        cx: &mut Context<Self>,
    ) {
        let (left, top, width, height) = *self.curve_canvas_bounds.lock();
        if width < 10.0 || height < 10.0 {
            return;
        }
        let nx = ((win_x - left) / width).clamp(0.0, 1.0);
        let ny = (1.0 - (win_y - top) / height).clamp(0.0, 1.0);
        if self.adjustment.move_curve_point(idx, nx, ny) {
            self.schedule_live_adjustment_preview(true, cx);
            cx.notify();
        }
    }

    /// Samples a 5×5 neighborhood from the unadjusted source photo for Gray-Point WB Eyedropper.
    pub(crate) fn sample_wb_eyedropper_at(
        &mut self,
        win_x: f32,
        win_y: f32,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(photo) = self.current_photo.as_ref() else {
            self.adjustment.wb_eyedropper_active = false;
            return false;
        };
        let ((disp_w, disp_h), (ox, oy)) = self.single_photo_layout(photo);
        let left = self.canvas_origin.0 + (self.canvas_size.0 - disp_w) * 0.5 + ox;
        let top = self.canvas_origin.1 + (self.canvas_size.1 - disp_h) * 0.5 + oy;
        let u = (win_x - left) / disp_w.max(1.0);
        let v = (win_y - top) / disp_h.max(1.0);
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            self.adjustment.wb_eyedropper_active = false;
            cx.notify();
            return false;
        }

        let src = if photo.transform.is_identity() {
            Arc::clone(&photo.raw_frame)
        } else {
            Arc::new(lumaview_codec::transform::apply_transform_bgra(
                &photo.raw_frame,
                photo.transform,
            ))
        };
        let cx_px = ((u * src.width as f32) as i32).clamp(0, src.width.saturating_sub(1) as i32);
        let cy_px = ((v * src.height as f32) as i32).clamp(0, src.height.saturating_sub(1) as i32);
        let mut r_sum = 0u32;
        let mut g_sum = 0u32;
        let mut b_sum = 0u32;
        let mut cnt = 0u32;
        for dy in -2..=2 {
            let y = (cy_px + dy).clamp(0, src.height.saturating_sub(1) as i32) as usize;
            for dx in -2..=2 {
                let x = (cx_px + dx).clamp(0, src.width.saturating_sub(1) as i32) as usize;
                let idx = (y * src.width as usize + x) * 4;
                b_sum += src.bgra_pixels[idx] as u32;
                g_sum += src.bgra_pixels[idx + 1] as u32;
                r_sum += src.bgra_pixels[idx + 2] as u32;
                cnt += 1;
            }
        }
        let rgb = [
            (r_sum / cnt.max(1)) as u8,
            (g_sum / cnt.max(1)) as u8,
            (b_sum / cnt.max(1)) as u8,
        ];
        let (temp, tint) = pick_white_balance_from_srgb(rgb);
        self.adjustment.set_white_balance(temp, tint);
        self.schedule_live_adjustment_preview(false, cx);
        self.schedule_debounced_full_res();
        let kelvin = slider_to_approx_kelvin(temp);
        self.show_toast(
            format!("白平衡吸管已校准 · {kelvin}K (色调 {tint:+.0})"),
            Some(self.palette().accent),
            cx,
        );
        true
    }

    pub fn focus_text_input(&mut self, target: ActiveTextInput, cx: &mut Context<Self>) {
        self.active_text_input = target;
        cx.notify();
    }

    pub(crate) fn active_text_buffer(&self) -> Option<&RenameTextBuffer> {
        if self.rename_presence.is_open() {
            return Some(&self.rename_buffer);
        }
        match self.active_text_input {
            ActiveTextInput::None => None,
            ActiveTextInput::AiBaseUrl => Some(&self.ai_url_buf),
            ActiveTextInput::AiApiKey => Some(&self.ai_key_buf),
            ActiveTextInput::AiModel => Some(&self.ai_model_buf),
            ActiveTextInput::AiStyleHint => Some(&self.ai_style_buf),
            ActiveTextInput::AdjustAiPrompt => Some(&self.adjust_prompt_buf),
        }
    }

    pub(crate) fn active_text_buffer_mut(&mut self) -> Option<&mut RenameTextBuffer> {
        if self.rename_presence.is_open() {
            return Some(&mut self.rename_buffer);
        }
        match self.active_text_input {
            ActiveTextInput::None => None,
            ActiveTextInput::AiBaseUrl => Some(&mut self.ai_url_buf),
            ActiveTextInput::AiApiKey => Some(&mut self.ai_key_buf),
            ActiveTextInput::AiModel => Some(&mut self.ai_model_buf),
            ActiveTextInput::AiStyleHint => Some(&mut self.ai_style_buf),
            ActiveTextInput::AdjustAiPrompt => Some(&mut self.adjust_prompt_buf),
        }
    }

    pub(crate) fn sync_active_text_input_to_config(&mut self) {
        if self.rename_presence.is_open() {
            self.rename_error = validate_windows_stem(self.rename_buffer.text())
                .err()
                .map(|e| e.to_string());
            return;
        }
        match self.active_text_input {
            ActiveTextInput::AiBaseUrl => {
                self.config.cloud_vision.base_url = self.ai_url_buf.text().trim().to_owned();
                self.persist_config();
            }
            ActiveTextInput::AiApiKey => {
                self.config.cloud_vision.api_key = self.ai_key_buf.text().trim().to_owned();
                self.persist_config();
            }
            ActiveTextInput::AiModel => {
                self.config.cloud_vision.model = self.ai_model_buf.text().trim().to_owned();
                self.persist_config();
            }
            ActiveTextInput::AiStyleHint => {
                self.config.cloud_vision.style_hint = self.ai_style_buf.text().trim().to_owned();
                self.persist_config();
            }
            ActiveTextInput::None | ActiveTextInput::AdjustAiPrompt => {}
        }
    }

    pub(crate) fn reload_ai_text_buffers_from_config(&mut self) {
        self.ai_url_buf.set_text(&self.config.cloud_vision.base_url);
        self.ai_key_buf.set_text(&self.config.cloud_vision.api_key);
        self.ai_model_buf.set_text(&self.config.cloud_vision.model);
        self.ai_style_buf
            .set_text(&self.config.cloud_vision.style_hint);
    }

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
        let config_persistence = ConfigPersistenceState::new();

        let mut ai_url_buf = RenameTextBuffer::default();
        ai_url_buf.set_text(&config.cloud_vision.base_url);
        let mut ai_key_buf = RenameTextBuffer::default();
        ai_key_buf.set_text(&config.cloud_vision.api_key);
        let mut ai_model_buf = RenameTextBuffer::default();
        ai_model_buf.set_text(&config.cloud_vision.model);
        let mut ai_style_buf = RenameTextBuffer::default();
        ai_style_buf.set_text(&config.cloud_vision.style_hint);

        let initial_view_mode = match launch.initial_path.as_deref() {
            Some(p) if !p.is_dir() => crate::views::gallery::ViewMode::Viewer,
            Some(_) if config.open_folder_in == lumaview_core::config::OpenFolderMode::Viewer => {
                crate::views::gallery::ViewMode::Viewer
            }
            _ => crate::views::gallery::ViewMode::Gallery,
        };
        let gallery = crate::views::gallery::GalleryState::new(
            config.clamped_gallery_thumb_size(),
            initial_view_mode,
        );

        let mut app = Self {
            adjustment: crate::adjustment::AdjustmentController::default(),
            adjust_presence: PresenceAnim::closed().with_config(SpringConfig::gentle()),
            adjust_slider_dragging: None,
            adjust_slider_bounds: Arc::new(parking_lot::Mutex::new(HashMap::new())),
            curve_canvas_bounds: Arc::new(parking_lot::Mutex::new((0.0, 0.0, 260.0, 148.0))),
            curve_point_dragging: None,
            adjust_drag_proxy: None,
            adjust_preview_in_flight: false,
            adjust_preview_started_at: None,
            adjust_preview_dirty: None,
            last_drag_hist_at: None,
            preview_perf_stats: PreviewScheduleStats::default(),
            full_res_debounce_at: None,
            live_histogram: None,
            live_hist_seq: 0,
            live_hist_in_flight: false,
            live_hist_pending: None,
            active_text_input: ActiveTextInput::None,
            ai_url_buf,
            ai_key_buf,
            ai_model_buf,
            ai_style_buf,
            adjust_prompt_buf: RenameTextBuffer::default(),
            ai_key_revealed: false,
            ai_conn_testing: false,
            ai_conn_status: None,
            film_semantic_masks: None,
            master_film_presets: Vec::new(),
            master_film_thumbnails: None,
            film_analysis_in_flight: false,
            film_thumbnails: None,
            custom_luts: scan_custom_luts_in_dir(&user_luts_dir()),
            npu_probe: probe_npu_runtime(),
            model_pack_status: inspect_model_pack(&ai_models_dir()),
            model_download_in_flight: false,
            pro_model_download_in_flight: false,
            model_download_status: None,
            denoised_preview_cache: None,
            denoise_in_flight: None,
            denoise_status: None,
            retinex_on_demand_in_flight: false,
            retinex_status: None,
            focus_handle,
            config,
            state: ViewerState::default(),
            gallery,
            current_dir: None,
            scan: scan::ScanState::default(),
            cache,
            vram: VramWindow::new(6),
            retired_images: TextureRetirementQueue::new(),
            thumb_images: BoundedThumbAtlas::new(256),
            current_photo: None,
            pending_full_adjustment: None,
            full_res_frame: None,
            full_res_source_frame: None,
            full_res_adjusted_fp: None,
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
            export_limiter: crate::app::file_ops::ExportRateLimiter::default(),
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
            canvas_origin: (7.0, 51.0),
            canvas_size: (1266.0, 680.0),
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
            adjust_auto_hid_filmstrip: false,
            left_arrow_hover: PresenceAnim::closed(),
            right_arrow_hover: PresenceAnim::closed(),
            active_tooltip: None,
            video_hud_presence: PresenceAnim::opened().with_config(SpringConfig::gentle()),
            video_hud_hovered: false,
            last_video_activity_at: Instant::now(),
            video_hover_ratio: None,
            video_center_osd: None,
            video_click_pending: false,
            fullscreen_chrome_presence: PresenceAnim::closed().with_config(SpringConfig::snappy()),
            fullscreen_chrome_hovered: false,
            active_menu: ActiveMenu::None,
            menu_presence: PresenceAnim::closed().with_config(MotionToken::Menu.spring_config()),
            active_submenu: ActiveSubmenu::None,
            submenu_presence: PresenceAnim::closed().with_config(MotionToken::Menu.spring_config()),
            submenu_safe_triangle: None,
            context_menu_pos: (0.0, 0.0),
            filmstrip_presence,
            inspector_presence: PresenceAnim::closed().with_config(MotionToken::Drawer.spring_config()),
            settings_presence: PresenceAnim::closed().with_config(MotionToken::Modal.spring_config()),
            shortcuts_presence: PresenceAnim::closed().with_config(MotionToken::Modal.spring_config()),
            first_run_presence,
            rename_presence: PresenceAnim::closed().with_config(MotionToken::Modal.spring_config()),
            delete_confirm_presence: PresenceAnim::closed().with_config(MotionToken::Menu.spring_config()),
            pending_delete_confirm: None,
            skip_delete_confirm_session: false,
            toast: ToastState::default(),
            pending_settings_undo: None,
            first_run_preset: AssocPreset::AllWithRaw,
            editors,
            assoc_statuses: Vec::new(),
            rename_buffer: RenameTextBuffer::default(),
            rename_error: None,
            settings_tab: SettingsTab::DragAndPair,
            settings_tab_anim: TabSlideTransition::new(SettingsTab::DragAndPair.index()),
            settings_tab_bounds: Arc::new(Mutex::new([(0.0, 0.0); 5])),
            settings_tab_bar_left: Arc::new(Mutex::new(0.0)),
            config_persistence,
            clear_cache_confirm_until: None,
            update_guard: crate::tasks::update_tasks::UpdateTaskGuard::default(),
            pending_update_release: None,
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

    pub(crate) fn is_scanning(&self) -> bool {
        self.scan.scanning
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

    pub fn ui_snapshot(&self) -> UiSnapshot {
        UiSnapshot {
            in_gallery: self.is_gallery_mode(),
            editing_text: self.active_text_input != ActiveTextInput::None
                && (self.settings_presence.is_open()
                    || (self.active_text_input == ActiveTextInput::AdjustAiPrompt
                        && self.adjust_presence.is_open())),
            wb_eyedropper_active: self.adjustment.wb_eyedropper_active,
            delete_confirm_open: self.delete_confirm_presence.is_open(),
            rename_open: self.rename_presence.is_open(),
            settings_open: self.settings_presence.is_open(),
            shortcuts_open: self.shortcuts_presence.is_open(),
            first_run_open: self.first_run_presence.is_open(),
            submenu_open: self.submenu_presence.is_open(),
            menu_open: self.menu_presence.is_open(),
            menu_is_context: matches!(
                self.active_menu,
                ActiveMenu::ContextMenu | ActiveMenu::GalleryContextMenu
            ),
            export_popover_open: self.adjustment.export_popover_open,
            adjust_drawer_open: self.adjust_presence.is_open(),
            inspector_drawer_open: self.inspector_presence.is_open(),
            compare_active: self.state.compare.is_some(),
            gallery_has_selection: !self.gallery.selected_entries.is_empty(),
            gallery_has_type_ahead: !self.gallery.type_ahead.is_empty(),
            is_fullscreen: self.is_fullscreen,
            can_return_to_gallery: self.current_dir.is_some() || !self.state.entries.is_empty(),
        }
    }

    pub fn has_blocking_overlay(&self) -> bool {
        OverlayTransitionCoordinator::is_blocking_input(&self.ui_snapshot())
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


    /// Marks configuration dirty for debounced background persistence (zero UI-thread disk IO,
    /// with visible error Toast on failure and guaranteed sync flush on window close).
    pub fn persist_config(&mut self) {
        self.config_persistence.mark_dirty();
    }

    pub(crate) fn flush_config_async(&mut self, cx: &mut Context<Self>) {
        let cfg = self.config.clone();
        let tx = self.config_persistence.sender();
        cx.background_spawn(async move {
            let res = save_config(&cfg).map_err(|e| e.to_string());
            let _ = tx.send(res);
        })
        .detach();
    }

    pub fn show_toast(&mut self, msg: impl Into<String>, accent: Option<gpui::Rgba>, cx: &mut Context<Self>) {
        self.pending_settings_undo = None;
        self.toast.show(msg, Duration::from_millis(1900), accent);
        cx.notify();
    }

    pub fn show_undo_toast(
        &mut self,
        msg: impl Into<String>,
        undo: SettingsUndoAction,
        cx: &mut Context<Self>,
    ) {
        self.pending_settings_undo = Some(undo);
        let accent = Some(self.palette().accent);
        self.toast
            .show_with_action(msg, "撤销", Duration::from_millis(4500), accent);
        cx.notify();
    }

    fn render_toast_pill(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let action_btn = self
            .toast
            .action_label
            .clone()
            .filter(|_| self.pending_settings_undo.is_some())
            .map(|label| {
                let accent = palette.accent;
                let hover_bg = palette.accent_soft;
                let fg = if palette.is_dark {
                    gpui::rgb(0xC4B5FD)
                } else {
                    palette.accent
                };
                div()
                    .id("toast-undo-action")
                    .occlude()
                    .flex_shrink_0()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(999.0))
                    .bg(with_alpha(accent, 0.16))
                    .border_1()
                    .border_color(with_alpha(accent, 0.45))
                    .text_size(px(11.5))
                    .text_color(fg)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.apply_settings_undo(cx);
                    }))
                    .child(label)
                    .into_any_element()
            });
        self.toast.render_with_action(palette, action_btn)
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
        self.active_tooltip = None;
        if self.active_menu == menu && self.menu_presence.is_open() {
            self.close_menus(cx);
            return;
        }
        self.toast.dismiss();
        self.active_menu = menu;
        self.active_submenu = ActiveSubmenu::None;
        self.submenu_presence.close();
        // Keep current spring progress & velocity for interruptible mid-exit re-opening!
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
        // Preserve live spring momentum when gliding across submenu triggers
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

    /// Single authoritative Escape handler shared across both Gallery and Viewer modes.
    pub fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match resolve_escape_action(&self.ui_snapshot()) {
            EscapeAction::CancelDeleteConfirm => self.cancel_pending_delete(cx),
            EscapeAction::CloseRename => {
                self.rename_presence.close();
                cx.notify();
            }
            EscapeAction::DismissTextInput => {
                self.active_text_input = ActiveTextInput::None;
                cx.notify();
            }
            EscapeAction::CancelWbEyedropper => {
                self.adjustment.wb_eyedropper_active = false;
                cx.notify();
            }
            EscapeAction::CloseSubmenu => {
                self.submenu_presence.close();
                self.submenu_safe_triangle = None;
                cx.notify();
            }
            EscapeAction::CloseMenu => self.close_menus(cx),
            EscapeAction::CloseSettings => self.close_settings_modal(cx),
            EscapeAction::CloseShortcuts => {
                self.shortcuts_presence.close();
                cx.notify();
            }
            EscapeAction::CloseFirstRun => {
                self.config.first_run_prompt_completed = true;
                self.config.smart_color_engine_chosen = true;
                self.persist_config();
                self.first_run_presence.close();
                cx.notify();
            }
            EscapeAction::CloseExportPopover => {
                self.adjustment.export_popover_open = false;
                cx.notify();
            }
            EscapeAction::CloseAdjustDrawer => self.close_adjust_drawer(cx),
            EscapeAction::CloseInspector => {
                self.inspector_presence.close();
                cx.notify();
            }
            EscapeAction::ExitCompare => self.toggle_compare_2up(cx),
            EscapeAction::ClearGallerySelection => {
                self.gallery.clear_selection();
                cx.notify();
            }
            EscapeAction::ClearGalleryTypeAhead => {
                self.gallery.type_ahead.clear();
                self.gallery.type_ahead_at = None;
                cx.notify();
            }
            EscapeAction::ExitFullscreen => {
                window.toggle_fullscreen();
                self.is_fullscreen = false;
                cx.notify();
            }
            EscapeAction::ReturnToGallery => self.return_to_gallery(cx),
            EscapeAction::Noop => {}
        }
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
                        self.last_video_activity_at = Instant::now();
                        self.video_hud_presence.open();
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
        for err in self.config_persistence.drain_errors() {
            log::error!("保存配置失败: {err}");
            self.show_toast(format!("保存设置失败：{err}"), None, cx);
            dirty = true;
        }
        if let Some(until) = self.clear_cache_confirm_until
            && Instant::now() >= until
        {
            self.clear_cache_confirm_until = None;
            dirty = true;
        }

        dirty |= self.poll_video_playback(cx);

        if let Some(since) = self.window_bounds_dirty_since
            && since.elapsed() >= Duration::from_millis(500)
        {
            self.window_bounds_dirty_since = None;
            self.persist_config();
        }
        if self.config_persistence.should_flush() {
            self.config_persistence.take_dirty();
            self.flush_config_async(cx);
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

        if let Some(due) = self.full_res_debounce_at
            && Instant::now() >= due
            && self.adjust_slider_dragging.is_none()
            && self.curve_point_dragging.is_none()
        {
            self.full_res_debounce_at = None;
            self.apply_adjustment_full_background(false, cx);
            dirty = true;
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
        animating |= self.adjust_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.settings_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.settings_tab_anim.tick(dt, rm);
        animating |= self.shortcuts_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.first_run_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.rename_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.delete_confirm_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.left_arrow_hover.tick_with_reduced_motion(dt, rm);
        animating |= self.right_arrow_hover.tick_with_reduced_motion(dt, rm);
        animating |= self.video_hud_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.fullscreen_chrome_presence.tick_with_reduced_motion(dt, rm);
        animating |= self.toast.tick(dt);
        animating |= self.tick_gallery(dt);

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
            let vstate = self.video_player.state();
            let idle_ms = self.last_video_activity_at.elapsed().as_millis() as u64;
            if should_auto_hide_video_hud(
                vstate,
                self.video_hud_hovered,
                self.has_blocking_overlay(),
                idle_ms,
            ) && self.video_hud_presence.is_open()
            {
                self.video_hud_presence.close();
                animating = true;
            } else if should_keep_video_hud_open(vstate) && !self.video_hud_presence.is_open() {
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
        if self.pending_nav_since.is_some()
            || (self.is_gallery_mode() && self.cache.gallery_pending_count() > 0)
        {
            let mut changed = self.drain_cache_events(cx);
            if self.pending_nav_since.is_some() {
                changed |= self.poll_video_playback(cx);
                let _ = self.update_loading_preview(changed);
                if self.pending_nav_since.is_some() {
                    animating = true;
                }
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

        // If Rename modal or any AI/Adjust text input is focused, route editing keys cleanly
        let is_rename_active = self.rename_presence.is_open();
        let is_custom_text_active = !is_rename_active
            && self.active_text_input != ActiveTextInput::None
            && (self.settings_presence.is_open()
                || (self.active_text_input == ActiveTextInput::AdjustAiPrompt
                    && self.adjust_presence.is_open()));

        if is_rename_active || is_custom_text_active {
            if self
                .active_text_buffer()
                .is_some_and(|b| b.marked_utf16_range().is_some())
            {
                cx.propagate();
                return;
            }
            match key {
                "escape" => {
                    cx.stop_propagation();
                    if is_rename_active {
                        self.rename_presence.close();
                    } else {
                        self.active_text_input = ActiveTextInput::None;
                    }
                    cx.notify();
                }
                "enter" => {
                    cx.stop_propagation();
                    if is_rename_active {
                        self.confirm_rename(cx);
                    } else if self.active_text_input == ActiveTextInput::AdjustAiPrompt {
                        self.active_text_input = ActiveTextInput::None;
                        self.run_cloud_ai_retouch(cx);
                    } else {
                        self.sync_active_text_input_to_config();
                        self.active_text_input = ActiveTextInput::None;
                        cx.notify();
                    }
                }
                "a" if ctrl => {
                    cx.stop_propagation();
                    if let Some(buf) = self.active_text_buffer_mut() {
                        buf.select_all();
                    }
                    cx.notify();
                }
                "c" if ctrl => {
                    cx.stop_propagation();
                    if let Some(buf) = self.active_text_buffer() {
                        let sel = if buf.has_selection() {
                            buf.selected_text().to_owned()
                        } else {
                            buf.text().to_owned()
                        };
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(sel);
                        }
                    }
                }
                "x" if ctrl => {
                    cx.stop_propagation();
                    if let Some(buf) = self.active_text_buffer_mut()
                        && buf.has_selection()
                    {
                        let sel = buf.selected_text().to_owned();
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(sel);
                        }
                        buf.backspace();
                        self.sync_active_text_input_to_config();
                        cx.notify();
                    }
                }
                "backspace" => {
                    cx.stop_propagation();
                    if let Some(buf) = self.active_text_buffer_mut() {
                        buf.backspace();
                    }
                    self.sync_active_text_input_to_config();
                    cx.notify();
                }
                "delete" => {
                    cx.stop_propagation();
                    if let Some(buf) = self.active_text_buffer_mut() {
                        buf.delete_forward();
                    }
                    self.sync_active_text_input_to_config();
                    cx.notify();
                }
                "left" => {
                    cx.stop_propagation();
                    if let Some(buf) = self.active_text_buffer_mut() {
                        buf.move_left_ext(shift);
                    }
                    cx.notify();
                }
                "right" => {
                    cx.stop_propagation();
                    if let Some(buf) = self.active_text_buffer_mut() {
                        buf.move_right_ext(shift);
                    }
                    cx.notify();
                }
                "home" => {
                    cx.stop_propagation();
                    if let Some(buf) = self.active_text_buffer_mut() {
                        buf.move_home_ext(shift);
                    }
                    cx.notify();
                }
                "end" => {
                    cx.stop_propagation();
                    if let Some(buf) = self.active_text_buffer_mut() {
                        buf.move_end_ext(shift);
                    }
                    cx.notify();
                }
                "v" if ctrl => {
                    cx.stop_propagation();
                    if let Ok(mut cb) = arboard::Clipboard::new()
                        && let Ok(text) = cb.get_text()
                    {
                        let cleaned = text.replace(['\r', '\n'], " ");
                        if let Some(buf) = self.active_text_buffer_mut() {
                            buf.insert_str(&cleaned);
                        }
                        self.sync_active_text_input_to_config();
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

        // Settings modal keyboard navigation (Left/Right or Up/Down smoothly glide across tabs; Esc closes)
        if self.settings_presence.is_open() {
            match key {
                "escape" => {
                    cx.stop_propagation();
                    self.handle_escape(window, cx);
                }
                "left" | "up" if !ctrl && !shift && !ev.keystroke.modifiers.alt => {
                    cx.stop_propagation();
                    self.step_settings_tab(-1, cx);
                }
                "right" | "down" if !ctrl && !shift && !ev.keystroke.modifiers.alt => {
                    cx.stop_propagation();
                    self.step_settings_tab(1, cx);
                }
                _ => {}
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

        if self.is_gallery_mode() {
            self.handle_gallery_key_down(ev, window, cx);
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
                self.handle_escape(window, cx);
            }
            "z" if ctrl && !shift && has_photo && !is_video && self.adjust_presence.is_open() => {
                self.undo_adjustment(cx);
            }
            "z" if ctrl && shift && has_photo && !is_video && self.adjust_presence.is_open() => {
                self.redo_adjustment(cx);
            }
            "y" if ctrl && has_photo && !is_video && self.adjust_presence.is_open() => {
                self.redo_adjustment(cx);
            }
            "\\" if !ctrl && has_photo && !is_video && self.adjust_presence.is_open() => {
                self.toggle_adjust_compare_original(cx);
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
                self.toggle_inspector_drawer(cx);
            }
            "a" if !ctrl && has_photo => {
                self.toggle_adjust_drawer(cx);
            }
            "g" if !ctrl
                && !shift
                && !ev.keystroke.modifiers.alt
                && (self.current_dir.is_some() || !self.state.entries.is_empty()) =>
            {
                self.return_to_gallery(cx);
            }
            "g" if !ctrl && shift && has_photo => {
                self.video_auto_hid_filmstrip = false;
                self.adjust_auto_hid_filmstrip = false;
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
            "o" if ctrl && shift => self.open_folder_picker(cx),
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
        let mode = if self.is_gallery_mode()
            || self.has_blocking_overlay()
            || self.outbound_drag_active
        {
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

            let in_canvas = px_x >= self.canvas_origin.0
                && px_x < self.canvas_origin.0 + self.canvas_size.0
                && px_y >= self.canvas_origin.1
                && px_y < self.canvas_origin.1 + self.canvas_size.1;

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
        self.active_text_buffer().is_some()
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let buf = self.active_text_buffer()?;
        let (text, adj) = buf.text_for_utf16_range(range);
        *adjusted_range = Some(adj);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let buf = self.active_text_buffer()?;
        Some(UTF16Selection {
            range: buf.selected_utf16_range(),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.active_text_buffer()?.marked_utf16_range()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(buf) = self.active_text_buffer_mut() {
            buf.unmark();
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(buf) = self.active_text_buffer_mut() else {
            return;
        };
        buf.replace_text_utf16(range, text);
        self.sync_active_text_input_to_config();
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
        let Some(buf) = self.active_text_buffer_mut() else {
            return;
        };
        buf.replace_and_mark_utf16(range, new_text, new_selected_range);
        self.sync_active_text_input_to_config();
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
        Some(self.active_text_buffer().map_or(0, RenameTextBuffer::utf16_len))
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(buf) = self.active_text_buffer_mut() {
            buf.set_selected_utf16_range(range_utf16);
            cx.notify();
        }
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.active_text_buffer().map_or(0, RenameTextBuffer::utf16_len))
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

        let in_gallery = self.is_gallery_mode();
        let tp = self.view_transition_progress();
        let is_transitioning = self.is_view_transitioning();
        let fullscreen_viewer = self.is_fullscreen && !in_gallery && !is_transitioning;
        let show_chrome = in_gallery
            || is_transitioning
            || !self.is_fullscreen
            || self.fullscreen_chrome_presence.should_render()
            || self.has_blocking_overlay();
        let top_h = if show_chrome { 48.0 } else { 0.0 };
        let bottom_h = if show_chrome { 40.0 } else { 0.0 };
        let sidebar_allowed = vp_w >= 760.0 && !fullscreen_viewer;
        let sidebar_w = if sidebar_allowed {
            self.gallery.sidebar_presence.progress() * 212.0
        } else {
            0.0
        };
        let (card_inset_x, card_inset_top, card_inset_v) = if fullscreen_viewer {
            (0.0, 0.0, 0.0)
        } else {
            (7.0, 3.0, 10.0)
        };
        let content_w = (vp_w - sidebar_w - card_inset_x * 2.0).max(240.0);
        let content_h = (vp_h - top_h - card_inset_v - bottom_h).max(180.0);
        let filmstrip_h =
            if show_chrome && (!in_gallery || is_transitioning) && !self.state.entries.is_empty() {
                self.filmstrip_presence.progress() * 94.0
            } else {
                0.0
            };
        let right_drawer_w = if !in_gallery {
            (self.inspector_presence.progress() * 326.0)
                .max(self.adjust_presence.progress() * 336.0)
        } else {
            0.0
        };
        self.canvas_origin = (sidebar_w + card_inset_x, top_h + card_inset_top);
        self.canvas_size = (
            (content_w - right_drawer_w).max(240.0),
            (content_h - filmstrip_h).max(160.0),
        );

        let palette = self.palette();
        let modal_overlay_visible = OverlayTransitionCoordinator::toast_above_modals_including_exiting(
            &self.ui_snapshot(),
            toast_should_render_above_modals(
                self.settings_presence.should_render(),
                self.shortcuts_presence.should_render(),
                self.first_run_presence.should_render(),
                self.rename_presence.should_render() || self.delete_confirm_presence.should_render(),
            ),
        );
        let video_controls_visible = self.current_video_path().is_some()
            && self.state.compare.is_none()
            && self.current_photo.is_some()
            && self.video_hud_presence.should_render();
        let adjust_pill_visible = self.adjust_presence.is_open()
            && self.current_video_path().is_none()
            && self.current_photo.is_some()
            && !modal_overlay_visible;
        let bottom_toast_offset = compute_toast_bottom_offset(
            !in_gallery
                && show_chrome
                && self.filmstrip_presence.should_render()
                && !self.state.entries.is_empty(),
            filmstrip_h,
            !in_gallery && video_controls_visible,
        ) + if !in_gallery && adjust_pill_visible {
            46.0
        } else {
            0.0
        };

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
            } else if !in_gallery
                && let Some(idx) = self.filmstrip_hovered_index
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

        let root_hand_cursor = self.slider_dragging
            || self.filmstrip_scrollbar_dragging
            || self.adjust_slider_dragging.is_some()
            || self.curve_point_dragging.is_some()
            || self.gallery.thumb_slider_dragging
            || self.gallery.scrollbar_dragging;

        let gallery_transition_el = self.render_gallery_transition();

        div()
            .id("lumaview-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(if fullscreen_viewer {
                palette.canvas_bg
            } else {
                palette.outer_bg
            })
            .text_color(palette.text_primary)
            .when(root_hand_cursor, |el| el.cursor_pointer())
            .on_key_down(cx.listener(Self::handle_key_down))
            // Mouse side buttons (Back / Forward): instant Viewer -> Gallery return & folder history!
            .on_mouse_down(
                MouseButton::Navigate(gpui::NavigationDirection::Back),
                cx.listener(|this, _, _window, cx| {
                    if this.has_blocking_overlay() {
                        return;
                    }
                    if this.is_gallery_mode() {
                        this.gallery_go_back(cx);
                    } else if this.current_dir.is_some() || !this.state.entries.is_empty() {
                        this.return_to_gallery(cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui::NavigationDirection::Forward),
                cx.listener(|this, _, _window, cx| {
                    if this.has_blocking_overlay() {
                        return;
                    }
                    if this.is_gallery_mode() {
                        this.gallery_go_forward(cx);
                    }
                }),
            )
            // Global mouse-move & mouse-up capture for gallery, filmstrip drag/scrollbar, zoom slider,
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

                // -1. Gallery thumbnail slider, scrollbar scrub, marquee box selection & drag-out
                if this.is_gallery_mode() {
                    if this.gallery.thumb_slider_dragging {
                        this.apply_gallery_thumb_slider_drag(x, false, cx);
                        return;
                    }
                    if this.gallery.scrollbar_dragging {
                        this.apply_gallery_scrollbar_scrub(y, cx);
                        return;
                    }
                    if this.gallery.marquee_origin_window.is_some() {
                        this.update_gallery_marquee((x, y), cx);
                        return;
                    }
                    if let Some(cand) = this.gallery.card_drag_candidate
                        && exceeds_drag_threshold(cand.origin, (x, y))
                    {
                        this.gallery.card_drag_candidate = None;
                        this.gallery.pressed_entry = None;
                        this.trigger_drag_out_for_gallery_selection(cand.entry_idx, cx);
                        return;
                    }
                    return;
                }

                // 0. Adjustment drawer slider & tone curve scrubbing
                if let Some(pt_idx) = this.curve_point_dragging {
                    this.update_curve_point_from_pos(pt_idx, x, y, cx);
                    return;
                }
                if let Some(action) = this.adjust_slider_dragging {
                    this.update_adjust_slider_from_x(action, x, cx);
                    return;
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

                // 3. Floating edge arrows (strictly inside unified canvas rect, narrow 9% band,
                //    never stuck open when cursor enters sidebar/Inspector or during panning!)
                let (cx0, cy0) = this.canvas_origin;
                let cw = this.canvas_size.0.max(200.0);
                let in_canvas_y = y > cy0 && y < cy0 + this.canvas_size.1;
                let edge_band = (cw * 0.09).clamp(48.0, 108.0);
                let allow_arrows = in_canvas_y
                    && x >= cx0
                    && x < cx0 + cw
                    && this.state.entries.len() > 1
                    && !this.has_blocking_overlay()
                    && !this.canvas_dragging
                    && !this.slider_dragging
                    && !this.video_player.is_scrubbing();
                let show_left = allow_arrows && x < cx0 + edge_band;
                let show_right = allow_arrows && x > (cx0 + cw - edge_band) && x < cx0 + cw;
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
                    let finished_slider_action = this.adjust_slider_dragging.take();
                    let finished_curve_drag = this.curve_point_dragging.take().is_some();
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
                    if let Some(action) = finished_slider_action {
                        this.after_adjust_slider_committed(action, cx);
                    } else if finished_curve_drag {
                        this.schedule_live_adjustment_preview(false, cx);
                        this.schedule_debounced_full_res();
                    }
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
                    this.video_click_pending = false;
                    this.finish_gallery_pointer_interactions(cx);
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
                    if first.is_dir() {
                        this.navigate_folder_with_history(first.clone(), cx);
                    } else {
                        this.open_path(first, cx);
                    }
                }
            }))
            // 1. Unified 48px Titlebar (pixel-locked across both Gallery & Viewer modes)
            .when(show_chrome, |el| {
                el.child(self.render_titlebar(&palette, window.is_maximized(), cx))
            })
            // 2. Unified Workspace Row: shared animated Left Sidebar + unified rounded darkroom frame
            .child(
                div()
                    .id("unified-shell-body")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .when(
                        sidebar_allowed && self.gallery.sidebar_presence.should_render(),
                        |row| row.child(self.render_gallery_sidebar(&palette, cx)),
                    )
                    .child(
                        div()
                            .id("unified-content-card")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .bg(palette.canvas_bg)
                            .when(!fullscreen_viewer, |card| {
                                card.m(px(6.0))
                                    .mt(px(2.0))
                                    .rounded(px(12.0))
                                    .border_1()
                                    .border_color(palette.border_subtle)
                            })
                            // Stacked cross-fade viewport (active target mounts on top for instant input)
                            .child({
                                let show_gallery_layer = in_gallery || is_transitioning;
                                let show_viewer_layer = !in_gallery || is_transitioning;
                                let gallery_el = show_gallery_layer.then(|| {
                                    div()
                                        .id("unified-gallery-layer")
                                        .absolute()
                                        .inset_0()
                                        .opacity(1.0 - tp)
                                        .child(self.render_gallery_viewport(&palette, cx))
                                });
                                let viewer_el = show_viewer_layer.then(|| {
                                    div()
                                        .id("unified-viewer-layer")
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .flex_col()
                                        .bg(palette.canvas_bg)
                                        .opacity(tp)
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_h_0()
                                                .relative()
                                                .flex()
                                                .overflow_hidden()
                                                .child(self.render_canvas(&palette, cx))
                                                .when(
                                                    self.inspector_presence.should_render()
                                                        || self.adjust_presence.should_render(),
                                                    |el| {
                                                        let inspector_vis =
                                                            self.inspector_presence.should_render();
                                                        let adjust_vis =
                                                            self.adjust_presence.should_render();
                                                        let mut slot = div()
                                                            .id("shared-right-drawer-slot")
                                                            .w(px(right_drawer_w))
                                                            .h_full()
                                                            .flex_shrink_0()
                                                            .relative()
                                                            .overflow_hidden();
                                                        if inspector_vis && adjust_vis {
                                                            // Cross-swap inside one stable right slot (zero 662px double-squeeze!)
                                                            let insp_layer = div()
                                                                .absolute()
                                                                .top_0()
                                                                .bottom_0()
                                                                .right_0()
                                                                .child(
                                                                    self.render_inspector(
                                                                        &palette, cx,
                                                                    ),
                                                                );
                                                            let adj_layer = div()
                                                                .absolute()
                                                                .top_0()
                                                                .bottom_0()
                                                                .right_0()
                                                                .child(
                                                                    self.render_adjust_drawer(
                                                                        &palette, cx,
                                                                    ),
                                                                );
                                                            if self.adjust_presence.is_open() {
                                                                slot = slot
                                                                    .child(insp_layer)
                                                                    .child(adj_layer);
                                                            } else {
                                                                slot = slot
                                                                    .child(adj_layer)
                                                                    .child(insp_layer);
                                                            }
                                                        } else if inspector_vis {
                                                            slot = slot.child(
                                                                self.render_inspector(&palette, cx),
                                                            );
                                                        } else if adjust_vis {
                                                            slot = slot.child(
                                                                self.render_adjust_drawer(
                                                                    &palette, cx,
                                                                ),
                                                            );
                                                        }
                                                        el.child(slot)
                                                    },
                                                )
                                                .when(adjust_pill_visible, |el| {
                                                    let right_w =
                                                        336.0 * self.adjust_presence.progress();
                                                    el.child(
                                                        div()
                                                            .absolute()
                                                            .bottom(px(14.0))
                                                            .left_0()
                                                            .right(px(right_w))
                                                            .flex()
                                                            .justify_center()
                                                            .child(
                                                                self.render_canvas_adjust_pill(
                                                                    &palette, cx,
                                                                ),
                                                            ),
                                                    )
                                                }),
                                        )
                                        .when(
                                            show_chrome
                                                && self.filmstrip_presence.should_render()
                                                && !self.state.entries.is_empty(),
                                            |el| el.child(self.render_filmstrip(&palette, cx)),
                                        )
                                });

                                let mut stack = div()
                                    .id("unified-viewport-stack")
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .relative()
                                    .overflow_hidden();
                                if in_gallery {
                                    if let Some(v) = viewer_el {
                                        stack = stack.child(v);
                                    }
                                    if let Some(g) = gallery_el {
                                        stack = stack.child(g);
                                    }
                                } else {
                                    if let Some(g) = gallery_el {
                                        stack = stack.child(g);
                                    }
                                    if let Some(v) = viewer_el {
                                        stack = stack.child(v);
                                    }
                                }
                                stack
                            })
                            // 3. Unified 40px Status & Scale Control Bar
                            .when(show_chrome, |card| {
                                card.child(self.render_statusbar(&palette, cx))
                            }),
                    ),
            )
            // 4. Spring-driven shared-element Gallery <-> Viewer flying photo overlay
            .when_some(gallery_transition_el, |el, tr_el| el.child(tr_el))
            // 5. Floating animated Toast / OSD capsule (centered strictly over the canvas,
            //    excluding any open right drawer so it never overlaps the Save button!)
            .when_some(
                (!modal_overlay_visible)
                    .then(|| self.render_toast_pill(&palette, cx))
                    .flatten(),
                |el, toast_pill| {
                    let right_drawer_w = if self.adjust_presence.should_render() {
                        336.0 * self.adjust_presence.progress()
                    } else if self.inspector_presence.should_render() {
                        326.0 * self.inspector_presence.progress()
                    } else {
                        0.0
                    };
                    el.child(
                        div()
                            .absolute()
                            .bottom(px(bottom_toast_offset))
                            .left_0()
                            .right(px(right_drawer_w))
                            .px(px(16.0))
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
                    .then(|| self.render_toast_pill(&palette, cx))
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
                let toast_active = !modal_overlay_visible && self.toast.presence.should_render();
                let (label, shortcut, anchor_x, top_y) = match tip {
                    FloatingTip::Button { label, shortcut } => {
                        let (px_x, px_y) = self.pointer_pos;
                        // Keep tooltips below cursor across both titlebar AND right-drawer top bar,
                        // and lift cleanly above an active bottom Toast so tooltip & toast NEVER overlap!
                        let mut ty = if px_y < 156.0 {
                            (px_y + 24.0).min(vp_h - 36.0)
                        } else {
                            (px_y - 42.0).max(54.0)
                        };
                        if toast_active {
                            let toast_top = vp_h - bottom_toast_offset - 36.0;
                            if ty + 32.0 > toast_top && ty < toast_top + 40.0 {
                                ty = (toast_top - 40.0).max(54.0);
                            }
                        }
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
        let bounds_dirty = self.window_bounds_dirty_since.take().is_some();
        self.config_persistence
            .flush_sync_if_dirty(&self.config, bounds_dirty);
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
