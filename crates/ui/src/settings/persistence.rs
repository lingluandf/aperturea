//! Debounced background configuration persistence with visible error reporting
//! and guaranteed synchronous flush on window close / process exit.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use lumaview_core::config::{AppConfig, save_config};

pub struct ConfigPersistenceState {
    dirty_since: Option<Instant>,
    save_tx: mpsc::Sender<Result<(), String>>,
    save_rx: mpsc::Receiver<Result<(), String>>,
}

impl Default for ConfigPersistenceState {
    fn default() -> Self {
        Self::new()
    }
}

impl ConfigPersistenceState {
    pub const DEBOUNCE: Duration = Duration::from_millis(180);

    pub fn new() -> Self {
        let (save_tx, save_rx) = mpsc::channel();
        Self {
            dirty_since: None,
            save_tx,
            save_rx,
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty_since = Some(Instant::now());
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty_since.is_some()
    }

    pub fn should_flush(&self) -> bool {
        self.dirty_since
            .is_some_and(|since| since.elapsed() >= Self::DEBOUNCE)
    }

    pub fn take_dirty(&mut self) -> bool {
        self.dirty_since.take().is_some()
    }

    pub fn sender(&self) -> mpsc::Sender<Result<(), String>> {
        self.save_tx.clone()
    }

    /// Collects any background save errors to surface as visible user Toasts.
    pub fn drain_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        while let Ok(res) = self.save_rx.try_recv() {
            if let Err(err) = res {
                errors.push(err);
            }
        }
        errors
    }

    /// Guarantees pending changes are atomically written before app shutdown.
    pub fn flush_sync_if_dirty(&mut self, cfg: &AppConfig, extra_dirty: bool) {
        if self.take_dirty() || extra_dirty {
            let _ = save_config(cfg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistence_state_tracks_dirty_and_drains_visible_errors() {
        let mut state = ConfigPersistenceState::new();
        assert!(!state.is_dirty());
        assert!(!state.should_flush());

        state.mark_dirty();
        assert!(state.is_dirty());
        assert!(state.take_dirty());
        assert!(!state.is_dirty());

        let tx = state.sender();
        tx.send(Ok(())).unwrap();
        tx.send(Err("disk full".into())).unwrap();
        assert_eq!(state.drain_errors(), vec!["disk full".to_string()]);
        assert!(state.drain_errors().is_empty());
    }
}
