//! Settings modal lifecycle actions, Undo Toast restoration, and two-step cache clear confirmation.

use std::time::{Duration, Instant};

use gpui::Context;
use lumaview_core::formats::all_supported_extensions;
use lumaview_platform_win::associations::query_association_status;

use crate::app::{ActiveTextInput, LumaViewApp};
use crate::settings::state::{SettingsTab, SettingsUndoAction};

impl LumaViewApp {
    pub fn select_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if self.settings_tab == tab {
            return;
        }
        self.active_text_input = ActiveTextInput::None;
        self.clear_cache_confirm_until = None;
        self.settings_tab = tab;
        self.settings_tab_anim
            .select(tab.index(), self.config.reduced_motion);
        cx.notify();
    }

    pub fn step_settings_tab(&mut self, delta: isize, cx: &mut Context<Self>) {
        let next = self.settings_tab.step(delta);
        self.select_settings_tab(next, cx);
    }

    pub fn close_settings_modal(&mut self, cx: &mut Context<Self>) {
        self.active_text_input = ActiveTextInput::None;
        self.clear_cache_confirm_until = None;
        self.settings_presence.close();
        if self.config_persistence.take_dirty() {
            self.flush_config_async(cx);
        }
        cx.notify();
    }

    pub fn open_settings_modal(&mut self, cx: &mut Context<Self>) {
        self.open_settings_modal_tab(self.settings_tab, cx);
    }

    pub fn open_settings_modal_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.active_tooltip = None;
        self.close_menus(cx);
        self.toast.dismiss();
        self.clear_cache_confirm_until = None;
        let already_open = self.settings_presence.is_open();
        self.settings_tab = tab;
        if already_open {
            self.settings_tab_anim
                .select(tab.index(), self.config.reduced_motion);
        } else {
            self.settings_tab_anim.snap_to(tab.index());
        }
        self.active_text_input = ActiveTextInput::None;
        self.reload_ai_text_buffers_from_config();
        self.assoc_statuses = query_association_status(all_supported_extensions());
        self.settings_presence.open();
        cx.notify();
    }

    pub fn apply_settings_undo(&mut self, cx: &mut Context<Self>) {
        let Some(undo) = self.pending_settings_undo.take() else {
            return;
        };
        match undo {
            SettingsUndoAction::RamBudgetMb(prev_mb) => {
                let clamped = prev_mb.clamp(512, self.safe_ram_cap_mb);
                self.config.cache.ram_budget_mb = clamped;
                self.cache
                    .set_ram_budget_bytes((clamped as usize) * 1024 * 1024);
            }
            SettingsUndoAction::PairingEnabled(prev) => {
                self.config.pairing_enabled = prev;
                self.rescan_current_dir(cx);
            }
            SettingsUndoAction::PairedDragPolicy(prev) => {
                self.config.paired_drag_policy = prev;
            }
            SettingsUndoAction::PairedDeletePolicy(prev) => {
                self.config.paired_delete_policy = prev;
            }
            SettingsUndoAction::OpenFolderMode(prev) => {
                self.config.open_folder_in = prev;
            }
            SettingsUndoAction::ExportFormat(prev) => {
                self.config.adjustment_export_format = prev;
            }
            SettingsUndoAction::SmartColorEngine(prev) => {
                self.config.smart_color_engine = prev;
            }
        }
        self.persist_config();
        self.show_toast("已撤销设置更改", Some(self.palette().accent), cx);
    }

    pub fn is_clear_cache_armed(&self) -> bool {
        self.clear_cache_confirm_until
            .is_some_and(|until| Instant::now() < until)
    }

    /// Two-step confirmation for clearing the L3 disk cache to prevent accidental data loss.
    pub fn confirm_or_clear_disk_cache(&mut self, cx: &mut Context<Self>) {
        if self.is_clear_cache_armed() {
            self.clear_cache_confirm_until = None;
            match self.cache.clear_disk_cache() {
                Ok(()) => self.show_toast("已清空本地磁盘缓存", Some(self.palette().accent), cx),
                Err(err) => self.show_toast(format!("清空缓存失败：{err}"), None, cx),
            }
        } else {
            self.clear_cache_confirm_until = Some(Instant::now() + Duration::from_secs(4));
            self.show_toast("再次点击按钮以确认清空本地磁盘缓存（4 秒内有效）", None, cx);
        }
    }
}
