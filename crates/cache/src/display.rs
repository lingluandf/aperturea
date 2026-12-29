//! Display requests share a single synchronization boundary with L2.
//! Never hold the state lock while decoding or doing filesystem I/O.
use crate::{CacheEngine, CacheEvent, CacheKey, ResolutionTier, memory::MemoryCache};
use lumaview_codec::{CodecError, DecodeMode, DecodedFrame, raster::decode_display_frame};
use std::collections::HashMap;
use std::sync::Arc;

impl ResolutionTier {
    pub(super) fn from_edge(edge: u32) -> Self {
        match edge {
            0 => Self::FullRes,
            n => Self::DisplayProxy(n),
        }
    }

    fn edge(self) -> u32 {
        match self {
            Self::FullRes => 0,
            Self::DisplayProxy(n) => n,
        }
    }
}

struct Job {
    generation: u64,
    // Only a foreground request needs a notification.
    waiter: Option<usize>,
    started: bool,
}

pub(super) struct DisplayState {
    pub memory: MemoryCache,
    pub monitor_icc: Option<Arc<[u8]>>,
    generation: u64,
    jobs: HashMap<CacheKey, Job>,
}

enum Request {
    Hit(Arc<DecodedFrame>),
    Queue,
    Skip,
}

impl DisplayState {
    pub fn new(budget: usize) -> Self {
        Self {
            memory: MemoryCache::new(budget),
            monitor_icc: None,
            generation: 0,
            jobs: HashMap::new(),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn advance(&mut self, generation: u64) -> bool {
        if generation < self.generation {
            return false;
        }
        self.generation = generation;
        true
    }

    fn request(&mut self, key: &CacheKey, generation: u64, waiter: Option<usize>) -> Request {
        if generation != self.generation {
            return Request::Skip;
        }
        if waiter.is_some() {
            if key.tier != ResolutionTier::FullRes {
                self.memory.set_pinned(Some(key.clone()));
            }
            if let Some(frame) = self.memory.get(key) {
                return Request::Hit(frame);
            }
        } else if self.memory.contains(key) {
            return Request::Skip;
        }
        if let Some(job) = self.jobs.get_mut(key) {
            if job.generation != generation {
                job.generation = generation;
                job.waiter = None;
            }
            // A queued prefetch can also be claimed on the foreground pool.
            // Whichever worker arrives first owns the only decode.
            if let Some(index) = waiter {
                let promote = job.waiter.replace(index).is_none() && !job.started;
                if promote {
                    return Request::Queue;
                }
            }
            return Request::Skip;
        }
        self.jobs.insert(
            key.clone(),
            Job {
                generation,
                waiter,
                started: false,
            },
        );
        Request::Queue
    }

    fn claim(&mut self, key: &CacheKey) -> bool {
        let Some(job) = self.jobs.get_mut(key) else {
            return false;
        };
        if job.started {
            return false;
        }
        // Checking staleness and removing the entry must be atomic with promotion.
        if job.generation != self.generation {
            self.jobs.remove(key);
            return false;
        }
        job.started = true;
        true
    }

    fn finish(
        &mut self,
        key: CacheKey,
        result: Result<Arc<DecodedFrame>, CodecError>,
    ) -> Option<CacheEvent> {
        let job = self.jobs.remove(&key)?;
        if let Ok(frame) = &result {
            let max_full_res_cache = self.memory.stats().budget_bytes / 4;
            // Still retain finished DisplayProxy frames in L2 RAM even if the user stepped
            // past them during rapid scrubbing so stepping back is an instant 0ms hit.
            let should_cache =
                key.tier != ResolutionTier::FullRes || frame.byte_len() <= max_full_res_cache;
            if should_cache {
                self.memory.insert(key.clone(), Arc::clone(frame));
            }
        }
        if job.generation != self.generation {
            return None;
        }
        let index = job.waiter?;
        Some(match result {
            Ok(frame) => ready(key, index, job.generation, frame),
            Err(err) => CacheEvent::DecodeFailed {
                index,
                generation: job.generation,
                path: key.path,
                tier: key.tier,
                error: err.to_string(),
                missing_hevc_codec: matches!(err, CodecError::MissingSystemHevcCodec),
            },
        })
    }
}

fn ready(key: CacheKey, index: usize, generation: u64, frame: Arc<DecodedFrame>) -> CacheEvent {
    CacheEvent::DisplayReady {
        index,
        generation,
        path: key.path,
        tier: key.tier,
        true_raw: key.true_raw,
        frame,
    }
}

impl CacheEngine {
    pub(super) fn schedule_display_decode(
        &self,
        index: usize,
        generation: u64,
        key: CacheKey,
        active: bool,
    ) {
        let request = self
            .display
            .lock()
            .request(&key, generation, active.then_some(index));
        match request {
            Request::Skip => return,
            Request::Hit(frame) => {
                let _ = self.tx.send(ready(key, index, generation, frame));
                return;
            }
            Request::Queue => {}
        }
        let state = Arc::clone(&self.display);
        let tx = self.tx.clone();
        let pool = if active {
            &self.active_pool
        } else {
            &self.prefetch_pool
        };
        pool.spawn(move || {
            let icc = {
                let mut state = state.lock();
                if !state.claim(&key) {
                    return;
                }
                state.monitor_icc.clone()
            };
            let mode = if key.true_raw {
                DecodeMode::TrueRaw
            } else {
                DecodeMode::FastPreview
            };
            let started = std::time::Instant::now();
            let result = decode_display_frame(&key.path, key.tier.edge(), icc.as_deref(), mode)
                .map(Arc::new);
            let elapsed_ms = started.elapsed().as_millis();
            if elapsed_ms >= 500 {
                let ext = key
                    .path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("?");
                log::warn!(
                    "Slow display decode ({elapsed_ms}ms, ext={ext}, tier={:?}, true_raw={}, ok={})",
                    key.tier,
                    key.true_raw,
                    result.is_ok()
                );
            }
            let event = state.lock().finish(key, result);
            if let Some(event) = event {
                let _ = tx.send(event);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> CacheKey {
        CacheKey::new(
            "a.jpg".into(),
            1,
            100,
            ResolutionTier::DisplayProxy(100),
            false,
        )
    }

    #[test]
    fn promoted_prefetch_has_exactly_one_owner_and_one_current_waiter() {
        for already_running in [true, false] {
            let mut state = DisplayState::new(4096);
            let key = key();
            assert!(matches!(state.request(&key, 0, None), Request::Queue));
            if already_running {
                assert!(state.claim(&key));
            }
            state.advance(1);
            let request = state.request(&key, 1, Some(7));
            assert_eq!(matches!(request, Request::Queue), !already_running);
            assert_eq!(state.claim(&key), !already_running);
            assert!(!state.claim(&key));
            assert!(matches!(
                state.finish(key.clone(), Err(CodecError::MissingSystemHevcCodec)),
                Some(CacheEvent::DecodeFailed {
                    index: 7,
                    generation: 1,
                    ..
                })
            ));
            assert!(!state.claim(&key));
        }
    }

    #[test]
    fn cancelled_job_can_be_requeued_and_late_requests_cannot_roll_back() {
        let mut state = DisplayState::new(4096);
        let key = key();
        state.request(&key, 0, None);
        state.advance(2);
        assert!(!state.claim(&key));
        assert!(matches!(state.request(&key, 2, Some(3)), Request::Queue));
        assert!(!state.advance(1));
        assert!(matches!(state.request(&key, 1, Some(5)), Request::Skip));
        assert!(state.claim(&key));
        state.advance(3);
        assert!(
            state
                .finish(key, Err(CodecError::MissingSystemHevcCodec))
                .is_none()
        );
    }
}
