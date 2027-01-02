//! Video playback session coordination & HUD lifecycle policy helpers.

use std::path::{Path, PathBuf};

use lumaview_media::VideoState;

/// Tracks the active video session so stale decode/stream events from a previously opened
/// file are rejected immediately after switching files.
#[derive(Debug, Default)]
pub struct VideoSessionGuard {
    session_id: u64,
    active_path: Option<PathBuf>,
}

impl VideoSessionGuard {
    pub fn open(&mut self, path: PathBuf) -> u64 {
        self.session_id = self.session_id.wrapping_add(1).max(1);
        self.active_path = Some(path);
        self.session_id
    }

    pub fn close(&mut self) {
        self.session_id = self.session_id.wrapping_add(1).max(1);
        self.active_path = None;
    }

    pub fn accepts(&self, session_id: u64, path: &Path) -> bool {
        self.session_id == session_id && self.active_path.as_deref() == Some(path)
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.active_path.as_deref()
    }
}

/// Pure HUD visibility rule derived from `VideoState` and idle state.
pub fn should_auto_hide_video_hud(
    state: VideoState,
    hud_hovered: bool,
    blocking_overlay: bool,
    idle_elapsed_ms: u64,
) -> bool {
    state == VideoState::Playing
        && !hud_hovered
        && !blocking_overlay
        && idle_elapsed_ms >= 2_500
}

pub fn should_keep_video_hud_open(state: VideoState) -> bool {
    matches!(
        state,
        VideoState::Ready | VideoState::Paused | VideoState::Seeking | VideoState::Ended
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_session_guard_and_hud_rules_cover_switch_play_end_and_error() {
        let mut guard = VideoSessionGuard::default();
        let s1 = guard.open(PathBuf::from("clip1.mp4"));
        assert!(guard.accepts(s1, Path::new("clip1.mp4")));

        let s2 = guard.open(PathBuf::from("clip2.mp4"));
        assert!(!guard.accepts(s1, Path::new("clip1.mp4")));
        assert!(guard.accepts(s2, Path::new("clip2.mp4")));

        guard.close();
        assert!(!guard.accepts(s2, Path::new("clip2.mp4")));
        assert!(guard.active_path().is_none());

        assert!(should_auto_hide_video_hud(VideoState::Playing, false, false, 3000));
        assert!(!should_auto_hide_video_hud(VideoState::Playing, true, false, 3000));
        assert!(!should_auto_hide_video_hud(VideoState::Playing, false, true, 3000));
        assert!(!should_auto_hide_video_hud(VideoState::Ended, false, false, 5000));
        assert!(should_keep_video_hud_open(VideoState::Ended));
        assert!(should_keep_video_hud_open(VideoState::Paused));
        assert!(!should_keep_video_hud_open(VideoState::Idle));
    }
}
