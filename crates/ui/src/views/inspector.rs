//! Animated right-sliding EXIF, Camera MakerNotes color recipe & live RGB/Luma Histogram drawer.

use gpui::prelude::*;
use gpui::{Context, div, px, rgb};
use lumaview_core::state::ComparePane;

use crate::app::{LumaViewApp, format_file_size, format_video_clock};
use crate::theme::{ThemePalette, with_alpha};

impl LumaViewApp {
    pub(crate) fn render_inspector(
        &self,
        palette: &ThemePalette,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.inspector_presence.progress();
        let width = 304.0 * p;
        let slide_x = (1.0 - p) * 28.0;

        let viewing_left = self
            .state
            .compare
            .is_some_and(|c| c.focused == ComparePane::Left);
        let entry = self.active_entry();
        let analysis = if viewing_left {
            self.compare_left_metadata.as_ref()
        } else {
            self.current_metadata.as_ref()
        };
        let active_photo = if viewing_left {
            self.compare_left_photo.as_ref()
        } else {
            self.current_photo.as_ref()
        };

        let mut content = div()
            .w(px(304.0))
            .h_full()
            .pl(px(16.0 + slide_x))
            .pr(px(16.0))
            .py(px(14.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .opacity(p);

        // Header
        let header_title = if entry.is_some_and(|e| e.is_video()) {
            "视频信息与直方图"
        } else {
            "照片信息与直方图"
        };
        content = content.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(palette.text_primary)
                        .child(header_title),
                )
                .when_some(self.active_brand_dot(), |el, dot| {
                    el.child(div().size(px(8.0)).rounded_full().bg(dot))
                }),
        );

        // 2-Up Side-by-Side Sharpness & EXIF Diff summary when compare mode is active
        if let Some(cmp) = self.state.compare {
            let left_name = self
                .state
                .entries
                .get(cmp.left_index)
                .map(|e| e.display_name().to_owned())
                .unwrap_or_else(|| "左图".into());
            let right_name = self
                .state
                .entries
                .get(cmp.right_index)
                .map(|e| e.display_name().to_owned())
                .unwrap_or_else(|| "右图".into());
            let ls = self.compare_left_metadata.as_ref().map(|m| m.sharpness).unwrap_or(0.0);
            let rs = self.current_metadata.as_ref().map(|m| m.sharpness).unwrap_or(0.0);
            let diff = rs - ls;
            let winner = if (diff).abs() < 0.5 {
                "锐度接近".to_owned()
            } else if diff > 0.0 {
                format!("右图更锐 (+{diff:.1})")
            } else {
                format!("左图更锐 (+{:.1})", -diff)
            };
            content = content.child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.canvas_bg)
                    .border_1()
                    .border_color(palette.accent)
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(11.5))
                            .text_color(palette.accent)
                            .child("2-Up 锐度对比")
                            .child(winner),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(11.0))
                            .text_color(palette.text_secondary)
                            .child(format!("左: {left_name}"))
                            .child(format!("{ls:.1}")),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(11.0))
                            .text_color(palette.text_secondary)
                            .child(format!("右: {right_name}"))
                            .child(format!("{rs:.1}")),
                    ),
            );
        }

        // Live RGB + Luma Histogram card (64 downsampled bars)
        if let Some(data) = analysis {
            let hist = &data.histogram;
            let sharpness = data.sharpness;
            let max_val = hist.max_bin.max(1) as f32;
            let mut bars = div()
                .h(px(86.0))
                .w_full()
                .px(px(6.0))
                .pt(px(8.0))
                .pb(px(4.0))
                .rounded(px(8.0))
                .bg(palette.canvas_bg)
                .border_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_end()
                .gap(px(1.0));

            for bucket in 0..64 {
                let b_start = bucket * 4;
                let r_avg = (hist.r[b_start..b_start + 4].iter().sum::<u32>() as f32) / 4.0;
                let g_avg = (hist.g[b_start..b_start + 4].iter().sum::<u32>() as f32) / 4.0;
                let b_avg = (hist.b[b_start..b_start + 4].iter().sum::<u32>() as f32) / 4.0;
                let l_avg = (hist.luma[b_start..b_start + 4].iter().sum::<u32>() as f32) / 4.0;

                let h_l = ((l_avg / max_val).sqrt() * 70.0).clamp(1.0, 70.0);
                let dom_color = if r_avg >= g_avg && r_avg >= b_avg {
                    with_alpha(rgb(0xEF4444), 0.72)
                } else if g_avg >= r_avg && g_avg >= b_avg {
                    with_alpha(rgb(0x22C55E), 0.72)
                } else {
                    with_alpha(rgb(0x3B82F6), 0.75)
                };
                bars = bars.child(
                    div()
                        .flex_1()
                        .h(px(h_l))
                        .rounded_t(px(1.0))
                        .bg(dom_color),
                );
            }

            content = content.child(bars).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.5))
                    .text_color(palette.text_secondary)
                    .child("拉普拉斯锐度评分")
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(palette.accent_soft)
                            .text_color(palette.accent)
                            .child(format!("{sharpness:.1}")),
                    ),
            );
        }

        // Vendor Color Recipe pill (Fujifilm Film Simulation / Nikon Picture Control / Canon / Sony)
        if let Some(meta) = analysis.map(|a| &a.metadata)
            && let Some(recipe) = &meta.color_recipe
        {
            content = content.child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.pill_bg)
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(palette.text_secondary)
                            .child(recipe.label.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.accent)
                            .child(recipe.value.clone()),
                    ),
            );
        }

        // EXIF Metadata table
        let info_row = |k: &'static str, v: String| {
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .py(px(3.0))
                .border_b_1()
                .border_color(palette.border_subtle)
                .child(div().text_size(px(11.5)).text_color(palette.text_muted).child(k))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_primary)
                        .child(v),
                )
        };

        let mut rows = div().flex().flex_col().gap(px(2.0));
        if let Some(e) = entry {
            rows = rows
                .child(info_row("文件", e.display_name().to_owned()))
                .child(info_row("格式", e.badge_label()))
                .child(info_row("体积", format_file_size(e.size_bytes)));
        }
        if let Some(p) = active_photo {
            rows = rows.child(info_row(
                "分辨率",
                format!("{} × {}", p.display_frame.orig_width, p.display_frame.orig_height),
            ));
        }
        if entry.is_some_and(|e| e.is_video())
            && let Some(probe) = self.video_player.probe_info()
        {
            rows = rows
                .child(info_row("视频编码", probe.codec_name.to_ascii_uppercase()))
                .child(info_row("帧率", format!("{:.2} fps", probe.fps)));
            if let Some(dur) = probe.duration_ms {
                rows = rows.child(info_row("时长", format_video_clock(dur)));
            }
            rows = rows.child(info_row(
                "音轨",
                if probe.audio_streams > 0 {
                    format!("{} 轨音频", probe.audio_streams)
                } else {
                    "无音轨".into()
                },
            ));
        }
        if let Some(m) = analysis.map(|a| &a.metadata) {
            if let Some(make) = &m.camera_make {
                rows = rows.child(info_row("厂商", make.clone()));
            }
            if let Some(model) = &m.camera_model {
                rows = rows.child(info_row("机身", model.clone()));
            }
            if let Some(lens) = &m.lens_model {
                rows = rows.child(info_row("镜头", lens.clone()));
            }
            if let Some(fl) = &m.focal_length_mm {
                rows = rows.child(info_row("焦距", fl.clone()));
            }
            if let Some(ap) = &m.aperture {
                rows = rows.child(info_row("光圈", ap.clone()));
            }
            if let Some(sh) = &m.shutter_speed {
                rows = rows.child(info_row("快门", sh.clone()));
            }
            if let Some(iso) = m.iso {
                rows = rows.child(info_row("ISO", iso.to_string()));
            }
            if let Some(ev) = &m.exposure_bias {
                rows = rows.child(info_row("曝光补偿", ev.clone()));
            }
            if let Some(dt) = &m.date_taken {
                rows = rows.child(info_row("拍摄时间", dt.clone()));
            }
        }
        content = content.child(rows);

        // Live L2 RAM cache telemetry badge
        let stats = self.cache.memory_stats();
        content = content.child(
            div()
                .mt_auto()
                .p(px(10.0))
                .rounded(px(8.0))
                .bg(palette.canvas_bg)
                .border_1()
                .border_color(palette.border_subtle)
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .child(format!(
                            "高速缓存：{} 张 · {:.0} / {:.0} MB",
                            stats.entry_count,
                            stats.used_bytes as f64 / (1024.0 * 1024.0),
                            stats.budget_bytes as f64 / (1024.0 * 1024.0),
                        )),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(palette.text_muted)
                        .child(format!(
                            "命中率 {:.0}% · 磁盘缓存 {} 条",
                            stats.hit_rate_percent(),
                            self.cache.disk_entry_count()
                        )),
                ),
        );

        div()
            .id("inspector-drawer")
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(palette.surface)
            .border_l_1()
            .border_color(palette.border)
            .child(content)
    }
}
