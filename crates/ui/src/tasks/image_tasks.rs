//! Image display & cache request coordination rules.

use std::path::Path;

use lumaview_core::scanner::ActiveLayer;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CacheLanePriority {
    /// Background prefetch around the current selection; must never starve current photo.
    Prefetch = 0,
    /// Gallery thumbnail decoding (isolated from display frames).
    Thumbnail = 1,
    /// Active hero photo or compare pane currently requested by the user.
    CurrentPhoto = 2,
}

/// Validates whether an asynchronous image decode response still belongs to the active
/// viewer generation, path, and layer before swapping GPU textures.
pub fn accepts_image_frame(
    live_generation: u64,
    live_path: Option<&Path>,
    live_layer: ActiveLayer,
    result_generation: u64,
    result_path: &Path,
    result_layer: ActiveLayer,
) -> bool {
    live_generation == result_generation
        && live_layer == result_layer
        && live_path.is_some_and(|p| p == result_path)
}

/// Video frames must never be inserted into the still-image L2 display cache.
pub fn cacheable_as_still_display(is_video: bool) -> bool {
    !is_video
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_task_guard_rejects_stale_generation_layer_and_video_cache_pollution() {
        let p_a = Path::new("a.jpg");
        let p_b = Path::new("b.jpg");
        assert!(accepts_image_frame(
            5,
            Some(p_a),
            ActiveLayer::CompanionJpg,
            5,
            p_a,
            ActiveLayer::CompanionJpg
        ));
        assert!(!accepts_image_frame(
            6,
            Some(p_a),
            ActiveLayer::CompanionJpg,
            5,
            p_a,
            ActiveLayer::CompanionJpg
        ));
        assert!(!accepts_image_frame(
            5,
            Some(p_b),
            ActiveLayer::CompanionJpg,
            5,
            p_a,
            ActiveLayer::CompanionJpg
        ));
        assert!(!accepts_image_frame(
            5,
            Some(p_a),
            ActiveLayer::RawTrueSensor,
            5,
            p_a,
            ActiveLayer::CompanionJpg
        ));
        assert!(CacheLanePriority::CurrentPhoto > CacheLanePriority::Thumbnail);
        assert!(CacheLanePriority::Thumbnail > CacheLanePriority::Prefetch);
        assert!(cacheable_as_still_display(false));
        assert!(!cacheable_as_still_display(true));
    }
}
