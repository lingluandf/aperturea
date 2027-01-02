//! Non-destructive adjustment render request stamps, three-lane task isolation,
//! preview perf diagnostics, and model/device-isolated denoise cache keys.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lumaview_adjust::{AdjustmentFingerprint, RenderQuality};
use lumaview_core::scanner::FileVersion;
use lumaview_core::state::TransformState;

/// Three isolated adjustment scheduling lanes so normal tone scrubbing never gets
/// starved by spatial optics or neural denoising.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdjustmentLane {
    /// Highest priority: exposure, contrast, WB, highlights, shadows, saturation, curves, HSL.
    RealtimeTonePreview,
    /// Depth bokeh, subject matte refinement, 3D relighting, Retinexformer.
    SpatialEffectPreview,
    /// Tiled NPU/GPU/CPU DRUNet denoising and its isolated cache.
    NeuralDenoisePreview,
}

/// Strictly isolated cache key for preview/full neural denoising results so stale models,
/// different hardware backends, or modified files never collide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DenoiseCacheKey {
    pub generation: u64,
    pub path: PathBuf,
    pub file_version: FileVersion,
    pub transform: TransformState,
    pub strength_bucket: u8,
    pub model_version: &'static str,
    pub device_pref_code: u8,
}

/// Lightweight per-drag preview pipeline diagnostics (event rate, coalescing, cancellation, latency).
#[derive(Clone, Copy, Debug, Default)]
pub struct PreviewScheduleStats {
    pub events: u64,
    pub coalesced: u64,
    pub cancelled: u64,
    pub completed: u64,
    pub dropped_stale: u64,
    pub last_render_ms: u32,
    pub total_render_ms: u64,
}

impl PreviewScheduleStats {
    pub fn record_event(&mut self) {
        self.events = self.events.saturating_add(1);
    }

    pub fn record_coalesced(&mut self) {
        self.coalesced = self.coalesced.saturating_add(1);
    }

    pub fn record_cancelled(&mut self) {
        self.cancelled = self.cancelled.saturating_add(1);
    }

    pub fn record_completed(&mut self, render_ms: u32) {
        self.completed = self.completed.saturating_add(1);
        self.last_render_ms = render_ms;
        self.total_render_ms = self.total_render_ms.saturating_add(render_ms as u64);
    }

    pub fn record_dropped_stale(&mut self) {
        self.dropped_stale = self.dropped_stale.saturating_add(1);
    }

    pub fn avg_render_ms(&self) -> f32 {
        if self.completed == 0 {
            0.0
        } else {
            self.total_render_ms as f32 / self.completed as f32
        }
    }

    pub fn reset_session(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Debug)]
pub struct AdjustmentTaskStamp {
    pub path: PathBuf,
    pub file_version: FileVersion,
    pub params_fingerprint: AdjustmentFingerprint,
    pub viewer_generation: u64,
    pub quality: RenderQuality,
    cancel_flag: Arc<AtomicBool>,
}

impl AdjustmentTaskStamp {
    pub fn new(
        path: PathBuf,
        file_version: FileVersion,
        params_fingerprint: AdjustmentFingerprint,
        viewer_generation: u64,
        quality: RenderQuality,
    ) -> Self {
        Self {
            path,
            file_version,
            params_fingerprint,
            viewer_generation,
            quality,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::Acquire)
    }

    /// Returns true strictly when the rendered result still matches the currently visible
    /// photo, file version, adjustment parameters, viewer generation, and is not cancelled.
    pub fn matches_live(
        &self,
        live_path: Option<&Path>,
        live_version: Option<FileVersion>,
        live_fingerprint: AdjustmentFingerprint,
        live_generation: u64,
    ) -> bool {
        self.matches_live_for_drag(live_path, live_version, live_generation)
            && self.params_fingerprint == live_fingerprint
    }

    /// Used during active 120Hz slider dragging: guarantees photo identity, file version,
    /// generation, and cancellation safety while allowing intermediate drag frames to render
    /// smoothly even when the slider has moved a few pixels ahead (the coalesced follow-up
    /// will immediately commit the final exact fingerprint on settle).
    pub fn matches_live_for_drag(
        &self,
        live_path: Option<&Path>,
        live_version: Option<FileVersion>,
        live_generation: u64,
    ) -> bool {
        !self.is_cancelled()
            && self.viewer_generation == live_generation
            && live_path.is_some_and(|p| p == self.path.as_path())
            && live_version.is_some_and(|v| v == self.file_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumaview_adjust::AdjustmentParams;

    #[test]
    fn adjustment_stamp_rejects_stale_photo_version_params_generation_and_cancel() {
        let ver = FileVersion {
            size_bytes: 12_345,
            mtime_secs: 1_700_000_000,
        };
        let p1 = AdjustmentParams {
            exposure: 0.5,
            ..AdjustmentParams::default()
        };
        let p2 = AdjustmentParams {
            exposure: 1.2,
            ..AdjustmentParams::default()
        };
        let stamp = AdjustmentTaskStamp::new(
            PathBuf::from("photo.jpg"),
            ver,
            p1.fingerprint(),
            7,
            RenderQuality::Preview,
        );

        assert!(stamp.matches_live(Some(Path::new("photo.jpg")), Some(ver), p1.fingerprint(), 7));
        // Changed params -> rejected
        assert!(!stamp.matches_live(Some(Path::new("photo.jpg")), Some(ver), p2.fingerprint(), 7));
        // Changed viewer generation -> rejected
        assert!(!stamp.matches_live(Some(Path::new("photo.jpg")), Some(ver), p1.fingerprint(), 8));
        // Changed file path -> rejected
        assert!(!stamp.matches_live(Some(Path::new("other.jpg")), Some(ver), p1.fingerprint(), 7));
        // File modified on disk -> rejected
        assert!(!stamp.matches_live(
            Some(Path::new("photo.jpg")),
            Some(FileVersion {
                size_bytes: 99_999,
                mtime_secs: ver.mtime_secs,
            }),
            p1.fingerprint(),
            7
        ));
        // Cancelled -> rejected
        stamp.cancel();
        assert!(!stamp.matches_live(Some(Path::new("photo.jpg")), Some(ver), p1.fingerprint(), 7));
        assert!(!stamp.matches_live_for_drag(Some(Path::new("photo.jpg")), Some(ver), 7));
    }

    #[test]
    fn denoise_cache_key_isolates_model_device_version_and_strength() {
        let base = DenoiseCacheKey {
            generation: 1,
            path: PathBuf::from("night.nef"),
            file_version: FileVersion {
                size_bytes: 25_000_000,
                mtime_secs: 1_700_000_000,
            },
            transform: TransformState::default(),
            strength_bucket: 40,
            model_version: "drunet_color_v2_ycbcr_texguard",
            device_pref_code: 0,
        };
        let diff_model = DenoiseCacheKey {
            model_version: "drunet_color_v1",
            ..base.clone()
        };
        let diff_device = DenoiseCacheKey {
            device_pref_code: 2,
            ..base.clone()
        };
        let diff_version = DenoiseCacheKey {
            file_version: FileVersion {
                size_bytes: 25_000_001,
                mtime_secs: 1_700_000_000,
            },
            ..base.clone()
        };
        assert_ne!(base, diff_model);
        assert_ne!(base, diff_device);
        assert_ne!(base, diff_version);
    }

    #[test]
    fn preview_schedule_stats_tracks_coalescing_cancellations_and_latency() {
        let mut stats = PreviewScheduleStats::default();
        stats.record_event();
        stats.record_event();
        stats.record_coalesced();
        stats.record_cancelled();
        stats.record_completed(6);
        stats.record_completed(10);
        stats.record_dropped_stale();
        assert_eq!(stats.events, 2);
        assert_eq!(stats.coalesced, 1);
        assert_eq!(stats.cancelled, 1);
        assert_eq!(stats.completed, 2);
        assert_eq!(stats.dropped_stale, 1);
        assert!((stats.avg_render_ms() - 8.0).abs() < 1e-4);
    }
}
