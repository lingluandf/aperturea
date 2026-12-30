//! Animated Settings Modal (Drag-Out Copy Policy, Cache Budgets, Default App Manager, Appearance),
//! First-Run Default App Welcome Dialog, and Rename (F2) Modal.

use gpui::prelude::*;
use gpui::{Context, ElementInputHandler, MouseButton, canvas, div, px};
use lumaview_core::config::{
    PairedDeletePolicy, PairedDragPolicy, StandaloneRawDragPolicy, ThemeMode,
};
use lumaview_core::formats::all_supported_extensions;

use crate::app::{AssocPreset, LumaViewApp};
use crate::components::button::{icon_button, pill_button, primary_button, tab_button};
use crate::icons;
use crate::theme::{ThemePalette, with_alpha};

impl LumaViewApp {
    pub(crate) fn render_settings_modal(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.settings_presence.progress();
        let slide_y = (1.0 - p) * 14.0;

        let stats = self.cache.memory_stats();
        let reg_count = self.assoc_statuses.iter().filter(|s| s.registered).count();
        let def_count = self.assoc_statuses.iter().filter(|s| s.is_default).count();

        let section_title = |txt: &'static str| {
            div()
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .mb(px(6.0))
                .child(txt)
        };
        let hint_text = |txt: String| {
            div()
                .text_size(px(11.5))
                .text_color(palette.text_secondary)
                .child(txt)
        };

        let body = match self.settings_tab {
            0 => {
                // Tab 0: Drag-out Copy Policy & RAW+JPG Pairing Rules
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(section_title("拖拽复制到文件夹：配对条目 (RAW + JPG) 策略"))
                            .child(hint_text(
                                "预览始终极速展示 JPG；拖拽图片到文件夹时可自由指定复制哪一个文件：".into(),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .child(
                                        pill_button(
                                            "set-drag-p-jpg",
                                            "复制 JPG 成品",
                                            (self.config.paired_drag_policy == PairedDragPolicy::PreferJpg)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.paired_drag_policy == PairedDragPolicy::PreferJpg,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.paired_drag_policy = PairedDragPolicy::PreferJpg;
                                            this.persist_config();
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-drag-p-raw",
                                            "复制 RAW 原片",
                                            (self.config.paired_drag_policy == PairedDragPolicy::PreferRaw)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.paired_drag_policy == PairedDragPolicy::PreferRaw,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.paired_drag_policy = PairedDragPolicy::PreferRaw;
                                            this.persist_config();
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-drag-p-follow",
                                            "跟随当前预览层",
                                            (self.config.paired_drag_policy == PairedDragPolicy::FollowActiveLayer)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.paired_drag_policy
                                                == PairedDragPolicy::FollowActiveLayer,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.paired_drag_policy =
                                                PairedDragPolicy::FollowActiveLayer;
                                            this.persist_config();
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-drag-p-both",
                                            "同时复制 RAW + JPG 双文件",
                                            (self.config.paired_drag_policy == PairedDragPolicy::BothFiles)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.paired_drag_policy == PairedDragPolicy::BothFiles,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.paired_drag_policy = PairedDragPolicy::BothFiles;
                                            this.persist_config();
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(section_title("拖拽复制到文件夹：独立 RAW 文件策略"))
                            .child(hint_text(
                                "仅拍单 RAW（无同名外部 JPG）时，决定直接拖出原 RAW 还是自动导出内嵌高清 JPG：".into(),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(
                                        pill_button(
                                            "set-drag-s-raw",
                                            "复制原始 RAW 文件",
                                            (self.config.standalone_raw_drag_policy
                                                == StandaloneRawDragPolicy::OriginalRaw)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.standalone_raw_drag_policy
                                                == StandaloneRawDragPolicy::OriginalRaw,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.standalone_raw_drag_policy =
                                                StandaloneRawDragPolicy::OriginalRaw;
                                            this.persist_config();
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-drag-s-jpg",
                                            "自动提取并复制内嵌高清 JPG",
                                            (self.config.standalone_raw_drag_policy
                                                == StandaloneRawDragPolicy::ExtractEmbeddedJpg)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.standalone_raw_drag_policy
                                                == StandaloneRawDragPolicy::ExtractEmbeddedJpg,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.standalone_raw_drag_policy =
                                                StandaloneRawDragPolicy::ExtractEmbeddedJpg;
                                            this.persist_config();
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(section_title("RAW + JPG 配对与删除规则"))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(
                                        pill_button(
                                            "set-pair-toggle",
                                            if self.config.pairing_enabled {
                                                "同名自动配对：已开启"
                                            } else {
                                                "同名自动配对：已关闭"
                                            },
                                            self.config.pairing_enabled.then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.pairing_enabled,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.pairing_enabled = !this.config.pairing_enabled;
                                            this.persist_config();
                                            this.rescan_current_dir(cx);
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-del-policy",
                                            match self.config.paired_delete_policy {
                                                PairedDeletePolicy::BothFiles => "删除时：同时移入回收站 (RAW+JPG)",
                                                PairedDeletePolicy::ActiveOnly => "删除时：仅删除当前查看层",
                                            },
                                            (self.config.paired_delete_policy
                                                == PairedDeletePolicy::BothFiles)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.paired_delete_policy
                                                == PairedDeletePolicy::BothFiles,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.paired_delete_policy =
                                                match this.config.paired_delete_policy {
                                                    PairedDeletePolicy::BothFiles => {
                                                        PairedDeletePolicy::ActiveOnly
                                                    }
                                                    PairedDeletePolicy::ActiveOnly => {
                                                        PairedDeletePolicy::BothFiles
                                                    }
                                                };
                                            this.persist_config();
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    )
            }
            1 => {
                // Tab 1: High-capacity RAM + Disk Cache Settings (clamped to hardware-safe ceiling)
                let effective_mb = self.config.cache.ram_budget_mb.clamp(512, self.safe_ram_cap_mb);
                let safe_cap = self.safe_ram_cap_mb;
                let sys_gb = self.system_ram_mb as f32 / 1024.0;
                let cap_note = if self.config.cache.ram_budget_mb > safe_cap {
                    format!(
                        "（本机内存 {:.1} GB，已自动安全限流至 {:.1} GB 防卡死）",
                        sys_gb,
                        safe_cap as f32 / 1024.0
                    )
                } else {
                    format!("（本机 {:.1} GB 内存，安全上限 {:.1} GB）", sys_gb, safe_cap as f32 / 1024.0)
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(section_title("L2 高容量内存缓存上限（防连翻马赛克核心）"))
                            .child(hint_text(format!(
                                "当前已占用 {:.0} MB / {} MB（已缓 {} 张高清帧，命中率 {:.0}%）{}",
                                stats.used_bytes as f64 / (1024.0 * 1024.0),
                                effective_mb,
                                stats.entry_count,
                                stats.hit_rate_percent(),
                                cap_note,
                            )))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .children([1536u32, 2048, 3072, 4096, 8192, 12288].into_iter().map(
                                        |mb| {
                                            let label = if mb >= 1024 && mb % 1024 == 0 {
                                                format!("{} GB", mb / 1024)
                                            } else {
                                                format!("{:.1} GB", mb as f32 / 1024.0)
                                            };
                                            let exceeds_cap = mb > safe_cap + 128;
                                            let is_selected = !exceeds_cap
                                                && (effective_mb as i32 - mb as i32).abs() <= 256;
                                            pill_button(
                                                ("set-ram", mb as usize),
                                                label,
                                                is_selected.then_some(icons::ICON_CHECK),
                                                None,
                                                is_selected,
                                                palette,
                                            )
                                            .when(exceeds_cap, |el| el.opacity(0.45))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let clamped = mb.clamp(512, this.safe_ram_cap_mb);
                                                this.config.cache.ram_budget_mb = clamped;
                                                this.cache.set_ram_budget_bytes(
                                                    (clamped as usize) * 1024 * 1024,
                                                );
                                                this.persist_config();
                                                if mb > this.safe_ram_cap_mb + 128 {
                                                    this.show_toast(
                                                        format!(
                                                            "为防内存耗尽卡死，本机已自动限流为 {:.1} GB",
                                                            clamped as f32 / 1024.0
                                                        ),
                                                        None,
                                                        cx,
                                                    );
                                                }
                                                cx.notify();
                                            }))
                                        },
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(section_title("L3 磁盘缓存 · 缩略图与照片信息"))
                            .child(hint_text(format!(
                                "已缓存 {} 项。每项闲置 1 小时后自动清理，关闭期间过期的内容会在下次启动时清理。",
                                self.cache.disk_entry_count()
                            )))
                            .child(
                                pill_button("btn-clear-disk-cache", "清空本地磁盘缓存", None, None, false, palette)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        match this.cache.clear_disk_cache() {
                                            Ok(()) => this.show_toast("已清空本地磁盘缓存", None, cx),
                                            Err(err) => this.show_toast(format!("清空缓存失败：{err}"), None, cx),
                                        }
                                    })),
                            ),
                    )
            }
            2 => {
                // Tab 2: Windows Open With & Default Apps Manager
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(section_title("Windows 右键「打开方式」与默认图片查看器"))
                    .child(hint_text(format!(
                        "共支持 {} 种格式（含 NEF / ARW / CR3 / RAF / DNG / JPG 等） · 已注册 {} 种 · 默认 {} 种",
                        all_supported_extensions().len(),
                        reg_count,
                        def_count
                    )))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(10.0))
                            .child(
                                primary_button(
                                    "set-assoc-all",
                                    "一键直接注册全部图片与视频格式",
                                    None,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.register_associations_directly(AssocPreset::AllWithRaw, cx);
                                })),
                            )
                            .child(
                                pill_button(
                                    "set-assoc-common",
                                    "仅直接注册常用图片格式",
                                    None,
                                    None,
                                    false,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.register_associations_directly(AssocPreset::Common, cx);
                                })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                pill_button(
                                    "open-win-default-apps",
                                    "打开 Windows 默认应用页（可选）",
                                    None,
                                    None,
                                    false,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_system_default_apps_settings(cx);
                                })),
                            ),
                    )
                    .child(hint_text(
                        "点击上方按钮会直接写入本机关联与右键「打开方式」并立即生效（不强跳系统设置）；仅在 JPG/MP4 等被系统旧默认锁定时，才需按需点选系统默认应用页切换。".into(),
                    ))
            }
            _ => {
                // Tab 3: Appearance & Motion
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(section_title("主题配色"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                pill_button(
                                    "set-theme-dark",
                                    "深色暗房主题 (默认)",
                                    (self.config.theme == ThemeMode::Dark)
                                        .then_some(icons::ICON_CHECK),
                                    None,
                                    self.config.theme == ThemeMode::Dark,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.theme = ThemeMode::Dark;
                                    this.persist_config();
                                    cx.notify();
                                })),
                            )
                            .child(
                                pill_button(
                                    "set-theme-light",
                                    "浅色极简主题",
                                    (self.config.theme == ThemeMode::Light)
                                        .then_some(icons::ICON_CHECK),
                                    None,
                                    self.config.theme == ThemeMode::Light,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.theme = ThemeMode::Light;
                                    this.persist_config();
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(section_title("界面细节与 120Hz 动效"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                pill_button(
                                    "set-brand-dot",
                                    if self.config.brand_accent_enabled {
                                        "相机品牌微光点缀：已开启"
                                    } else {
                                        "相机品牌微光点缀：已关闭"
                                    },
                                    self.config.brand_accent_enabled.then_some(icons::ICON_CHECK),
                                    None,
                                    self.config.brand_accent_enabled,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.brand_accent_enabled =
                                        !this.config.brand_accent_enabled;
                                    this.persist_config();
                                    cx.notify();
                                })),
                            )
                            .child(
                                pill_button(
                                    "set-reduced-motion",
                                    if self.config.reduced_motion {
                                        "减弱动效：已开启"
                                    } else {
                                        "120Hz 全域弹簧动画：已开启"
                                    },
                                    (!self.config.reduced_motion).then_some(icons::ICON_CHECK),
                                    None,
                                    !self.config.reduced_motion,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.reduced_motion = !this.config.reduced_motion;
                                    this.persist_config();
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(section_title("诊断与帮助"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                pill_button(
                                    "set-open-logs",
                                    "打开日志目录",
                                    None,
                                    None,
                                    false,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_logs_folder(cx);
                                })),
                            )
                            .child(
                                pill_button(
                                    "set-open-shortcuts",
                                    "快捷键速查 (F1)",
                                    None,
                                    None,
                                    false,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.settings_presence.close();
                                    this.shortcuts_presence.open();
                                    cx.notify();
                                })),
                            ),
                    )
            }
        };

        div()
            .id("settings-modal-backdrop")
            .absolute()
            .inset_0()
            .bg(with_alpha(palette.backdrop, p))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.settings_presence.close();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("settings-modal-card")
                    .w(px(640.0))
                    .min_h(px(420.0))
                    .mt(px(slide_y))
                    .p(px(22.0))
                    .rounded(px(14.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.border)
                    .shadow_lg()
                    .opacity(p)
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(16.0))
                                            .text_color(palette.text_primary)
                                            .child("LumaView 偏好设置"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(palette.text_secondary)
                                            .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        primary_button("btn-close-settings", "完成", None, palette)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.settings_presence.close();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        icon_button(
                                            "btn-x-settings",
                                            icons::ICON_WIN_CLOSE,
                                            false,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.settings_presence.close();
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    )
                    // Sleek underline Tab bar
                    .child(
                        div()
                            .flex()
                            .gap(px(4.0))
                            .border_b_1()
                            .border_color(palette.border_subtle)
                            .children(
                                ["拖拽与配对", "高速缓存", "默认打开方式", "外观与动效"]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(idx, title)| {
                                        tab_button(
                                            ("set-tab", idx),
                                            title,
                                            self.settings_tab == idx,
                                            palette,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.settings_tab = idx;
                                            cx.notify();
                                        }))
                                    }),
                            ),
                    )
                    .child(body),
            )
    }

    pub(crate) fn render_first_run_modal(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.first_run_presence.progress();
        let slide_y = (1.0 - p) * 16.0;

        div()
            .id("first-run-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(with_alpha(palette.backdrop, p))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("first-run-card")
                    .w(px(532.0))
                    .mt(px(slide_y))
                    .p(px(24.0))
                    .rounded(px(14.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.border)
                    .shadow_lg()
                    .opacity(p)
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(17.0))
                                    .text_color(palette.text_primary)
                                    .child("将 LumaView 设为默认图片查看器？"),
                            )
                            .child(
                                icon_button(
                                    "btn-x-first-run",
                                    icons::ICON_WIN_CLOSE,
                                    false,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.first_run_prompt_completed = true;
                                    this.persist_config();
                                    this.first_run_presence.close();
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .text_size(px(12.5))
                            .text_color(palette.text_secondary)
                            .child("首次在此电脑运行：一键直接写入文件关联与右键「打开方式」，不跳转系统设置。")
                            .child("全面支持尼康 NEF、索尼 ARW、佳能 CR3、富士 RAF、DNG、JPG 与主流视频。"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                pill_button(
                                    "fr-preset-all",
                                    "全部格式 (含相机 RAW)",
                                    (self.first_run_preset == AssocPreset::AllWithRaw)
                                        .then_some(icons::ICON_CHECK),
                                    None,
                                    self.first_run_preset == AssocPreset::AllWithRaw,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.first_run_preset = AssocPreset::AllWithRaw;
                                    cx.notify();
                                })),
                            )
                            .child(
                                pill_button(
                                    "fr-preset-common",
                                    "仅常用图片格式",
                                    (self.first_run_preset == AssocPreset::Common)
                                        .then_some(icons::ICON_CHECK),
                                    None,
                                    self.first_run_preset == AssocPreset::Common,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.first_run_preset = AssocPreset::Common;
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .mt(px(6.0))
                            .child(
                                pill_button("fr-skip", "暂不设置", None, None, false, palette)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.config.first_run_prompt_completed = true;
                                        this.persist_config();
                                        this.first_run_presence.close();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                primary_button("fr-confirm", "一键直接注册", None, palette)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let preset = this.first_run_preset;
                                        this.register_associations_directly(preset, cx);
                                    })),
                            ),
                    ),
            )
    }

    pub(crate) fn render_rename_modal(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.rename_presence.progress();
        let slide_y = (1.0 - p) * 12.0;
        let active_entry = self.active_entry();
        let is_paired = active_entry.is_some_and(|e| e.is_paired());
        let suffix_hint = active_entry
            .map(|e| {
                if e.is_paired() {
                    format!(".{} + .JPG", e.primary_ext_label)
                } else {
                    format!(".{}", e.primary_ext_label)
                }
            })
            .unwrap_or_default();
        let focus_handle = self.focus_handle.clone();
        let view_entity = cx.entity();

        div()
            .id("rename-backdrop")
            .absolute()
            .inset_0()
            .bg(with_alpha(palette.backdrop, p))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.rename_presence.close();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("rename-card")
                    .w(px(420.0))
                    .mt(px(slide_y))
                    .p(px(20.0))
                    .rounded(px(12.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.border)
                    .shadow_lg()
                    .opacity(p)
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_size(px(15.0))
                            .text_color(palette.text_primary)
                            .child(if is_paired {
                                "重命名照片（同步重命名 RAW + JPG 配对）"
                            } else {
                                "重命名照片"
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .h(px(36.0))
                                    .px(px(10.0))
                                    .rounded(px(7.0))
                                    .bg(palette.canvas_bg)
                                    .border_1()
                                    .border_color(if self.rename_error.is_some() {
                                        palette.danger_hover
                                    } else {
                                        palette.accent
                                    })
                                    .flex()
                                    .items_center()
                                    .text_size(px(13.0))
                                    .text_color(palette.text_primary)
                                    // Bind native Windows IME / EntityInputHandler onto the rename input field
                                    .child(
                                        canvas(
                                            |_, _, _| {},
                                            move |bounds, _, window, cx| {
                                                window.handle_input(
                                                    &focus_handle,
                                                    ElementInputHandler::new(bounds, view_entity),
                                                    cx,
                                                );
                                            },
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .child(self.rename_buffer.display_with_caret()),
                            )
                            .when(!suffix_hint.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .rounded(px(6.0))
                                        .bg(palette.pill_bg)
                                        .border_1()
                                        .border_color(palette.border_subtle)
                                        .text_size(px(12.0))
                                        .text_color(palette.text_secondary)
                                        .child(suffix_hint),
                                )
                            }),
                    )
                    .when_some(self.rename_error.clone(), |el, err| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(palette.danger_hover)
                                .child(err),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                pill_button("rename-cancel", "取消", None, None, false, palette)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.rename_presence.close();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                primary_button("rename-ok", "确认重命名 (Enter)", None, palette)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_rename(cx);
                                    })),
                            ),
                    ),
            )
    }
}
