//! Root GPUI application entity orchestrating core state, 4-tier cache, 120Hz animations,
//! native Windows drag-out copy, file associations, and all UI views.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    Context, ExternalPaths, FocusHandle, Focusable, KeyDownEvent, Render, RenderImage, Window, div,
    px,
};
use image::{Frame, RgbaImage};
use lumaview_cache::vram::VramWindow;
use lumaview_cache::{CacheEngine, CacheEvent};
use lumaview_codec::analyze::{
    HistogramData, build_clipping_overlay, build_focus_peaking_overlay,
};
use lumaview_codec::metadata::PhotoMetadata;
use lumaview_codec::raw_preview::export_embedded_jpg_to_temp;
use lumaview_codec::transform::{apply_transform_bgra, save_visible_image};
use lumaview_codec::{DecodeSource, DecodedFrame};
use lumaview_core::config::{
    AppConfig, ThemeMode, disk_cache_db_path, save_config, temp_drag_export_dir,
};
use lumaview_core::formats::{
    CameraBrandHint, all_supported_extensions, common_image_extensions,
};
use lumaview_core::scanner::{
    ActiveLayer, PhotoEntry, find_entry_index, scan_directory,
};
use lumaview_core::state::{
    CompareModeState, ResolvedDragTarget, TransformState, ViewerState,
    resolve_delete_targets, resolve_drag_targets, resolve_open_with_target, resolve_rename_targets,
    validate_windows_stem,
};
use lumaview_platform_win::associations::{
    AssociationScope, ExtensionAssocStatus, open_windows_default_apps_page,
    query_association_status, register_file_associations,
};
use lumaview_platform_win::display::{
    atomic_rename_batch, move_to_recycle_bin, read_primary_monitor_icc,
};
use lumaview_platform_win::drag::start_copy_drag;
use lumaview_platform_win::editors::{
    ExternalEditor, discover_installed_editors, launch_editor, open_windows_open_with_dialog,
};
use lumaview_platform_win::single_instance::SingleInstanceServer;
use smallvec::SmallVec;

use crate::components::toast::ToastState;
use crate::motion::{AdaptiveFlipTimer, PresenceAnim, SpringConfig, SpringState};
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
    pub thumb_images: HashMap<PathBuf, Arc<RenderImage>>,
    pub current_photo: Option<RenderedPhoto>,
    pub prev_photo_fade: Option<(Arc<RenderImage>, f32)>,
    pub compare_left_photo: Option<RenderedPhoto>,
    pub current_metadata: Option<(PhotoMetadata, HistogramData, f32)>,
    pub compare_left_metadata: Option<(PhotoMetadata, HistogramData, f32)>,
    pub per_photo_transforms: HashMap<PathBuf, TransformState>,
    pub last_decode_error: Option<(String, bool)>,
    pub pending_nav_since: Option<Instant>,
    pub ipc_server: Option<SingleInstanceServer>,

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
    pub canvas_dragging: bool,
    pub drag_origin: Option<(f32, f32)>,
    pub drag_pan_start: (f32, f32),
    pub drag_out_dispatched: bool,
    pub pending_thumb_drag: Option<(PathBuf, usize, (f32, f32))>,
    pub slider_dragging: bool,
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
    pub rename_input: String,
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

        let mut app = Self {
            focus_handle,
            config,
            state: ViewerState::default(),
            current_dir: None,
            cache,
            vram: VramWindow::new(6),
            thumb_images: HashMap::new(),
            current_photo: None,
            prev_photo_fade: None,
            compare_left_photo: None,
            current_metadata: None,
            compare_left_metadata: None,
            per_photo_transforms: HashMap::new(),
            last_decode_error: None,
            pending_nav_since: None,
            ipc_server,
            focus_peaking: false,
            clipping_warning: false,
            slideshow_running: false,
            last_slideshow_tick: Instant::now(),
            zoom_fit_mode: true,
            zoom_spring: SpringState::new(1.0),
            pan_x: SpringState::new(0.0),
            pan_y: SpringState::new(0.0),
            pan_velocity: (0.0, 0.0),
            canvas_dragging: false,
            drag_origin: None,
            drag_pan_start: (0.0, 0.0),
            drag_out_dispatched: false,
            pending_thumb_drag: None,
            slider_dragging: false,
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
            rename_input: String::new(),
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
                self.current_dir = Some(dir);
                self.state.entries = entries;
                self.state.compare = None;
                self.compare_left_photo = None;
                self.compare_left_metadata = None;
                let idx = target_file
                    .as_deref()
                    .and_then(|t| find_entry_index(&self.state.entries, t))
                    .unwrap_or(0);
                if !self.state.entries.is_empty() {
                    self.navigate_to(idx, false, cx);
                } else {
                    self.current_photo = None;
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
        self.last_decode_error = None;
        self.pending_nav_since = Some(Instant::now());

        let true_raw = self.state.active_layer == ActiveLayer::RawTrueSensor;
        let active_path = self
            .state
            .current_entry()
            .map(|e| e.path_for_layer(self.state.active_layer).to_path_buf());
        if let Some(p) = &active_path {
            self.state.transform = self.per_photo_transforms.get(p).copied().unwrap_or_default();
            self.current_metadata = self.cache.get_metadata(p);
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
            self.trigger_page_transition(delta, true);
            self.filmstrip_scroll_x.set_target(right_idx as f32 * 98.0);
            self.cache.update_navigation(
                right_idx,
                delta,
                &self.state.entries,
                gen_id,
                self.display_max_edge(),
                false,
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
                self.prev_photo_fade = Some((Arc::clone(&cur.render_image), 0.75));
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
        let Some(entry) = self.state.current_entry() else {
            return;
        };
        let key_path = entry.path_for_layer(self.state.active_layer).to_path_buf();
        op(&mut self.state.transform);
        self.per_photo_transforms
            .insert(key_path, self.state.transform);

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
        self.rebuild_current_rendered_image();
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
            self.compare_left_photo = None;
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
        cx.notify();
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
        let layer = if self.state.current_entry().is_some_and(|e| e == entry) {
            self.state.active_layer
        } else {
            entry.default_layer()
        };
        let target = resolve_drag_targets(entry, layer, &self.config);
        let label = target.label();
        self.show_toast(
            format!("拖拽复制：{label}"),
            Some(self.palette().accent),
            cx,
        );

        let files_res: Result<Vec<PathBuf>, String> = match target {
            ResolvedDragTarget::PhysicalFiles(paths) => Ok(paths),
            ResolvedDragTarget::ExtractEmbeddedJpgFromRaw(raw_path) => {
                export_embedded_jpg_to_temp(&raw_path, &temp_drag_export_dir())
                    .map(|p| vec![p])
                    .map_err(|e| e.to_string())
            }
        };

        match files_res {
            Ok(paths) => {
                // Launch native Windows OLE DoDragDrop(DROPEFFECT_COPY) on a background STA thread
                std::thread::spawn(move || {
                    let _ = start_copy_drag(paths);
                });
            }
            Err(e) => {
                self.show_toast(format!("拖出准备失败: {e}"), None, cx);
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
                    self.current_photo = None;
                    self.state.compare = None;
                    cx.notify();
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
        let Some(photo) = &self.current_photo else {
            return;
        };
        let frame = &photo.display_frame;
        let mut rgba = frame.bgra_pixels.as_ref().clone();
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let img_data = arboard::ImageData {
                width: frame.width as usize,
                height: frame.height as usize,
                bytes: std::borrow::Cow::Owned(rgba),
            };
            if cb.set_image(img_data).is_ok() {
                self.show_toast("已复制当前图像到剪贴板", Some(self.palette().accent), cx);
            }
        }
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
        cx.notify();
    }

    pub fn close_menus(&mut self, cx: &mut Context<Self>) {
        self.menu_presence.close();
        self.submenu_presence.close();
        cx.notify();
    }

    pub fn open_settings_modal(&mut self, cx: &mut Context<Self>) {
        self.close_menus(cx);
        self.assoc_statuses = query_association_status(all_supported_extensions());
        self.settings_presence.open();
        cx.notify();
    }

    pub fn open_rename_modal(&mut self, cx: &mut Context<Self>) {
        let Some(stem) = self.state.current_entry().map(|e| e.stem.clone()) else {
            return;
        };
        self.close_menus(cx);
        self.rename_input = stem;
        self.rename_error = None;
        self.rename_presence.open();
        cx.notify();
    }

    pub fn confirm_rename(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.state.current_entry().cloned() else {
            return;
        };
        match resolve_rename_targets(&entry, &self.rename_input) {
            Ok(pairs) => match atomic_rename_batch(&pairs) {
                Ok(()) => {
                    self.rename_presence.close();
                    self.show_toast(
                        format!("已重命名为：{}", self.rename_input),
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
        let Some(entry) = self.state.current_entry() else {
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
        let Some(entry) = self.state.current_entry() else {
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
        let overlay_image = build_active_overlay(&transformed, self.focus_peaking, self.clipping_warning);
        photo.display_frame = transformed;
        photo.render_image = render_image;
        photo.overlay_image = overlay_image;
        photo.transform = self.state.transform;
        photo.peaking = self.focus_peaking;
        photo.clipping = self.clipping_warning;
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
                        let overlay = build_active_overlay(
                            &display_frame,
                            self.focus_peaking,
                            self.clipping_warning,
                        );
                        self.current_photo = Some(RenderedPhoto {
                            path,
                            raw_frame: frame,
                            display_frame,
                            render_image,
                            overlay_image: overlay,
                            transform: tr,
                            peaking: self.focus_peaking,
                            clipping: self.clipping_warning,
                        });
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
                    self.thumb_images.insert(path, frame_to_render_image(&frame));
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
        // Safely drop evicted VRAM textures on the UI render thread
        for evicted in self.vram.drain_evicted() {
            let _ = window.drop_image(evicted);
        }

        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_frame_time)
            .as_secs_f32()
            .clamp(0.001, 0.033);
        self.last_frame_time = now;

        let mut animating = false;
        animating |= self.menu_presence.tick(dt);
        animating |= self.submenu_presence.tick(dt);
        animating |= self.filmstrip_presence.tick(dt);
        animating |= self.inspector_presence.tick(dt);
        animating |= self.settings_presence.tick(dt);
        animating |= self.first_run_presence.tick(dt);
        animating |= self.rename_presence.tick(dt);
        animating |= self.left_arrow_hover.tick(dt);
        animating |= self.right_arrow_hover.tick(dt);
        animating |= self.toast.tick(dt);

        animating |= self.zoom_spring.step(dt, SpringConfig::zoom());
        animating |= self.pan_x.step(dt, SpringConfig::zoom());
        animating |= self.pan_y.step(dt, SpringConfig::zoom());
        animating |= self.page_slide_spring.step(dt, SpringConfig::snappy());
        animating |= self.flip_h_anim.step(dt, SpringConfig::transform());
        animating |= self.flip_v_anim.step(dt, SpringConfig::transform());
        animating |= self.rotate_pulse.step(dt, SpringConfig::transform());
        animating |= self.filmstrip_scroll_x.step(dt, SpringConfig::gentle());

        // Inertial pan glide after mouse release
        if !self.canvas_dragging
            && (self.pan_velocity.0.abs() > 0.5 || self.pan_velocity.1.abs() > 0.5)
        {
            let nx = self.pan_x.target() + self.pan_velocity.0 * dt;
            let ny = self.pan_y.target() + self.pan_velocity.1 * dt;
            self.pan_x.set_target(nx);
            self.pan_y.set_target(ny);
            self.pan_velocity.0 *= 0.86;
            self.pan_velocity.1 *= 0.86;
            animating = true;
        }

        if self.page_fade < 1.0 {
            self.page_fade = (self.page_fade + dt * 9.5).min(1.0);
            animating = true;
        }
        if let Some((_, alpha)) = &mut self.prev_photo_fade {
            *alpha -= dt * 10.0;
            if *alpha <= 0.01 {
                self.prev_photo_fade = None;
            } else {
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

        if animating {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
    }

    pub fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;

        // If Rename modal is open, route typing cleanly to filename input
        if self.rename_presence.is_open() {
            match key {
                "escape" => {
                    self.rename_presence.close();
                    cx.notify();
                }
                "enter" => self.confirm_rename(cx),
                "backspace" => {
                    self.rename_input.pop();
                    self.rename_error = validate_windows_stem(&self.rename_input)
                        .err()
                        .map(|e| e.to_string());
                    cx.notify();
                }
                _ => {
                    if let Some(ch) = &ev.keystroke.key_char
                        && !ctrl
                        && ch.chars().all(|c| !c.is_control())
                    {
                        self.rename_input.push_str(ch);
                        self.rename_error = validate_windows_stem(&self.rename_input)
                            .err()
                            .map(|e| e.to_string());
                        cx.notify();
                    }
                }
            }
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
