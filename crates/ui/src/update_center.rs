//! Background GitHub Release check used by the startup reminder.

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
    LatestRelease, ReleaseAsset, download_verified_asset, fetch_latest_release, is_newer_version,
};
use lumaview_platform_win::window_icon::apply_embedded_window_icons_for_current_thread;

use crate::components::button::{svg_icon, svg_icon_group_hover};
use crate::icons;
use crate::theme::palette_for;

pub fn should_check_on_start(smoke_exit_ms: Option<u64>) -> bool {
    smoke_exit_ms.is_none()
}

pub fn check_latest_release() -> Result<lumaview_platform_win::update::LatestRelease, String> {
    fetch_latest_release()
}

pub fn is_available(current: &str, latest: &str) -> bool {
    is_newer_version(current, latest)
}

pub fn open_update_dialog(release: LatestRelease, theme: ThemeMode, cx: &mut App) {
    let Some(asset) = preferred_asset(&release) else {
        log::warn!(
            "GitHub Release {} has no Windows installer or portable asset",
            release.tag
        );
        return;
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(520.0), px(356.0)),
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
        cx.new(|cx| UpdateDialog::new(release, asset, theme, window, cx))
    });
    cx.spawn(async move |_cx| {
        if let Err(err) = task.await {
            log::warn!("failed to open update dialog: {err:#}");
        }
    })
    .detach();
}

fn preferred_asset(release: &LatestRelease) -> Option<ReleaseAsset> {
    release
        .assets
        .iter()
        .find(|asset| asset.name.ends_with("-Setup-x64.exe"))
        .or_else(|| {
            release
                .assets
                .iter()
                .find(|asset| asset.name.ends_with("Portable-x64.zip"))
        })
        .cloned()
}

fn install_action_label(is_installer: bool, confirmation_pending: bool) -> &'static str {
    if !is_installer {
        "打开下载目录"
    } else if confirmation_pending {
        "确认运行安装程序"
    } else {
        "运行安装程序"
    }
}

struct UpdateDialog {
    release: LatestRelease,
    asset: ReleaseAsset,
    theme: ThemeMode,
    focus_handle: FocusHandle,
    status: String,
    progress: Option<(u64, Option<u64>)>,
    downloaded_path: Option<PathBuf>,
    downloading: bool,
    asset_is_installer: bool,
    install_confirm_pending: bool,
}

impl Focusable for UpdateDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl UpdateDialog {
    fn new(
        release: LatestRelease,
        asset: ReleaseAsset,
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
            theme,
            focus_handle,
            status: "准备下载，下载完成后会先校验 SHA256".into(),
            progress: None,
            downloaded_path: None,
            downloading: false,
            asset_is_installer,
            install_confirm_pending: false,
        }
    }

    fn start_download(&mut self, cx: &mut Context<Self>) {
        if self.downloading {
            return;
        }
        self.downloading = true;
        self.status = "正在连接 GitHub 或加速节点…".into();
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
                        dialog.status = if dialog.asset_is_installer {
                            format!("下载完成并通过 SHA256 校验\n来源：{}\n点击“运行安装程序”前请确认", url)
                        } else {
                            format!("下载完成并通过 SHA256 校验\n来源：{}\n点击“打开下载目录”查看便携包", url)
                        };
                    }
                    Err(err) => dialog.status = format!("下载失败：{err}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for UpdateDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let palette = palette_for(self.theme);
        let progress = self.progress.and_then(|(done, total)| {
            total.map(|total| {
                let ratio = if total == 0 {
                    0.0
                } else {
                    done as f32 / total as f32
                };
                format!("下载进度：{:.0}%", (ratio * 100.0).clamp(0.0, 100.0))
            })
        });
        let can_install = self.downloaded_path.is_some() && !self.downloading;
        let dl_hover = if palette.is_dark {
            rgb(0x9E8CFC)
        } else {
            rgb(0x5245D8)
        };
        let sec_hover = palette.pill_hover;
        let danger_hover = palette.danger_hover;
        let downloading = self.downloading;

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
            // Custom draggable titlebar with brand icon + native-style close button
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
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(px(20.0))
                            .child(format!("发现 Aperturea {}", self.release.tag)),
                    )
                    .child(div().text_size(px(13.0)).text_color(palette.text_secondary).child(
                        if self.release.title.is_empty() {
                            "GitHub Release 更新".to_owned()
                        } else {
                            self.release.title.clone()
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(palette.text_primary)
                            .child(format!(
                                "文件：{} · {:.1} MB",
                                self.asset.name,
                                self.asset.size as f64 / 1_048_576.0
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(palette.text_secondary)
                            .child(self.status.clone()),
                    )
                    .when_some(progress, |el, label| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.accent)
                                .child(label),
                        )
                    })
                    .child(
                        div()
                            .pt(px(4.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .id("update-download")
                                    .px(px(14.0))
                                    .py(px(8.0))
                                    .rounded(px(6.0))
                                    .bg(palette.accent)
                                    .text_size(px(13.0))
                                    .text_color(rgb(0xFFFFFF))
                                    .when(downloading, |el| el.opacity(0.55).cursor_default())
                                    .when(!downloading, |el| {
                                        el.cursor_pointer()
                                            .hover(move |s| s.bg(dl_hover))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| this.start_download(cx)),
                                            )
                                    })
                                    .child(if downloading {
                                        "下载中…"
                                    } else {
                                        "下载并校验"
                                    }),
                            )
                            .when(can_install, |el| {
                                el.child(
                                    div()
                                        .id("update-install")
                                        .px(px(14.0))
                                        .py(px(8.0))
                                        .rounded(px(6.0))
                                        .bg(palette.pill_bg)
                                        .border_1()
                                        .border_color(palette.border)
                                        .text_size(px(13.0))
                                        .text_color(palette.text_primary)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(sec_hover))
                                        .child(install_action_label(
                                            self.asset_is_installer,
                                            self.install_confirm_pending,
                                        ))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(path) = &this.downloaded_path {
                                                if this.asset_is_installer {
                                                    if this.install_confirm_pending {
                                                        let _ = std::process::Command::new(path).spawn();
                                                        this.install_confirm_pending = false;
                                                        this.status = "已启动安装程序".into();
                                                    } else {
                                                        this.install_confirm_pending = true;
                                                        this.status = "请再次点击确认运行安装程序".into();
                                                    }
                                                } else if let Some(parent) = path.parent() {
                                                    let _ = std::process::Command::new("explorer.exe")
                                                        .arg(parent)
                                                        .spawn();
                                                }
                                            }
                                            cx.notify();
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
                                    .text_size(px(13.0))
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
    use super::{install_action_label, is_available, preferred_asset, should_check_on_start};
    use lumaview_platform_win::update::{LatestRelease, ReleaseAsset};

    #[test]
    fn startup_check_skips_smoke_runs() {
        assert!(should_check_on_start(None));
        assert!(!should_check_on_start(Some(1000)));
    }

    #[test]
    fn update_banner_only_appears_for_newer_release() {
        assert!(is_available("0.0.1", "v0.0.2"));
        assert!(!is_available("0.0.2", "v0.0.2"));
    }

    #[test]
    fn installer_is_preferred_over_portable_archive() {
        let release = LatestRelease {
            tag: "v0.0.2".into(),
            title: String::new(),
            html_url: String::new(),
            assets: vec![
                ReleaseAsset {
                    name: "Aperturea-Portable-x64.zip".into(),
                    download_url: String::new(),
                    size: 1,
                    sha256: Some("a".into()),
                },
                ReleaseAsset {
                    name: "Aperturea-Setup-x64.exe".into(),
                    download_url: String::new(),
                    size: 1,
                    sha256: Some("b".into()),
                },
            ],
        };
        assert_eq!(
            preferred_asset(&release).unwrap().name,
            "Aperturea-Setup-x64.exe"
        );
    }

    #[test]
    fn installer_requires_a_second_confirmation_click() {
        assert_eq!(install_action_label(true, false), "运行安装程序");
        assert_eq!(install_action_label(true, true), "确认运行安装程序");
        assert_eq!(install_action_label(false, false), "打开下载目录");
    }
}
