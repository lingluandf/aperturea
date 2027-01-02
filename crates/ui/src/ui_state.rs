//! Unified UI state coordinator: strongly-typed Overlay/Drawer/Menu taxonomy,
//! single-source-of-truth Escape priority stack, and deterministic OpenIntent ViewMode routing.

use lumaview_core::config::OpenFolderMode;

pub use crate::settings::state::{SettingsTab, SettingsUndoAction};
use crate::views::gallery::ViewMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimaryView {
    Gallery,
    Viewer,
}

impl From<ViewMode> for PrimaryView {
    fn from(mode: ViewMode) -> Self {
        match mode {
            ViewMode::Gallery => Self::Gallery,
            ViewMode::Viewer => Self::Viewer,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
    None,
    DeleteConfirm,
    Rename,
    Settings,
    Shortcuts,
    FirstRun,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightDrawer {
    None,
    Inspector,
    Adjust,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuState {
    Closed,
    Main,
    Context,
    Submenu,
}

/// Pure UI state snapshot used by `OverlayTransitionCoordinator` and `resolve_escape_action`
/// so Escape order, pointer blocking, and toast anchoring share one single source of truth.
#[derive(Clone, Copy, Debug, Default)]
pub struct UiSnapshot {
    pub in_gallery: bool,
    pub editing_text: bool,
    pub wb_eyedropper_active: bool,
    pub delete_confirm_open: bool,
    pub rename_open: bool,
    pub settings_open: bool,
    pub shortcuts_open: bool,
    pub first_run_open: bool,
    pub submenu_open: bool,
    pub menu_open: bool,
    pub menu_is_context: bool,
    pub export_popover_open: bool,
    pub adjust_drawer_open: bool,
    pub inspector_drawer_open: bool,
    pub compare_active: bool,
    pub gallery_has_selection: bool,
    pub gallery_has_type_ahead: bool,
    pub is_fullscreen: bool,
    pub can_return_to_gallery: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeAction {
    CancelDeleteConfirm,
    CloseRename,
    DismissTextInput,
    CancelWbEyedropper,
    CloseSubmenu,
    CloseMenu,
    CloseSettings,
    CloseShortcuts,
    CloseFirstRun,
    CloseExportPopover,
    CloseAdjustDrawer,
    CloseInspector,
    ExitCompare,
    ClearGallerySelection,
    ClearGalleryTypeAhead,
    ExitFullscreen,
    ReturnToGallery,
    Noop,
}

pub struct OverlayTransitionCoordinator;

impl OverlayTransitionCoordinator {
    pub fn active_overlay(snap: &UiSnapshot) -> Overlay {
        if snap.delete_confirm_open {
            Overlay::DeleteConfirm
        } else if snap.rename_open {
            Overlay::Rename
        } else if snap.settings_open {
            Overlay::Settings
        } else if snap.shortcuts_open {
            Overlay::Shortcuts
        } else if snap.first_run_open {
            Overlay::FirstRun
        } else {
            Overlay::None
        }
    }

    pub fn active_drawer(snap: &UiSnapshot) -> RightDrawer {
        if snap.adjust_drawer_open {
            RightDrawer::Adjust
        } else if snap.inspector_drawer_open {
            RightDrawer::Inspector
        } else {
            RightDrawer::None
        }
    }

    pub fn menu_state(snap: &UiSnapshot) -> MenuState {
        if !snap.menu_open {
            MenuState::Closed
        } else if snap.submenu_open {
            MenuState::Submenu
        } else if snap.menu_is_context {
            MenuState::Context
        } else {
            MenuState::Main
        }
    }

    pub fn is_blocking_input(snap: &UiSnapshot) -> bool {
        snap.menu_open || Self::active_overlay(snap) != Overlay::None
    }

    pub fn toast_above_modals(snap: &UiSnapshot) -> bool {
        Self::active_overlay(snap) != Overlay::None
    }

    /// Ensures Toast remains layered above modals even while a modal is mid-exit animation.
    pub fn toast_above_modals_including_exiting(
        snap: &UiSnapshot,
        any_modal_rendering: bool,
    ) -> bool {
        any_modal_rendering || Self::toast_above_modals(snap)
    }
}

/// Authoritative global Escape priority stack shared across both Gallery and Viewer modes:
/// 1. Destructive confirmation / active Rename / active text input
/// 2. Eyedropper tool / Submenu / Main or Context menu
/// 3. Modals (Settings, Shortcuts, FirstRun)
/// 4. Export popover / Right drawers (Adjust, Inspector) / 2-Up Compare
/// 5. Gallery transient states (selection, type-ahead)
/// 6. Fullscreen exit
/// 7. Viewer -> Gallery return
pub fn resolve_escape_action(snap: &UiSnapshot) -> EscapeAction {
    if snap.delete_confirm_open {
        return EscapeAction::CancelDeleteConfirm;
    }
    if snap.rename_open {
        return EscapeAction::CloseRename;
    }
    if snap.editing_text {
        return EscapeAction::DismissTextInput;
    }
    if snap.wb_eyedropper_active {
        return EscapeAction::CancelWbEyedropper;
    }
    if snap.submenu_open && snap.menu_open {
        return EscapeAction::CloseSubmenu;
    }
    if snap.menu_open {
        return EscapeAction::CloseMenu;
    }
    if snap.settings_open {
        return EscapeAction::CloseSettings;
    }
    if snap.shortcuts_open {
        return EscapeAction::CloseShortcuts;
    }
    if snap.first_run_open {
        return EscapeAction::CloseFirstRun;
    }
    if snap.export_popover_open {
        return EscapeAction::CloseExportPopover;
    }
    if snap.adjust_drawer_open {
        return EscapeAction::CloseAdjustDrawer;
    }
    if snap.inspector_drawer_open {
        return EscapeAction::CloseInspector;
    }
    if snap.compare_active {
        return EscapeAction::ExitCompare;
    }
    if snap.in_gallery {
        if snap.gallery_has_selection {
            return EscapeAction::ClearGallerySelection;
        }
        if snap.gallery_has_type_ahead {
            return EscapeAction::ClearGalleryTypeAhead;
        }
        if snap.is_fullscreen {
            return EscapeAction::ExitFullscreen;
        }
        return EscapeAction::Noop;
    }
    if snap.is_fullscreen {
        return EscapeAction::ExitFullscreen;
    }
    if snap.can_return_to_gallery {
        return EscapeAction::ReturnToGallery;
    }
    EscapeAction::Noop
}

/// Deterministic target `ViewMode` for any file or folder open request.
/// - Opening a specific file ALWAYS enters `ViewMode::Viewer`.
/// - Opening a folder honors `OpenFolderMode` regardless of the previous mode (eliminating
///   stale Gallery or stale Viewer frames when switching directories).
pub fn resolve_open_intent(opening_folder: bool, open_folder_mode: OpenFolderMode) -> ViewMode {
    if !opening_folder {
        ViewMode::Viewer
    } else {
        match open_folder_mode {
            OpenFolderMode::Gallery => ViewMode::Gallery,
            OpenFolderMode::Viewer => ViewMode::Viewer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_tab_falls_back_safely_on_invalid_indices_and_steps_cleanly() {
        assert_eq!(SettingsTab::from_index(0), SettingsTab::DragAndPair);
        assert_eq!(SettingsTab::from_index(4), SettingsTab::SmartColor);
        assert_eq!(SettingsTab::from_index(5), SettingsTab::DragAndPair);
        assert_eq!(SettingsTab::from_index(usize::MAX), SettingsTab::DragAndPair);

        assert_eq!(SettingsTab::DragAndPair.step(-1), SettingsTab::DragAndPair);
        assert_eq!(SettingsTab::DragAndPair.step(1), SettingsTab::Cache);
        assert_eq!(SettingsTab::SmartColor.step(1), SettingsTab::SmartColor);
        assert_eq!(SettingsTab::SmartColor.step(-1), SettingsTab::Appearance);

        // Every tab must have a distinct scroll key
        let mut ids: Vec<_> = SettingsTab::ALL.iter().map(|t| t.scroll_id()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), SettingsTab::ALL.len());
    }

    #[test]
    fn escape_priority_stack_resolves_all_overlay_and_view_layers_deterministically() {
        // Text editing inside Settings takes precedence over closing Settings
        let mut snap = UiSnapshot {
            settings_open: true,
            editing_text: true,
            ..Default::default()
        };
        assert_eq!(resolve_escape_action(&snap), EscapeAction::DismissTextInput);

        // Second Esc closes Settings
        snap.editing_text = false;
        assert_eq!(resolve_escape_action(&snap), EscapeAction::CloseSettings);

        // Submenu closes before parent menu
        let menu_snap = UiSnapshot {
            menu_open: true,
            submenu_open: true,
            ..Default::default()
        };
        assert_eq!(resolve_escape_action(&menu_snap), EscapeAction::CloseSubmenu);
        assert_eq!(
            resolve_escape_action(&UiSnapshot {
                menu_open: true,
                ..Default::default()
            }),
            EscapeAction::CloseMenu
        );

        // Viewer layered unwind: export popover -> adjust drawer -> compare -> fullscreen -> gallery
        assert_eq!(
            resolve_escape_action(&UiSnapshot {
                export_popover_open: true,
                adjust_drawer_open: true,
                can_return_to_gallery: true,
                ..Default::default()
            }),
            EscapeAction::CloseExportPopover
        );
        assert_eq!(
            resolve_escape_action(&UiSnapshot {
                adjust_drawer_open: true,
                can_return_to_gallery: true,
                ..Default::default()
            }),
            EscapeAction::CloseAdjustDrawer
        );
        assert_eq!(
            resolve_escape_action(&UiSnapshot {
                is_fullscreen: true,
                can_return_to_gallery: true,
                ..Default::default()
            }),
            EscapeAction::ExitFullscreen
        );
        assert_eq!(
            resolve_escape_action(&UiSnapshot {
                can_return_to_gallery: true,
                ..Default::default()
            }),
            EscapeAction::ReturnToGallery
        );

        // Gallery layered unwind: selection -> type-ahead -> fullscreen -> noop
        assert_eq!(
            resolve_escape_action(&UiSnapshot {
                in_gallery: true,
                gallery_has_selection: true,
                gallery_has_type_ahead: true,
                ..Default::default()
            }),
            EscapeAction::ClearGallerySelection
        );
        assert_eq!(
            resolve_escape_action(&UiSnapshot {
                in_gallery: true,
                gallery_has_type_ahead: true,
                ..Default::default()
            }),
            EscapeAction::ClearGalleryTypeAhead
        );
        assert_eq!(
            resolve_escape_action(&UiSnapshot {
                in_gallery: true,
                ..Default::default()
            }),
            EscapeAction::Noop
        );
    }

    #[test]
    fn open_intent_matrix_covers_all_file_and_folder_combinations() {
        assert_eq!(
            resolve_open_intent(false, OpenFolderMode::Gallery),
            ViewMode::Viewer
        );
        assert_eq!(
            resolve_open_intent(false, OpenFolderMode::Viewer),
            ViewMode::Viewer
        );
        assert_eq!(
            resolve_open_intent(true, OpenFolderMode::Gallery),
            ViewMode::Gallery
        );
        assert_eq!(
            resolve_open_intent(true, OpenFolderMode::Viewer),
            ViewMode::Viewer
        );
    }

    #[test]
    fn overlay_coordinator_keeps_toast_above_exiting_modals_and_tracks_layers() {
        let closed = UiSnapshot::default();
        assert_eq!(OverlayTransitionCoordinator::active_overlay(&closed), Overlay::None);
        assert!(!OverlayTransitionCoordinator::is_blocking_input(&closed));
        assert!(!OverlayTransitionCoordinator::toast_above_modals_including_exiting(&closed, false));

        // While a modal is mid-exit (open=false, rendering=true), toast must stay above it
        assert!(OverlayTransitionCoordinator::toast_above_modals_including_exiting(&closed, true));

        let settings_and_drawer = UiSnapshot {
            settings_open: true,
            adjust_drawer_open: true,
            menu_open: true,
            submenu_open: true,
            ..Default::default()
        };
        assert_eq!(
            OverlayTransitionCoordinator::active_overlay(&settings_and_drawer),
            Overlay::Settings
        );
        assert_eq!(
            OverlayTransitionCoordinator::active_drawer(&settings_and_drawer),
            RightDrawer::Adjust
        );
        assert_eq!(
            OverlayTransitionCoordinator::menu_state(&settings_and_drawer),
            MenuState::Submenu
        );
        assert!(OverlayTransitionCoordinator::is_blocking_input(&settings_and_drawer));
        assert!(OverlayTransitionCoordinator::toast_above_modals(&settings_and_drawer));
    }
}
