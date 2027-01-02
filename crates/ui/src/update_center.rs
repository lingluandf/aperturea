//! Background & manual GitHub Release check and rollback-safe one-click update center window.

use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Bounds, Context, FocusHandle, Focusable, InteractiveElement, KeyDownEvent,
    ParentElement, Render, StatefulInteractiveElement, Styled, Window, WindowBounds,
    WindowControlArea, WindowOptions, div, px, rgb, size,
};
use lumaview_core::config::ThemeMode;
use lumaview_platform_win::update::{
    InPlaceUpdateRequest, InstallMode, LatestRelease, ReleaseAsset, detect_install_mode,
    download_verified_asset, fetch_latest_release, is_newer_version, preferred_asset_for_mode,
    spawn_in_place_update,
};
use lumaview_platform_win::window_icon::apply_embedded_window_icons_for_current_thread;

use crate::components::button::{svg_icon, svg_icon_group_hover};
use crate::icons;
use crate::theme::palette_for;

pub fn should_check_on_start(smoke_exit_ms: Option<u64>) -> bool {
    smoke_exit_ms.is_none()
}

pub fn check_latest_release() -> Result<LatestRelease, String> {
    fetch_latest_release()
}

pub fn is_available(current: &str, latest: &str) -> bool {
    is_newer_version(current, latest)
}

pub fn open_update_dialog(
    release: LatestRelease,
    theme: ThemeMode,
    relaunch_path: Option<PathBuf>,
    cx: &mut App,
) {
    let current_exe = std::env::current_exe().ok();
    let mode = current_exe
        .as_deref()
        .map(detect_install_mode)
        .unwrap_or(InstallMode::Installer);
    let Some(asset) = preferred_asset_for_mode(&release, mode) else {
        log::warn!(
            "GitHub Release {} has no Windows installer or portable asset",
            release.tag
        );
        return;
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(540.0), px(384.0)),
            cx,
        ))),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("Aperturea 更新中心".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        focus: true,
        show: true,
        ..Default::default()
    };
    let task = cx.open_window(options, move |window, cx| {
        apply_embedded_window_icons_for_current_thread(window.scale_factor());
        cx.new(|cx| {
            UpdateDialog::new(
                release,
                asset,
                mode,
                current_exe,
                relaunch_path,
                theme,
                window,
                cx,
            )
        })
    });
    cx.spawn(async move |_cx| {
        if let Err(err) = task.await {
            log::warn!("failed to open update dialog: {err:#}");
        }
    })
    .detach();
}

fn install_action_label(confirmation_pending: bool) -> &'static str {
    if confirmation_pending {
        "确认关闭并更新"
    } else {
        "一键更新并重启"
    }
}

fn mode_badge_label(mode: InstallMode) -> &'static str {
    match mode {
        InstallMode::Installer => "安装版 · 静默原地升级",
        InstallMode::Portable => "便携版 · 原子热替换",
    }
}

struct UpdateDialog {
    release: LatestRelease,
    asset: ReleaseAsset,
    install_mode: InstallMode,
    current_exe: Option<PathBuf>,
    relaunch_path: Option<PathBuf>,
    theme: ThemeMode,
    focus_handle: FocusHandle,
    status: String,
    progress: Option<(u64, Option<u64>)>,
    downloaded_path: Option<PathBuf>,
    downloading: bool,
    applying: bool,
    asset_is_installer: bool,
    install_confirm_pending: bool,
}

impl Focusable for UpdateDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl UpdateDialog {
    #[allow(clippy::too_many_arguments)]
    fn new(
        release: LatestRelease,
        asset: ReleaseAsset,
        install_mode: InstallMode,
        current_exe: Option<PathBuf>,
        relaunch_path: Option<PathBuf>,
        theme: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let asset_is_installer = asset.name.ends_with(".exe");
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            release,
            asset,
            install_mode,
            current_exe,
            relaunch_path,
            theme,
            focus_handle,
            status: "准备下载，下载完成后会强制校验 SHA256，升级失败将自动回滚旧版本。".into(),
            progress: None,
            downloaded_path: None,
            downloading: false,
            applying: false,
            asset_is_installer,
            install_confirm_pending: false,
        }
    }

    fn start_download(&mut self, cx: &mut Context<Self>) {
        if self.downloading || self.applying {
            return;
        }
        self.downloading = true;
        self.install_confirm_pending = false;
        self.status = "正在连接 GitHub 官方源或加速节点…".into();
        let asset = self.asset.clone();
        let dest =
            std::env::temp_dir().join(format!("Aperturea-{}-{}", self.release.tag, asset.name));
        let progress = Arc::new(parking_lot::Mutex::new((0u64, None)));
        let finished = Arc::new(AtomicBool::new(false));
        let progress_for_ui = Arc::clone(&progress);
        let finished_for_ui = Arc::clone(&finished);
        let entity = cx.entity().clone();
        cx.spawn(async move |_this, cx| {
            while !finished_for_ui.load(Ordering::Acquire) {
                async_io::Timer::after(Duration::from_millis(150)).await;
                let snapshot = *progress_for_ui.lock();
                entity.update(cx, |dialog, cx| {
                    dialog.progress = Some(snapshot);
                    cx.notify();
                });
            }
        })
        .detach();
        let progress_for_job = Arc::clone(&progress);
        let job = cx.background_spawn(async move {
            let result = download_verified_asset(&asset, &dest, move |done, total| {
                *progress_for_job.lock() = (done, total);
            });
            (result, dest, progress)
        });
        let finished_for_job = Arc::clone(&finished);
        cx.spawn(async move |this, cx| {
            let (result, dest, progress) = job.await;
            finished_for_job.store(true, Ordering::Release);
            let _ = this.update(cx, |dialog, cx| {
                dialog.downloading = false;
                dialog.progress = Some(*progress.lock());
                match result {
                    Ok(url) => {
                        dialog.downloaded_path = Some(dest);
                        dialog.install_confirm_pending = false;
                        dialog.status = format!(
                            "已通过 SHA256 完整性校验\n来源：{url}\n点击「一键更新并重启」即可原地升级并自动恢复浏览"
                        );
                    }
                    Err(err) => dialog.status = format!("下载失败：{err}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_verified_update(&mut self, cx: &mut Context<Self>) {
        let Some(asset_path) = self.downloaded_path.clone() else {
            return;
        };
        if !self.install_confirm_pending {
            self.install_confirm_pending = true;
            self.status =
                "请再次点击确认：程序将短暂关闭、自动备份旧版并原地升级，完成后自动重启。".into();
            cx.notify();
            return;
        }
        let Some(current_exe) = self.current_exe.clone() else {
            self.status = "无法定位当前程序路径，请点击「打开目录」手动更新。".into();
            self.install_confirm_pending = false;
            cx.notify();
            return;
        };
        self.applying = true;
        self.install_confirm_pending = false;
        let req = InPlaceUpdateRequest {
            asset_path,
            asset_is_installer: self.asset_is_installer,
            current_exe,
            current_pid: std::process::id(),
            relaunch_arg: self.relaunch_path.clone(),
        };
        match spawn_in_place_update(&req) {
            Ok(()) => {
                self.status = "正在关闭当前版本并原地升级，请稍候…".into();
                cx.notify();
                cx.quit();
            }
            Err(err) => {
                self.applying = false;
                self.status = format!("无法启动原地升级：{err}");
                cx.notify();
            }
        }
    }
}

impl Render for UpdateDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let palette = palette_for(self.theme);
        let progress_label = self.progress.and_then(|(done, total)| {
            if let Some(total) = total
                && total > 0
            {
                let ratio = (done as f32 / total as f32).clamp(0.0, 1.0);
                Some(format!(
                    "下载进度：{:.0}% ({:.1} / {:.1} MB)",
                    ratio * 100.0,
                    done as f64 / 1_048_576.0,
                    total as f64 / 1_048_576.0
                ))
            } else if done > 0 {
                Some(format!("已下载：{:.1} MB", done as f64 / 1_048_576.0))
            } else {
                None
            }
        });
        let can_install = self.downloaded_path.is_some() && !self.downloading && !self.applying;
        let dl_hover = if palette.is_dark {
            rgb(0x9E8CFC)
        } else {
            rgb(0x5245D8)
        };
        let sec_hover = palette.pill_hover;
        let danger_hover = palette.danger_hover;
        let busy = self.downloading || self.applying;
        let file_meta = if self.asset.size > 0 {
            format!(
                "更新包：{} · {:.1} MB",
                self.asset.name,
                self.asset.size as f64 / 1_048_576.0
            )
        } else {
            format!("更新包：{}", self.asset.name)
        };

        div()
            .size_full()
            .track_focus(&self.focus_handle)
            .bg(palette.surface)
            .text_color(palette.text_primary)
            .flex()
            .flex_col()
            .on_key_down(|ev: &KeyDownEvent, window, _| {
                if ev.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .child(
                div()
                    .h(px(38.0))
                    .w_full()
                    .flex_shrink_0()
                    .bg(palette.chrome_bg)
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .px(px(14.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .window_control_area(WindowControlArea::Drag)
                            .child(svg_icon(icons::ICON_APERTUREA_LOGO, 14.0, palette.accent))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(palette.text_secondary)
                                    .child("Aperturea 更新中心"),
                            ),
                    )
                    .child(
                        div()
                            .id("update-win-close")
                            .group("update-win-close-btn")
                            .window_control_area(WindowControlArea::Close)
                            .w(px(44.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(palette.text_primary)
                            .hover(move |s| s.bg(danger_hover).text_color(rgb(0xFFFFFF)))
                            .on_click(|_, window, _| window.remove_window())
                            .child(svg_icon_group_hover(
                                icons::ICON_WIN_CLOSE,
                                13.0,
                                palette.text_primary,
                                "update-win-close-btn",
                                rgb(0xFFFFFF),
                            )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .p(px(24.0))
                    .flex()
                    .flex_col()
                    .gap(px(11.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(20.0))
                                    .child(format!("发现 Aperturea {}", self.release.tag)),
                            )
                            .child(
                                div()
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(palette.accent_soft)
                                    .text_size(px(11.0))
                                    .text_color(palette.accent)
                                    .child(mode_badge_label(self.install_mode)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(palette.text_secondary)
                            .child(format!(
                                "当前版本 v{} → 最新版本 {}",
                                env!("CARGO_PKG_VERSION"),
                                self.release.tag
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(palette.text_primary)
                            .child(file_meta),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(palette.text_secondary)
                            .child(self.status.clone()),
                    )
                    .when_some(progress_label, |el, label| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.accent)
                                .child(label),
                        )
                    })
                    .child(
                        div()
                            .pt(px(6.0))
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(8.0))
                            .when(!can_install, |row| {
                                row.child(
                                    div()
                                        .id("update-download")
                                        .px(px(14.0))
                                        .py(px(8.0))
                                        .rounded(px(6.0))
                                        .bg(palette.accent)
                                        .text_size(px(13.0))
                                        .text_color(rgb(0xFFFFFF))
                                        .when(busy, |el| el.opacity(0.55).cursor_default())
                                        .when(!busy, |el| {
                                            el.cursor_pointer()
                                                .hover(move |s| s.bg(dl_hover))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.start_download(cx)
                                                }))
                                        })
                                        .child(if self.downloading {
                                            "下载并校验中…"
                                        } else {
                                            "下载并校验"
                                        }),
                                )
                            })
                            .when(can_install, |row| {
                                row.child(
                                    div()
                                        .id("update-install")
                                        .px(px(14.0))
                                        .py(px(8.0))
                                        .rounded(px(6.0))
                                        .bg(palette.accent)
                                        .text_size(px(13.0))
                                        .text_color(rgb(0xFFFFFF))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(dl_hover))
                                        .child(install_action_label(self.install_confirm_pending))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.apply_verified_update(cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("update-open-dir")
                                        .px(px(12.0))
                                        .py(px(8.0))
                                        .rounded(px(6.0))
                                        .bg(palette.pill_bg)
                                        .border_1()
                                        .border_color(palette.border)
                                        .text_size(px(12.5))
                                        .text_color(palette.text_primary)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(sec_hover))
                                        .child("打开目录")
                                        .on_click(cx.listener(|this, _, _, _| {
                                            if let Some(parent) =
                                                this.downloaded_path.as_ref().and_then(|p| p.parent())
                                            {
                                                let _ = std::process::Command::new("explorer.exe")
                                                    .arg(parent)
                                                    .spawn();
                                            }
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .id("update-close-btn")
                                    .px(px(12.0))
                                    .py(px(8.0))
                                    .rounded(px(6.0))
                                    .bg(palette.pill_bg)
                                    .border_1()
                                    .border_color(palette.border_subtle)
                                    .text_size(px(12.5))
                                    .text_color(palette.text_secondary)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(sec_hover))
                                    .on_click(|_, window, _| window.remove_window())
                                    .child("稍后再说"),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{install_action_label, is_available, mode_badge_label, should_check_on_start};
    use lumaview_platform_win::update::{
        InstallMode, LatestRelease, ReleaseAsset, preferred_asset_for_mode,
    };

    #[test]
    fn startup_check_skips_smoke_runs() {
        assert!(should_check_on_start(None));
        assert!(!should_check_on_start(Some(1000)));
    }

    #[test]
    fn update_banner_only_appears_for_newer_release() {
        assert!(is_available("1.0.0", "v1.5.0"));
        assert!(!is_available("1.5.0", "v1.5.0"));
    }

    #[test]
    fn mode_selects_matching_asset_and_labels() {
        let release = LatestRelease {
            tag: "v1.5.0".into(),
            title: String::new(),
            html_url: String::new(),
            assets: vec![
                ReleaseAsset {
                    name: "Aperturea-1.5.0-Portable-x64.zip".into(),
                    download_url: String::new(),
                    size: 1,
                    sha256: Some("a".into()),
                },
                ReleaseAsset {
                    name: "Aperturea-1.5.0-Setup-x64.exe".into(),
                    download_url: String::new(),
                    size: 1,
                    sha256: Some("b".into()),
                },
            ],
        };
        assert_eq!(
            preferred_asset_for_mode(&release, InstallMode::Installer)
                .unwrap()
                .name,
            "Aperturea-1.5.0-Setup-x64.exe"
        );
        assert_eq!(
            preferred_asset_for_mode(&release, InstallMode::Portable)
                .unwrap()
                .name,
            "Aperturea-1.5.0-Portable-x64.zip"
        );
        assert_eq!(mode_badge_label(InstallMode::Installer), "安装版 · 静默原地升级");
        assert_eq!(mode_badge_label(InstallMode::Portable), "便携版 · 原子热替换");
    }

    #[test]
    fn installer_requires_a_second_confirmation_click() {
        assert_eq!(install_action_label(false), "一键更新并重启");
        assert_eq!(install_action_label(true), "确认关闭并更新");
    }
}
