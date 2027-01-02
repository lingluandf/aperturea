//! LumaView desktop entry point with mimalloc global allocator, single-instance forwarding,
//! and instant GPUI 0.3 Direct3D11 window startup.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::Instant;

use gpui::{AppContext, Bounds, Size, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use lumaview_core::config::{load_config, logs_dir, temp_drag_export_dir};
use lumaview_platform_win::drag::cleanup_stale_drag_exports;
use lumaview_platform_win::single_instance::{
    SingleInstanceServer, try_forward_to_running_instance,
};
use lumaview_platform_win::window_icon::{
    APP_USER_MODEL_ID, apply_embedded_window_icons_for_current_thread,
    set_process_app_user_model_id,
};
use lumaview_ui::app::{LaunchOptions, LumaViewApp};
use lumaview_ui::update_center;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn parse_cli() -> LaunchOptions {
    let mut initial_path: Option<PathBuf> = None;
    let mut force_first_run_prompt = false;
    let mut smoke_exit_ms: Option<u64> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--first-run-prompt" => force_first_run_prompt = true,
            "--smoke-exit-ms" => {
                if let Some(v) = args.next()
                    && let Ok(ms) = v.parse::<u64>()
                {
                    smoke_exit_ms = Some(ms);
                }
            }
            other if !other.starts_with("--") && initial_path.is_none() => {
                initial_path = Some(PathBuf::from(other));
            }
            _ => {}
        }
    }

    LaunchOptions {
        initial_path,
        force_first_run_prompt,
        smoke_exit_ms,
        started_at: Instant::now(),
    }
}

fn main() {
    set_process_app_user_model_id(APP_USER_MODEL_ID);
    lumaview_ui::logging::init_logging(logs_dir());
    let launch = parse_cli();
    let cfg = load_config();

    // Clean stale temp embedded-JPG drag exports (>10 min) and fallback temp cache DBs (>24h)
    let temp_dir = temp_drag_export_dir();
    std::thread::spawn(move || {
        cleanup_stale_drag_exports(&temp_dir, std::time::Duration::from_secs(600));
        if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
            let now = std::time::SystemTime::now();
            let max_age = std::time::Duration::from_secs(86_400);
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("lumaview-cache-")
                    && name.ends_with(".redb")
                    && entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .is_some_and(|t| now.duration_since(t).unwrap_or_default() > max_age)
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    });

    // Single-instance fast forwarding on Explorer double-click (<15ms)
    let ipc_server = if cfg.single_instance && launch.smoke_exit_ms.is_none() {
        if try_forward_to_running_instance(launch.initial_path.as_deref()) {
            return;
        }
        SingleInstanceServer::bind_default().ok()
    } else {
        None
    };

    gpui_platform::application().run(move |cx| {
        cx.on_window_closed(|cx, _window_id| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let (win_w, win_h) = cfg.clamped_window_size();
        let bounds = Bounds::centered(None, size(px(win_w as f32), px(win_h as f32)), cx);
        let window_bounds = if cfg.window_maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
        let options = WindowOptions {
            window_bounds: Some(window_bounds),
            titlebar: Some(TitlebarOptions {
                title: Some("Aperturea".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            focus: true,
            show: true,
            window_min_size: Some(Size {
                width: px(680.0),
                height: px(460.0),
            }),
            ..Default::default()
        };

        let launch_clone = launch.clone();
        // GPUI 0.3: open_window returns a Task<Result<WindowHandle<V>>>; dropping it cancels window creation!
        let open_task = cx.open_window(options, move |window, cx| {
            log::info!("Opening Aperturea GPUI window...");
            apply_embedded_window_icons_for_current_thread(window.scale_factor());
            let app =
                cx.new(|cx| LumaViewApp::new(launch_clone.clone(), cfg, ipc_server, window, cx));
            if update_center::should_check_on_start(launch_clone.smoke_exit_ms) {
                let app_for_update = app.clone();
                let job = cx.background_spawn(async move { update_center::check_latest_release() });
                cx.spawn(async move |cx| {
                    if let Ok(release) = job.await
                        && update_center::is_available(env!("CARGO_PKG_VERSION"), &release.tag)
                    {
                        let release_for_dialog = release.clone();
                        let (update_theme, relaunch_path) = app_for_update.update(cx, |app, cx| {
                            let req_id = app.update_guard.begin_check();
                            app.update_guard
                                .finish_check(req_id, Some(release.tag.clone()));
                            app.pending_update_release = Some(release.clone());
                            app.show_toast(
                                format!("发现 Aperturea {} 更新，已打开更新中心", release.tag),
                                Some(app.palette().accent),
                                cx,
                            );
                            (app.config.theme, app.current_relaunch_path())
                        });
                        cx.update(|cx| {
                            update_center::open_update_dialog(
                                release_for_dialog,
                                update_theme,
                                relaunch_path,
                                cx,
                            )
                        });
                    }
                })
                .detach();
            }
            app
        });
        cx.spawn(async move |cx| {
            if let Err(err) = open_task.await {
                eprintln!("LUMAVIEW_WINDOW_OPEN_ERROR: {err:#}");
                log::error!("Failed to open LumaView window: {err:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}
