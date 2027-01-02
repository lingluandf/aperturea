//! Animated Settings Tab Bodies (Drag-Out Copy Policy, Cache Budgets, Default App Manager, Appearance),
//! First-Run Default App Welcome Dialog, Rename (F2) Modal, and Safe Delete Confirmation Modal.

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementInputHandler, MouseButton, canvas, div, px};
use lumaview_core::config::{
    AdjustmentExportFormat, AdjustmentSaveMode, AiAcceleratorMode, GalleryLayoutMode,
    OpenFolderMode, PairedDeletePolicy, PairedDragPolicy, SmartColorEngine,
    StandaloneRawDragPolicy, ThemeMode,
};
use lumaview_core::gallery_layout::GALLERY_DEFAULT_SIZE;
use lumaview_core::formats::all_supported_extensions;

use crate::app::{ActiveTextInput, AssocPreset, LumaViewApp};
use crate::components::button::{
    danger_button, icon_button, pill_button, pill_button_disabled, primary_button, svg_icon,
};
use crate::icons;
use crate::settings::state::SettingsEffectTier;
use crate::theme::{ThemePalette, with_alpha};
use crate::ui_state::{SettingsTab, SettingsUndoAction};

impl LumaViewApp {
    pub(crate) fn render_settings_tab_body(
        &self,
        tab: SettingsTab,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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

        let content = match tab {
            SettingsTab::DragAndPair => {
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
                                            let prev = this.config.paired_drag_policy;
                                            if prev != PairedDragPolicy::PreferJpg {
                                                this.config.paired_drag_policy = PairedDragPolicy::PreferJpg;
                                                this.persist_config();
                                                this.show_undo_toast(
                                                    "已切换拖拽策略：复制 JPG 成品",
                                                    SettingsUndoAction::PairedDragPolicy(prev),
                                                    cx,
                                                );
                                            }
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
                                            let prev = this.config.paired_drag_policy;
                                            if prev != PairedDragPolicy::PreferRaw {
                                                this.config.paired_drag_policy = PairedDragPolicy::PreferRaw;
                                                this.persist_config();
                                                this.show_undo_toast(
                                                    "已切换拖拽策略：复制 RAW 原片",
                                                    SettingsUndoAction::PairedDragPolicy(prev),
                                                    cx,
                                                );
                                            }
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
                                            let prev = this.config.paired_drag_policy;
                                            if prev != PairedDragPolicy::FollowActiveLayer {
                                                this.config.paired_drag_policy =
                                                    PairedDragPolicy::FollowActiveLayer;
                                                this.persist_config();
                                                this.show_undo_toast(
                                                    "已切换拖拽策略：跟随当前预览层",
                                                    SettingsUndoAction::PairedDragPolicy(prev),
                                                    cx,
                                                );
                                            }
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
                                            let prev = this.config.paired_drag_policy;
                                            if prev != PairedDragPolicy::BothFiles {
                                                this.config.paired_drag_policy = PairedDragPolicy::BothFiles;
                                                this.persist_config();
                                                this.show_undo_toast(
                                                    "已切换拖拽策略：同时复制 RAW + JPG",
                                                    SettingsUndoAction::PairedDragPolicy(prev),
                                                    cx,
                                                );
                                            }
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
                                    .flex_wrap()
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
                                            let prev = this.config.pairing_enabled;
                                            this.config.pairing_enabled = !prev;
                                            this.persist_config();
                                            this.rescan_current_dir(cx);
                                            let msg = if this.config.pairing_enabled {
                                                "已开启 RAW + JPG 同名自动配对"
                                            } else {
                                                "已关闭 RAW + JPG 同名自动配对"
                                            };
                                            this.show_undo_toast(
                                                msg,
                                                SettingsUndoAction::PairingEnabled(prev),
                                                cx,
                                            );
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-sticky-raw",
                                            if self.config.sticky_true_raw {
                                                "翻图保持真 RAW：已开启"
                                            } else {
                                                "翻图保持真 RAW：已关闭"
                                            },
                                            self.config.sticky_true_raw.then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.sticky_true_raw,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.sticky_true_raw = !this.config.sticky_true_raw;
                                            this.persist_config();
                                            cx.notify();
                                        })),
                                    ),
                            )
                            .child(hint_text("配对照片移入回收站时：".into()))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .child(
                                        pill_button(
                                            "set-del-both",
                                            "同时移入回收站 (RAW + JPG)",
                                            (self.config.paired_delete_policy
                                                == PairedDeletePolicy::BothFiles)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.paired_delete_policy
                                                == PairedDeletePolicy::BothFiles,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let prev = this.config.paired_delete_policy;
                                            if prev != PairedDeletePolicy::BothFiles {
                                                this.config.paired_delete_policy =
                                                    PairedDeletePolicy::BothFiles;
                                                this.persist_config();
                                                this.show_undo_toast(
                                                    "已修改删除策略：同时移入回收站 (RAW + JPG)",
                                                    SettingsUndoAction::PairedDeletePolicy(prev),
                                                    cx,
                                                );
                                            }
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-del-active",
                                            "仅删除当前查看层",
                                            (self.config.paired_delete_policy
                                                == PairedDeletePolicy::ActiveOnly)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.paired_delete_policy
                                                == PairedDeletePolicy::ActiveOnly,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let prev = this.config.paired_delete_policy;
                                            if prev != PairedDeletePolicy::ActiveOnly {
                                                this.config.paired_delete_policy =
                                                    PairedDeletePolicy::ActiveOnly;
                                                this.persist_config();
                                                this.show_undo_toast(
                                                    "已修改删除策略：仅删除当前查看层",
                                                    SettingsUndoAction::PairedDeletePolicy(prev),
                                                    cx,
                                                );
                                            }
                                        })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(section_title("图库与文件夹默认打开方式"))
                            .child(hint_text(
                                "打开单个文件始终直接进入查看器；打开整个文件夹时可选择默认界面：".into(),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .child(
                                        pill_button(
                                            "set-folder-gallery",
                                            "打开文件夹默认进图库网格",
                                            (self.config.open_folder_in == OpenFolderMode::Gallery)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.open_folder_in == OpenFolderMode::Gallery,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let prev = this.config.open_folder_in;
                                            if prev != OpenFolderMode::Gallery {
                                                this.config.open_folder_in = OpenFolderMode::Gallery;
                                                this.persist_config();
                                                this.show_undo_toast(
                                                    "已修改默认打开方式：进入图库网格",
                                                    SettingsUndoAction::OpenFolderMode(prev),
                                                    cx,
                                                );
                                            }
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-folder-viewer",
                                            "打开文件夹直接进单图查看器",
                                            (self.config.open_folder_in == OpenFolderMode::Viewer)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.open_folder_in == OpenFolderMode::Viewer,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let prev = this.config.open_folder_in;
                                            if prev != OpenFolderMode::Viewer {
                                                this.config.open_folder_in = OpenFolderMode::Viewer;
                                                this.persist_config();
                                                this.show_undo_toast(
                                                    "已修改默认打开方式：直接进单图查看器",
                                                    SettingsUndoAction::OpenFolderMode(prev),
                                                    cx,
                                                );
                                            }
                                        })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .child(
                                        pill_button(
                                            "set-gal-masonry",
                                            "瀑布流（原画幅错峰 · 推荐）",
                                            (self.config.gallery_layout == GalleryLayoutMode::Masonry)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.gallery_layout == GalleryLayoutMode::Masonry,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_gallery_layout_mode(
                                                GalleryLayoutMode::Masonry,
                                                cx,
                                            );
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-gal-justified",
                                            "等高行（原画幅满宽）",
                                            (self.config.gallery_layout == GalleryLayoutMode::Justified)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.gallery_layout == GalleryLayoutMode::Justified,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_gallery_layout_mode(
                                                GalleryLayoutMode::Justified,
                                                cx,
                                            );
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-gal-square",
                                            "1:1 正方形网格",
                                            (self.config.gallery_layout == GalleryLayoutMode::SquareGrid)
                                                .then_some(icons::ICON_CHECK),
                                            None,
                                            self.config.gallery_layout == GalleryLayoutMode::SquareGrid,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_gallery_layout_mode(
                                                GalleryLayoutMode::SquareGrid,
                                                cx,
                                            );
                                        })),
                                    )
                                    .child(
                                        pill_button(
                                            "set-gal-reset-size",
                                            format!(
                                                "重置缩略图尺寸 (当前 {}px)",
                                                self.config.clamped_gallery_thumb_size()
                                            ),
                                            None,
                                            None,
                                            false,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_gallery_thumb_size_anchored(
                                                GALLERY_DEFAULT_SIZE as f32,
                                                None,
                                                true,
                                                cx,
                                            );
                                        })),
                                    ),
                            ),
                    )
            }
            SettingsTab::Cache => {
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
                                            .on_hover(cx.listener(move |this, hovered, _, cx| {
                                                if exceeds_cap {
                                                    this.set_hover_tooltip(
                                                        *hovered,
                                                        "超出本机 20% 物理内存安全上限，点击将自动限流至安全上限防卡死",
                                                        None,
                                                        cx,
                                                    );
                                                } else if !*hovered {
                                                    this.set_hover_tooltip(false, "", None, cx);
                                                }
                                            }))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let prev_mb = this.config.cache.ram_budget_mb;
                                                let clamped = mb.clamp(512, this.safe_ram_cap_mb);
                                                this.config.cache.ram_budget_mb = clamped;
                                                this.cache.set_ram_budget_bytes(
                                                    (clamped as usize) * 1024 * 1024,
                                                );
                                                this.persist_config();
                                                if mb > this.safe_ram_cap_mb + 128 {
                                                    this.show_undo_toast(
                                                        format!(
                                                            "为防内存耗尽卡死，本机已自动限流为 {:.1} GB",
                                                            clamped as f32 / 1024.0
                                                        ),
                                                        SettingsUndoAction::RamBudgetMb(prev_mb),
                                                        cx,
                                                    );
                                                } else if prev_mb != clamped {
                                                    this.show_undo_toast(
                                                        format!(
                                                            "已修改内存缓存上限为 {:.1} GB",
                                                            clamped as f32 / 1024.0
                                                        ),
                                                        SettingsUndoAction::RamBudgetMb(prev_mb),
                                                        cx,
                                                    );
                                                } else {
                                                    cx.notify();
                                                }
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
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(section_title("L3 磁盘缓存 · 缩略图与照片信息"))
                                    .child(
                                        div()
                                            .mb(px(6.0))
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(palette.pill_bg)
                                            .text_size(px(10.0))
                                            .text_color(palette.text_secondary)
                                            .child(SettingsEffectTier::RequiresConfirm.label_zh()),
                                    ),
                            )
                            .child(hint_text(format!(
                                "已缓存 {} 项。每项闲置 1 小时后自动清理，关闭期间过期的内容会在下次启动时清理。",
                                self.cache.disk_entry_count()
                            )))
                            .child({
                                let armed = self.is_clear_cache_armed();
                                if armed {
                                    danger_button(
                                        "btn-clear-disk-cache",
                                        "再次点击确认清空磁盘缓存",
                                        palette,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_or_clear_disk_cache(cx);
                                    }))
                                    .into_any_element()
                                } else {
                                    pill_button(
                                        "btn-clear-disk-cache",
                                        "清空本地磁盘缓存",
                                        None,
                                        None,
                                        false,
                                        palette,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_or_clear_disk_cache(cx);
                                    }))
                                    .into_any_element()
                                }
                            }),
                    )
            }
            SettingsTab::Associations => {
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
            SettingsTab::Appearance => {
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
                    .child(section_title("界面细节、缩放动效与幻灯片"))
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
                                        "减弱界面与缩放动效：已开启"
                                    } else {
                                        "减弱界面与缩放动效：已关闭"
                                    },
                                    self.config.reduced_motion.then_some(icons::ICON_CHECK),
                                    None,
                                    self.config.reduced_motion,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.reduced_motion = !this.config.reduced_motion;
                                    this.persist_config();
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(hint_text("幻灯片自动切换间隔（切图始终为 0ms 硬切）：".into()))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .children([2u32, 3, 5, 8].into_iter().map(|secs| {
                                let selected = self.config.slideshow_interval_secs == secs;
                                pill_button(
                                    ("set-slide-secs", secs as usize),
                                    format!("{secs} 秒"),
                                    selected.then_some(icons::ICON_CHECK),
                                    None,
                                    selected,
                                    palette,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.config.slideshow_interval_secs = secs;
                                    this.persist_config();
                                    cx.notify();
                                }))
                            })),
                    )
                    .child(section_title("调色副本保存与导出偏好（绝不覆盖原片）"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .children([
                                (AdjustmentSaveMode::AskEveryTime, "每次弹出另存为对话框"),
                                (AdjustmentSaveMode::Desktop, "直接保存到桌面"),
                                (AdjustmentSaveMode::Subfolder, "在原图目录新建子文件夹保存"),
                            ].into_iter().map(|(mode, label)| {
                                let selected = self.config.adjustment_save_mode == mode;
                                pill_button(
                                    ("set-adj-save-mode", mode as usize),
                                    label,
                                    selected.then_some(icons::ICON_CHECK),
                                    None,
                                    selected,
                                    palette,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.config.adjustment_save_mode = mode;
                                    this.persist_config();
                                    cx.notify();
                                }))
                            })),
                    )
                    .child(hint_text(format!(
                        "子文件夹默认名称：「{}」；同名导出自动追加 _1/_2，RAW 始终导出全分辨率副本。",
                        self.config.sanitized_adjustment_subfolder()
                    )))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .children([
                                (AdjustmentExportFormat::Jpeg, "默认导出 JPG（质量 95）"),
                                (AdjustmentExportFormat::Png, "默认导出 PNG（无损）"),
                                (AdjustmentExportFormat::Tiff, "默认导出 TIFF（无损）"),
                            ].into_iter().map(|(fmt, label)| {
                                let selected = self.config.adjustment_export_format == fmt;
                                pill_button(
                                    ("set-adj-export-fmt", fmt as usize),
                                    label,
                                    selected.then_some(icons::ICON_CHECK),
                                    None,
                                    selected,
                                    palette,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let prev = this.config.adjustment_export_format;
                                    if prev != fmt {
                                        this.config.adjustment_export_format = fmt;
                                        this.persist_config();
                                        this.show_undo_toast(
                                            format!("已修改默认导出格式：{label}"),
                                            SettingsUndoAction::ExportFormat(prev),
                                            cx,
                                        );
                                    }
                                }))
                            })),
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
                                    this.close_settings_modal(cx);
                                    this.shortcuts_presence.open();
                                    cx.notify();
                                })),
                            ),
                    )
            }
            SettingsTab::SmartColor => {
                // Tab 4: Smart Color Engine & OpenAI-Compatible Cloud Vision LLM
                let active_accent_text = if palette.is_dark {
                    gpui::rgb(0xC4B5FD)
                } else {
                    palette.accent
                };
                let engine = self.config.smart_color_engine;

                let engine_card = |id: &'static str,
                                   title: &'static str,
                                   badge: &'static str,
                                   pro: &'static str,
                                   con: &'static str,
                                   target: SmartColorEngine| {
                    let sel = engine == target;
                    let hover_bg = palette.pill_hover;
                    div()
                        .id(id)
                        .flex_1()
                        .p(px(11.0))
                        .rounded(px(9.0))
                        .cursor_pointer()
                        .bg(if sel {
                            gpui::Hsla::from(palette.accent_soft)
                        } else {
                            gpui::Hsla::from(palette.canvas_bg)
                        })
                        .border_1()
                        .border_color(if sel {
                            palette.accent
                        } else {
                            palette.border
                        })
                        .hover(move |s| s.bg(hover_bg))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(if sel {
                                            active_accent_text
                                        } else {
                                            palette.text_primary
                                        })
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(palette.pill_bg)
                                        .text_size(px(10.0))
                                        .text_color(palette.text_secondary)
                                        .child(badge),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_secondary)
                                .child(pro),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child(con),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let prev = this.config.smart_color_engine;
                            this.config.smart_color_engine = target;
                            this.config.smart_color_engine_chosen = true;
                            this.persist_config();
                            if prev != target {
                                this.show_undo_toast(
                                    format!("已切换智能调色引擎：{title}"),
                                    SettingsUndoAction::SmartColorEngine(prev),
                                    cx,
                                );
                            } else {
                                cx.notify();
                            }
                        }))
                };

                let render_field = |id: &'static str,
                                    label: &'static str,
                                    placeholder: &'static str,
                                    target: ActiveTextInput,
                                    buf: &crate::interaction::RenameTextBuffer,
                                    masked: bool| {
                    let focused = self.active_text_input == target;
                    let raw_text = buf.text();
                    let is_empty = raw_text.is_empty();
                    let focus_handle = self.focus_handle.clone();
                    let view_entity = cx.entity();

                    let display_el = if is_empty && !focused {
                        div()
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(placeholder)
                    } else if masked && !focused {
                        let dots = "•".repeat(raw_text.chars().count().clamp(6, 28));
                        div().text_color(palette.text_primary).child(dots)
                    } else if masked && focused {
                        let dots = "•".repeat(raw_text.chars().count().min(36));
                        div()
                            .flex()
                            .items_center()
                            .text_color(palette.text_primary)
                            .child(dots)
                            .child(div().w(px(1.5)).h(px(15.0)).bg(palette.accent))
                    } else {
                        let (b, s, a) = buf.visual_segments();
                        let bs = b.to_owned();
                        let ss = s.to_owned();
                        let as_ = a.to_owned();
                        let has_s = !ss.is_empty();
                        div()
                            .flex()
                            .items_center()
                            .whitespace_nowrap()
                            .text_color(palette.text_primary)
                            .when(!bs.is_empty(), |e| e.child(bs))
                            .when(has_s, |e| {
                                e.child(
                                    div()
                                        .px(px(2.0))
                                        .rounded(px(3.0))
                                        .bg(palette.accent)
                                        .text_color(gpui::rgb(0xFFFFFF))
                                        .child(ss),
                                )
                            })
                            .when(focused && !has_s, |e| {
                                e.child(div().w(px(1.5)).h(px(15.0)).bg(palette.accent))
                            })
                            .when(!as_.is_empty(), |e| e.child(as_))
                    };

                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(palette.text_secondary)
                                .child(label),
                        )
                        .child(
                            div()
                                .id(id)
                                .relative()
                                .w_full()
                                .h(px(32.0))
                                .px(px(10.0))
                                .rounded(px(7.0))
                                .overflow_hidden()
                                .bg(palette.canvas_bg)
                                .border_1()
                                .border_color(if focused {
                                    palette.accent
                                } else {
                                    palette.border
                                })
                                .flex()
                                .items_center()
                                .text_size(px(12.0))
                                .cursor_text()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                        this.active_text_input = target;
                                        if let Some(b) = this.active_text_buffer_mut() {
                                            if ev.click_count >= 2 {
                                                b.select_all();
                                            } else {
                                                b.clear_selection();
                                                b.move_end();
                                            }
                                        }
                                        cx.notify();
                                    }),
                                )
                                .when(focused, |el| {
                                    el.child(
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
                                })
                                .child(display_el),
                        )
                };

                let preset_chip = |id: &'static str,
                                   label: &'static str,
                                   url: &'static str,
                                   model: &'static str| {
                    pill_button(
                        id,
                        label,
                        None,
                        None,
                        self.config.cloud_vision.model.eq_ignore_ascii_case(model),
                        palette,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.config.cloud_vision.base_url = url.to_owned();
                        this.config.cloud_vision.model = model.to_owned();
                        this.config.smart_color_engine = SmartColorEngine::CloudVisionLlm;
                        this.config.smart_color_engine_chosen = true;
                        this.reload_ai_text_buffers_from_config();
                        this.persist_config();
                        cx.notify();
                    }))
                };

                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .pb(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .child(section_title("智能调色引擎"))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(engine_card(
                                        "set-eng-lut",
                                        "本地 AI 大师（NPU / GPU）",
                                        "推荐默认",
                                        "优：离线免费，NPU/显卡毫秒全工具精修",
                                        "缺：不支持自由长文本审美指令",
                                        SmartColorEngine::LocalAdaptiveLut,
                                    ))
                                    .child(engine_card(
                                        "set-eng-vlm",
                                        "云端视觉大模型（OpenAI 兼容）",
                                        "自填 Key",
                                        "优：懂画面语义与文字审美指令",
                                        "缺：需联网配 Key，耗时数秒",
                                        SmartColorEngine::CloudVisionLlm,
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(6.0))
                            .border_t_1()
                            .border_color(palette.border_subtle)
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(section_title("本地 NPU / GPU（DirectML）硬件加速与模型包（免打包）"))
                            .child(
                                div()
                                    .p(px(8.0))
                                    .rounded(px(8.0))
                                    .bg(palette.surface_elevated)
                                    .border_1()
                                    .border_color(palette.border_subtle)
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(palette.text_primary)
                                            .truncate()
                                            .child(self.npu_probe.runtime_summary.clone()),
                                    )
                                    .child({
                                        let cur_acc = self.config.effective_ai_accelerator();
                                        let acc_modes = [
                                            AiAcceleratorMode::Auto,
                                            AiAcceleratorMode::PreferNpu,
                                            AiAcceleratorMode::PreferGpu,
                                            AiAcceleratorMode::CpuOnly,
                                        ];
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(palette.text_muted)
                                                    .child("算力调度："),
                                            )
                                            .children(acc_modes.into_iter().enumerate().map(
                                                |(idx, mode)| {
                                                    let active = cur_acc == mode;
                                                    pill_button(
                                                        match idx {
                                                            0 => "btn-acc-auto",
                                                            1 => "btn-acc-npu",
                                                            2 => "btn-acc-gpu",
                                                            _ => "btn-acc-cpu",
                                                        },
                                                        mode.label_zh(),
                                                        None,
                                                        None,
                                                        active,
                                                        palette,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.config.ai_accelerator = mode;
                                                        this.config.npu_ai_enabled =
                                                            mode != AiAcceleratorMode::CpuOnly;
                                                        this.persist_config();
                                                        this.film_semantic_masks = None;
                                                        this.master_film_presets.clear();
                                                        this.master_film_thumbnails = None;
                                                        if this.adjust_presence.is_open() {
                                                            this.refresh_film_gallery_for_current_photo(cx);
                                                        }
                                                        cx.notify();
                                                    }))
                                                },
                                            ))
                                    })
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(palette.text_secondary)
                                            .truncate()
                                            .child(format!(
                                                "基础包：{}/{}（{:.1} MB）· NPU Pro 专业包：{}/{}（{:.0} MB · 景深/发丝抠图/暗光/审美/AI降噪）",
                                                self.model_pack_status.installed_count,
                                                self.model_pack_status.total_count,
                                                self.model_pack_status.installed_bytes as f64
                                                    / (1024.0 * 1024.0),
                                                self.model_pack_status.pro_installed_count,
                                                self.model_pack_status.pro_total_count,
                                                self.model_pack_status.pro_installed_bytes as f64
                                                    / (1024.0 * 1024.0),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                pill_button_disabled(
                                                    "btn-set-dl-models",
                                                    if self.model_download_in_flight {
                                                        "基础包下载中…"
                                                    } else if self.model_pack_status.is_complete() {
                                                        "基础包已就绪"
                                                    } else {
                                                        "下载基础包 (27MB)"
                                                    },
                                                    None,
                                                    None,
                                                    !self.model_pack_status.is_complete(),
                                                    self.model_download_in_flight,
                                                    palette,
                                                )
                                                .when(!self.model_download_in_flight, |el| {
                                                    el.on_click(cx.listener(|this, _, _, cx| {
                                                        this.download_local_ai_models(cx);
                                                    }))
                                                }),
                                            )
                                            .child(
                                                pill_button_disabled(
                                                    "btn-set-dl-pro-models",
                                                    if self.pro_model_download_in_flight {
                                                        "Pro 包下载/预热中…"
                                                    } else if self.model_pack_status.is_pro_complete()
                                                    {
                                                        "NPU Pro 包已就绪（预热缓存）"
                                                    } else {
                                                        "一键下载 NPU Pro 包 (199MB)"
                                                    },
                                                    None,
                                                    None,
                                                    !self.model_pack_status.is_pro_complete(),
                                                    self.pro_model_download_in_flight,
                                                    palette,
                                                )
                                                .when(!self.pro_model_download_in_flight, |el| {
                                                    el.on_click(cx.listener(|this, _, _, cx| {
                                                        this.download_pro_ai_models(cx);
                                                    }))
                                                }),
                                            )
                                            .child(
                                                pill_button(
                                                    "btn-set-open-models-dir",
                                                    "模型目录",
                                                    None,
                                                    None,
                                                    false,
                                                    palette,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.open_ai_models_folder(cx);
                                                })),
                                            ),
                                    )
                                    .when_some(self.model_download_status.as_ref(), |el, status| {
                                        el.child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(active_accent_text)
                                                .truncate()
                                                .child(status.clone()),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(6.0))
                            .border_t_1()
                            .border_color(palette.border_subtle)
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(section_title(
                                "云端视觉模型配置（OpenAI 兼容格式 · 默认 DeepSeek，支持任意兼容接口）",
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .child(preset_chip(
                                        "ai-pre-deepseek",
                                        "DeepSeek Flash",
                                        "https://api.deepseek.com/v1",
                                        "deepseek-flash",
                                    ))
                                    .child(preset_chip(
                                        "ai-pre-qwen",
                                        "通义千问 Qwen-VL",
                                        "https://dashscope.aliyuncs.com/compatible-mode/v1",
                                        "qwen-vl-max",
                                    ))
                                    .child(preset_chip(
                                        "ai-pre-glm",
                                        "智谱 GLM-4V Flash",
                                        "https://open.bigmodel.cn/api/paas/v4",
                                        "glm-4v-flash",
                                    ))
                                    .child(preset_chip(
                                        "ai-pre-ollama",
                                        "本机 Ollama",
                                        "http://127.0.0.1:11434/v1",
                                        "qwen2.5vl:7b",
                                    )),
                            )
                            .child(render_field(
                                "ai-input-url",
                                "API Base URL（OpenAI 兼容接口地址）",
                                "https://api.deepseek.com/v1",
                                ActiveTextInput::AiBaseUrl,
                                &self.ai_url_buf,
                                false,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_end()
                                    .gap(px(8.0))
                                    .child(div().flex_1().child(render_field(
                                        "ai-input-key",
                                        "API Key（点击后可直接 Ctrl+V 粘贴，仅存本机）",
                                        "sk-...（本机 Ollama 可留空）",
                                        ActiveTextInput::AiApiKey,
                                        &self.ai_key_buf,
                                        !self.ai_key_revealed,
                                    )))
                                    .child(
                                        pill_button(
                                            "ai-toggle-key-vis",
                                            if self.ai_key_revealed { "隐藏" } else { "显示" },
                                            None,
                                            None,
                                            self.ai_key_revealed,
                                            palette,
                                        )
                                        .h(px(32.0))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.ai_key_revealed = !this.ai_key_revealed;
                                            cx.notify();
                                        })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(8.0))
                                    .child(div().flex_1().min_w_0().child(render_field(
                                        "ai-input-model",
                                        "视觉模型名称 (Model)",
                                        "deepseek-flash",
                                        ActiveTextInput::AiModel,
                                        &self.ai_model_buf,
                                        false,
                                    )))
                                    .child(div().flex_1().min_w_0().child(render_field(
                                        "ai-input-style",
                                        "默认调色风格偏好（可选）",
                                        "如：自然通透，保护肤色",
                                        ActiveTextInput::AiStyleHint,
                                        &self.ai_style_buf,
                                        false,
                                    ))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        pill_button_disabled(
                                            "btn-test-ai-conn",
                                            if self.ai_conn_testing {
                                                "测试中…"
                                            } else {
                                                "测试连接"
                                            },
                                            None,
                                            None,
                                            false,
                                            self.ai_conn_testing,
                                            palette,
                                        )
                                        .when(!self.ai_conn_testing, |el| {
                                            el.on_click(cx.listener(|this, _, _, cx| {
                                                this.test_cloud_vision_connection(cx);
                                            }))
                                        }),
                                    )
                                    .when_some(self.ai_conn_status.as_ref(), |el, (ok, msg)| {
                                        el.child(
                                            div()
                                                .flex_1()
                                                .text_size(px(11.5))
                                                .text_color(if *ok {
                                                    active_accent_text
                                                } else {
                                                    palette.danger_hover
                                                })
                                                .truncate()
                                                .child(msg.clone()),
                                        )
                                    }),
                            )
                            .child(hint_text(
                                "隐私保护：云端审图仅发送 ≤1024px 压缩预览图并剥离 EXIF/GPS 隐私信息，内置高光防过曝护栏。".into(),
                            )),
                    )
            }
        };

        div()
            .id(tab.scroll_id())
            .size_full()
            .overflow_y_scroll()
            .pr(px(4.0))
            .child(content)
            .into_any_element()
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
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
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
                                    .child("将 Aperturea 设为默认图片查看器？"),
                            )
                            .child(
                                icon_button(
                                    "btn-x-first-run",
                                    icons::ICON_WIN_CLOSE,
                                    false,
                                    palette,
                                )
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    this.set_hover_tooltip(*hovered, "暂不设置并关闭", Some("Esc"), cx);
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.first_run_prompt_completed = true;
                                    this.config.smart_color_engine_chosen = true;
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
                                    "全部格式（含相机 RAW）",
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
                            .pt(px(10.0))
                            .border_t_1()
                            .border_color(palette.border_subtle)
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(palette.text_primary)
                                    .child("智能调色引擎（可随时在设置中切换）"),
                            )
                            .child({
                                let eng = self.config.smart_color_engine;
                                let accent_txt = if palette.is_dark {
                                    gpui::rgb(0xC4B5FD)
                                } else {
                                    palette.accent
                                };
                                let fr_eng = |id: &'static str,
                                              title: &'static str,
                                              pro: &'static str,
                                              con: &'static str,
                                              target: SmartColorEngine| {
                                    let sel = eng == target;
                                    let hover_bg = palette.pill_hover;
                                    div()
                                        .id(id)
                                        .flex_1()
                                        .p(px(10.0))
                                        .rounded(px(8.0))
                                        .cursor_pointer()
                                        .bg(if sel {
                                            gpui::Hsla::from(palette.accent_soft)
                                        } else {
                                            gpui::Hsla::from(palette.canvas_bg)
                                        })
                                        .border_1()
                                        .border_color(if sel {
                                            palette.accent
                                        } else {
                                            palette.border
                                        })
                                        .hover(move |s| s.bg(hover_bg))
                                        .flex()
                                        .flex_col()
                                        .gap(px(3.0))
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(if sel {
                                                    accent_txt
                                                } else {
                                                    palette.text_primary
                                                })
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(palette.text_secondary)
                                                .child(pro),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(palette.text_muted)
                                                .child(con),
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.config.smart_color_engine = target;
                                            this.config.smart_color_engine_chosen = true;
                                            this.persist_config();
                                            cx.notify();
                                        }))
                                };
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(fr_eng(
                                        "fr-eng-lut",
                                        "本地超轻量 AI 3D LUT（默认）",
                                        "优：离线免费，毫秒级出图",
                                        "缺：不懂复杂审美指令",
                                        SmartColorEngine::LocalAdaptiveLut,
                                    ))
                                    .child(fr_eng(
                                        "fr-eng-vlm",
                                        "云端视觉大模型（OpenAI 兼容）",
                                        "优：懂画面语义，审美上限高",
                                        "缺：需联网配 Key，耗时数秒",
                                        SmartColorEngine::CloudVisionLlm,
                                    ))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .mt(px(4.0))
                            .child(
                                pill_button("fr-skip", "暂不关联", None, None, false, palette)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.config.first_run_prompt_completed = true;
                                        this.config.smart_color_engine_chosen = true;
                                        this.persist_config();
                                        this.first_run_presence.close();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                primary_button("fr-confirm", "完成并应用", None, palette)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.config.smart_color_engine_chosen = true;
                                        this.persist_config();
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

        let (before_sel, selected_txt, after_sel) = self.rename_buffer.visual_segments();
        let before_str = before_sel.to_owned();
        let sel_str = selected_txt.to_owned();
        let after_str = after_sel.to_owned();
        let has_sel = !sel_str.is_empty();

        div()
            .id("rename-backdrop")
            .absolute()
            .inset_0()
            .occlude()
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
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("rename-card")
                    .w(px(440.0))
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
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .text_color(palette.text_primary)
                                    .child(if is_paired {
                                        "重命名文件（同步重命名 RAW + JPG 配对）"
                                    } else {
                                        "重命名文件"
                                    }),
                            )
                            .child(
                                icon_button("btn-x-rename", icons::ICON_WIN_CLOSE, false, palette)
                                    .on_hover(cx.listener(|this, hovered, _, cx| {
                                        this.set_hover_tooltip(*hovered, "取消重命名", Some("Esc"), cx);
                                    }))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.rename_presence.close();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("rename-input-box")
                                    .relative()
                                    .flex_1()
                                    .h(px(36.0))
                                    .px(px(10.0))
                                    .rounded(px(7.0))
                                    .overflow_hidden()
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
                                    .cursor_text()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                                            if ev.click_count >= 2 {
                                                this.rename_buffer.select_all();
                                            } else {
                                                this.rename_buffer.clear_selection();
                                                this.rename_buffer.move_end();
                                            }
                                            cx.notify();
                                        }),
                                    )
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
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .whitespace_nowrap()
                                            .when(!before_str.is_empty(), |el| el.child(before_str))
                                            .when(has_sel, |el| {
                                                el.child(
                                                    div()
                                                        .px(px(2.0))
                                                        .rounded(px(3.0))
                                                        .bg(palette.accent)
                                                        .text_color(gpui::rgb(0xFFFFFF))
                                                        .child(sel_str),
                                                )
                                            })
                                            .when(!has_sel, |el| {
                                                el.child(
                                                    div()
                                                        .w(px(1.5))
                                                        .h(px(16.0))
                                                        .bg(palette.accent)
                                                        .flex_shrink_0(),
                                                )
                                            })
                                            .when(!after_str.is_empty(), |el| el.child(after_str)),
                                    ),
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
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_muted)
                            .child("支持直接输入替换全选文件名、Ctrl+A 全选、Ctrl+C/V 复制粘贴"),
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

    pub(crate) fn render_delete_confirm_modal(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.delete_confirm_presence.progress();
        let slide_y = (1.0 - p) * 12.0;
        let Some(pending) = &self.pending_delete_confirm else {
            return div().id("delete-confirm-empty");
        };
        let title = pending.title.clone();
        let detail = pending.detail.clone();
        let is_paired = pending.is_paired_both;
        let skip_session = self.skip_delete_confirm_session;
        let warn_color = if palette.is_dark {
            gpui::rgb(0xF59E0B)
        } else {
            gpui::rgb(0xD97706)
        };

        div()
            .id("delete-confirm-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(with_alpha(palette.backdrop, p))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.cancel_pending_delete(cx);
                }),
            )
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("delete-confirm-card")
                    .w(px(448.0))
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
                    .gap(px(12.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(9.0))
                                    .child(svg_icon(icons::ICON_WARNING, 19.0, warn_color))
                                    .child(
                                        div()
                                            .text_size(px(15.5))
                                            .text_color(palette.text_primary)
                                            .child(title),
                                    ),
                            )
                            .child(
                                icon_button("btn-x-delete-confirm", icons::ICON_WIN_CLOSE, false, palette)
                                    .on_hover(cx.listener(|this, hovered, _, cx| {
                                        this.set_hover_tooltip(*hovered, "取消删除", Some("Esc"), cx);
                                    }))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_pending_delete(cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded(px(8.0))
                            .bg(palette.canvas_bg)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .text_size(px(12.5))
                            .text_color(palette.text_primary)
                            .child(detail),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(palette.text_secondary)
                            .child(if is_paired {
                                "文件将安全移入 Windows 回收站（后续可在系统回收站还原；如需仅删当前层可在偏好设置中调整）。"
                            } else {
                                "文件将安全移入 Windows 回收站，随时可从系统回收站还原。"
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .mt(px(4.0))
                            .child(
                                pill_button(
                                    "del-skip-session",
                                    "本次运行不再提示",
                                    skip_session.then_some(icons::ICON_CHECK),
                                    None,
                                    skip_session,
                                    palette,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.skip_delete_confirm_session =
                                        !this.skip_delete_confirm_session;
                                    cx.notify();
                                })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        pill_button(
                                            "del-cancel",
                                            "取消 (Esc)",
                                            None,
                                            None,
                                            false,
                                            palette,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_pending_delete(cx);
                                        })),
                                    )
                                    .child(
                                        danger_button("del-confirm", "移入回收站 (Enter)", palette)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.confirm_pending_delete(cx);
                                            })),
                                    ),
                            ),
                    ),
            )
    }
}
