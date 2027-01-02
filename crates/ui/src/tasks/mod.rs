//! Unified asynchronous task guards & cancellation tokens across Image, Video, Adjustment,
//! and Update lanes. Guarantees stale background results never overwrite newer selections,
//! parameters, views, or export targets.

pub mod adjustment_tasks;
pub mod image_tasks;
pub mod update_tasks;
pub mod video_tasks;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lumaview_core::scanner::ActiveLayer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskQuality {
    Thumbnail,
    Preview,
    Display,
    Full,
}

/// Unified request identity carried by background jobs across UI task lanes.
#[derive(Clone, Debug)]
pub struct TaskToken {
    pub generation: u64,
    pub request_id: u64,
    pub path: PathBuf,
    pub layer: Option<ActiveLayer>,
    pub quality: TaskQuality,
    cancel_flag: Arc<AtomicBool>,
}

impl TaskToken {
    pub fn new(
        generation: u64,
        request_id: u64,
        path: PathBuf,
        layer: Option<ActiveLayer>,
        quality: TaskQuality,
    ) -> Self {
        Self {
            generation,
            request_id,
            path,
            layer,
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

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }
}

/// Single-lane monotonic task coordinator: issuing a newer request automatically cancels
/// the previous in-flight request on that lane and rejects any late completions.
#[derive(Debug, Default)]
pub struct TaskLaneCoordinator {
    next_request_id: u64,
    active: Option<TaskToken>,
}

impl TaskLaneCoordinator {
    pub fn begin(
        &mut self,
        generation: u64,
        path: PathBuf,
        layer: Option<ActiveLayer>,
        quality: TaskQuality,
    ) -> TaskToken {
        if let Some(prev) = self.active.take() {
            prev.cancel();
        }
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        let token = TaskToken::new(generation, self.next_request_id, path, layer, quality);
        self.active = Some(token.clone());
        token
    }

    pub fn cancel_active(&mut self) {
        if let Some(prev) = self.active.take() {
            prev.cancel();
        }
    }

    pub fn accepts(&self, token: &TaskToken, live_generation: u64) -> bool {
        !token.is_cancelled()
            && token.generation == live_generation
            && self
                .active
                .as_ref()
                .is_some_and(|cur| cur.request_id == token.request_id && cur.path == token.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_lane_coordinator_cancels_superseded_work_and_rejects_stale_results() {
        let mut lane = TaskLaneCoordinator::default();
        let t1 = lane.begin(1, PathBuf::from("a.jpg"), None, TaskQuality::Display);
        assert!(lane.accepts(&t1, 1));
        assert!(!t1.is_cancelled());

        let t2 = lane.begin(2, PathBuf::from("b.jpg"), None, TaskQuality::Display);
        assert!(t1.is_cancelled());
        assert!(!lane.accepts(&t1, 1));
        assert!(!lane.accepts(&t1, 2));
        assert!(lane.accepts(&t2, 2));
        assert!(!lane.accepts(&t2, 3));

        lane.cancel_active();
        assert!(t2.is_cancelled());
        assert!(!lane.accepts(&t2, 2));
    }
}
