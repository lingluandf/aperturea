//! Modular Settings architecture separating state, actions, debounced persistence,
//! and responsive sidebar/top-tabs rendering from `LumaViewApp`.

pub mod actions;
pub mod persistence;
pub mod render;
pub mod state;

pub use persistence::ConfigPersistenceState;
pub use state::{
    SettingsEffectTier, SettingsLayoutMode, SettingsTab, SettingsUndoAction, tab_status_summary,
};
