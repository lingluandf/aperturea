//! Persistent streaming video + audio playback controller with:
//! - Independent 3-frame streaming queue (`<= 25 MB` at 1080p)
//! - Synchronized A/V start barrier + WinMM hardware audio-master clock (`waveOutGetPosition`)
//! - Prewarmed background timeline scrub strip (up to 48 × 480px BGRA keyframes, `<= 24 MB` scoped
//!   strictly to the active video) delivering 0ms instant visual scrubbing during slider drags
//! - Cursor-locked slider position + stale preview frame rejection + full-res settle refinement.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::audio::{AudioStreamHandle, AvSyncClock, ChildGuard};
use crate::{
    RawVideoFrame, VideoProbeInfo, extract_video_frame_bgra, extract_video_frame_bgra_fast,
    hide_console_window, probe_cached, resolve_tool,
};

const STREAM_FRAME_BUFFER_CAP: usize = 3;
const SCRUB_STRIP_MAX_FRAMES: usize = 48;
const SCRUB_STRIP_MAX_EDGE: u32 = 480;
const SCRUB_FALLBACK_MAX_EDGE: u32 = 720;

/// Explicit video playback lifecycle state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoState {
    Idle,
    Loading,
    Ready,
    Playing,
    Paused,
    Seeking,
    Ended,
    Failed,
}

/// Pure state resolver from internal lifecycle flags so UI and tests share identical rules.
pub fn resolve_video_state(
    has_path: bool,
    has_error: bool,
    scrubbing: bool,
    playing: bool,
    ended: bool,
    has_frame: bool,
    has_played: bool,
) -> VideoState {
    if !has_path {
        return VideoState::Idle;
    }
    if has_error {
        return VideoState::Failed;
    }
    if scrubbing {
        return VideoState::Seeking;
    }
    if playing {
        return VideoState::Playing;
    }
    if ended {
        return VideoState::Ended;
    }
    if !has_frame {
        return VideoState::Loading;
    }
    if has_played {
        VideoState::Paused
    } else {
        VideoState::Ready
    }
}

#[derive(Clone, Debug)]
pub enum VideoPlayerEvent {
    ProbeReady {
        path: PathBuf,
        probe: VideoProbeInfo,
    },
    FrameReady {
        path: PathBuf,
        frame: RawVideoFrame,
    },
    PlaybackEnded {
        path: PathBuf,
    },
    Error {
        path: PathBuf,
        message: String,
    },
}

#[derive(Clone, Debug)]
struct PreviewRequest {
    session_id: u64,
    req_seq: u64,
    path: PathBuf,
    timestamp_ms: u64,
    max_edge: u32,
    fast_keyframe: bool,
}

enum PreviewResult {
    Ready {
        session_id: u64,
        req_seq: u64,
        path: PathBuf,
        probe: Option<VideoProbeInfo>,
        frame: RawVideoFrame,
    },
    Failed {
        session_id: u64,
        req_seq: u64,
        path: PathBuf,
        message: String,
    },
}

enum StreamItem {
    Frame(RawVideoFrame),
    Eof,
    Error(String),
}

struct ActiveVideoStream {
    session_id: u64,
    path: PathBuf,
    stop_flag: Arc<AtomicBool>,
    sync_clock: Arc<AvSyncClock>,
    video_child: Arc<Mutex<Option<ChildGuard>>>,
    video_rx: Option<Receiver<StreamItem>>,
    video_worker: Option<JoinHandle<()>>,
    audio: Option<AudioStreamHandle>,
    pending_frames: VecDeque<RawVideoFrame>,
    stream_eof: bool,
}

impl ActiveVideoStream {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.sync_clock.cancel();
        let _ = self.video_rx.take();
        if let Some(guard) = self.video_child.lock().take() {
            guard.kill_and_reap();
        }
        if let Some(mut audio) = self.audio.take() {
            audio.stop();
        }
        if let Some(worker) = self.video_worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for ActiveVideoStream {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ScrubStripTask {
    stop_flag: Arc<AtomicBool>,
    completed: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<ChildGuard>>>,
    frames: Arc<Mutex<Vec<RawVideoFrame>>>,
    worker: Option<JoinHandle<()>>,
}

impl ScrubStripTask {
    fn spawn(path: PathBuf, known_probe: Option<VideoProbeInfo>) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);
        let completed = Arc::new(AtomicBool::new(false));
        let worker_completed = Arc::clone(&completed);
        let child_slot: Arc<Mutex<Option<ChildGuard>>> = Arc::new(Mutex::new(None));
        let worker_child = Arc::clone(&child_slot);
        let frames = Arc::new(Mutex::new(Vec::new()));
        let worker_frames = Arc::clone(&frames);

        let worker = thread::Builder::new()
            .name("lumaview-scrub-strip".into())
            .spawn(move || {
                build_scrub_strip_worker(
                    path,
                    known_probe,
                    worker_stop,
                    worker_completed,
                    worker_child,
                    worker_frames,
                );
            })
            .ok();

        Self {
            stop_flag,
            completed,
            child_slot,
            frames,
            worker,
        }
    }

    fn nearest_frame_within(&self, target_ms: u64, max_distance_ms: u64) -> Option<RawVideoFrame> {
        let list = self.frames.lock();
        if list.is_empty() {
            return None;
        }
        let idx = match list.binary_search_by_key(&target_ms, |f| f.timestamp_ms) {
            Ok(i) => i,
            Err(0) => 0,
            Err(i) if i >= list.len() => list.len() - 1,
            Err(i) => {
                let d_prev = target_ms.saturating_sub(list[i - 1].timestamp_ms);
                let d_next = list[i].timestamp_ms.saturating_sub(target_ms);
                if d_prev <= d_next { i - 1 } else { i }
            }
        };
        let frame = list.get(idx)?;
        (frame.timestamp_ms.abs_diff(target_ms) <= max_distance_ms).then(|| frame.clone())
    }

    fn len(&self) -> usize {
        self.frames.lock().len()
    }

    fn is_complete(&self) -> bool {
        self.completed.load(Ordering::Relaxed)
    }

    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(guard) = self.child_slot.lock().take() {
            guard.kill_and_reap();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.frames.lock().clear();
    }
}

impl Drop for ScrubStripTask {
    fn drop(&mut self) {
        self.stop();
    }
}

struct PreviewWorkerShared {
    slot: Mutex<(bool, Option<PreviewRequest>)>,
    cvar: Condvar,
}

pub struct VideoPlayer {
    max_edge: u32,
    session_id: u64,
    request_seq: u64,
    last_presented_seq: u64,
    path: Option<PathBuf>,
    probe: Option<VideoProbeInfo>,
    duration_ms: Option<u64>,
    position_ms: u64,
    last_video_pts_ms: u64,
    last_av_drift_ms: i64,
    playing: bool,
    ended: bool,
    has_frame: bool,
    has_played: bool,
    last_error: Option<String>,
    scrubbing: bool,
    resume_after_scrub: bool,
    last_fallback_scrub_at: Option<Instant>,
    scrub_dwell_refine: Option<(u64, Instant)>,
    pending_instant_frame: Option<(PathBuf, RawVideoFrame)>,
    muted: Arc<AtomicBool>,
    stream: Option<ActiveVideoStream>,
    scrub_strip: Option<ScrubStripTask>,
    preview_shared: Arc<PreviewWorkerShared>,
    preview_rx: Receiver<PreviewResult>,
    preview_thread: Option<JoinHandle<()>>,
}

impl VideoPlayer {
    pub fn new(max_edge: u32) -> Self {
        let max_edge = max_edge.clamp(320, 3840);
        let shared = Arc::new(PreviewWorkerShared {
            slot: Mutex::new((false, None)),
            cvar: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        let (preview_tx, preview_rx) = mpsc::channel();
        let preview_thread = thread::Builder::new()
            .name("lumaview-video-preview".into())
            .spawn(move || {
                loop {
                    let req = {
                        let mut guard = worker_shared.slot.lock();
                        while !guard.0 && guard.1.is_none() {
                            worker_shared.cvar.wait(&mut guard);
                        }
                        if guard.0 {
                            break;
                        }
                        guard.1.take()
                    };
                    let Some(req) = req else {
                        continue;
                    };
                    let probe = probe_cached(&req.path).ok();
                    let decoded = if req.fast_keyframe {
                        extract_video_frame_bgra_fast(&req.path, req.timestamp_ms, req.max_edge)
                    } else {
                        extract_video_frame_bgra(&req.path, req.timestamp_ms, req.max_edge)
                    };
                    let outcome = match decoded {
                        Ok(frame) => PreviewResult::Ready {
                            session_id: req.session_id,
                            req_seq: req.req_seq,
                            path: req.path,
                            probe,
                            frame,
                        },
                        Err(err) => PreviewResult::Failed {
                            session_id: req.session_id,
                            req_seq: req.req_seq,
                            path: req.path,
                            message: err.to_string(),
                        },
                    };
                    if preview_tx.send(outcome).is_err() {
                        break;
                    }
                }
            })
            .ok();

        Self {
            max_edge,
            session_id: 0,
            request_seq: 0,
            last_presented_seq: 0,
            path: None,
            probe: None,
            duration_ms: None,
            position_ms: 0,
            last_video_pts_ms: 0,
            last_av_drift_ms: 0,
            playing: false,
            ended: false,
            has_frame: false,
            has_played: false,
            last_error: None,
            scrubbing: false,
            resume_after_scrub: false,
            last_fallback_scrub_at: None,
            scrub_dwell_refine: None,
            pending_instant_frame: None,
            muted: Arc::new(AtomicBool::new(false)),
            stream: None,
            scrub_strip: None,
            preview_shared: shared,
            preview_rx,
            preview_thread,
        }
    }

    pub fn current_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Current explicit lifecycle state of the video player.
    pub fn state(&self) -> VideoState {
        resolve_video_state(
            self.path.is_some(),
            self.last_error.is_some(),
            self.scrubbing,
            self.playing,
            self.ended,
            self.has_frame,
            self.has_played,
        )
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn toggle_mute(&mut self) -> bool {
        let next = !self.is_muted();
        self.set_muted(next);
        next
    }

    pub fn has_audio(&self) -> bool {
        self.probe.as_ref().is_none_or(|p| p.audio_streams > 0)
    }

    pub fn position_ms(&self) -> u64 {
        self.position_ms
    }

    pub fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
    }

    pub fn probe_info(&self) -> Option<&VideoProbeInfo> {
        self.probe.as_ref()
    }

    pub fn is_scrubbing(&self) -> bool {
        self.scrubbing
    }

    pub fn scrub_strip_len(&self) -> usize {
        self.scrub_strip.as_ref().map_or(0, ScrubStripTask::len)
    }

    pub fn scrub_strip_ready(&self) -> bool {
        self.scrub_strip
            .as_ref()
            .is_some_and(ScrubStripTask::is_complete)
    }

    fn scrub_strip_tolerance_ms(&self) -> u64 {
        let dur = self.duration_ms.unwrap_or(10_000);
        // Roughly 1.5x the interval between adjacent 48-frame scrub slots, bounded cleanly
        (dur / 24).clamp(500, 3_500)
    }

    pub fn av_clock_drift_ms(&self) -> i64 {
        self.last_av_drift_ms
    }

    /// Opens a video file at `t = 0ms` (paused), queues an immediate crisp poster frame,
    /// and prewarms the bounded background timeline scrub strip for 0ms drag responsiveness.
    pub fn open(&mut self, path: PathBuf) {
        self.stop_active_stream();
        self.stop_scrub_strip();
        self.session_id = self.session_id.wrapping_add(1);
        self.request_seq = self.request_seq.wrapping_add(1);
        self.last_presented_seq = 0;
        self.playing = false;
        self.ended = false;
        self.has_frame = false;
        self.has_played = false;
        self.last_error = None;
        self.scrubbing = false;
        self.resume_after_scrub = false;
        self.last_fallback_scrub_at = None;
        self.scrub_dwell_refine = None;
        self.pending_instant_frame = None;
        self.position_ms = 0;
        self.last_video_pts_ms = 0;
        self.last_av_drift_ms = 0;
        self.probe = crate::get_cached_probe(&path);
        self.duration_ms = self.probe.as_ref().and_then(|p| p.duration_ms);
        self.path = Some(path.clone());
        self.enqueue_latest_preview(path.clone(), 0, self.max_edge, false);
    }

    pub fn close(&mut self) {
        self.stop_active_stream();
        self.stop_scrub_strip();
        self.session_id = self.session_id.wrapping_add(1);
        {
            let mut guard = self.preview_shared.slot.lock();
            guard.1 = None;
        }
        self.path = None;
        self.probe = None;
        self.duration_ms = None;
        self.position_ms = 0;
        self.last_video_pts_ms = 0;
        self.last_av_drift_ms = 0;
        self.playing = false;
        self.ended = false;
        self.has_frame = false;
        self.has_played = false;
        self.last_error = None;
        self.scrubbing = false;
        self.resume_after_scrub = false;
        self.last_fallback_scrub_at = None;
        self.scrub_dwell_refine = None;
        self.pending_instant_frame = None;
    }

    pub fn play(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.playing && self.stream.is_some() {
            return;
        }
        if self.ended
            || self
                .duration_ms
                .is_some_and(|dur| dur > 0 && self.position_ms.saturating_add(80) >= dur)
        {
            self.position_ms = 0;
            self.ended = false;
        }
        self.playing = true;
        self.has_played = true;
        self.last_error = None;
        self.scrub_dwell_refine = None;
        self.pending_instant_frame = None;
        self.start_stream_from(path, self.position_ms);
    }

    pub fn pause(&mut self) {
        self.playing = false;
        self.stop_active_stream();
    }

    pub fn toggle_play(&mut self) {
        if self.playing {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn seek_by(&mut self, delta_ms: i64) {
        let raw = (self.position_ms as i128 + delta_ms as i128).max(0) as u64;
        self.seek_to(raw);
    }

    pub fn seek_to(&mut self, target_ms: u64) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let clamped = self.clamp_seek_ms(target_ms);
        self.position_ms = clamped;
        self.ended = false;
        self.last_error = None;
        self.request_seq = self.request_seq.wrapping_add(1);
        if self.playing && !self.scrubbing {
            self.start_stream_from(path, clamped);
        } else {
            // Instant 0ms visual feedback from scrub strip if available, followed by crisp HD frame
            let tol = self.scrub_strip_tolerance_ms();
            if let Some(strip_frame) = self
                .scrub_strip
                .as_ref()
                .and_then(|s| s.nearest_frame_within(clamped, tol))
            {
                self.pending_instant_frame = Some((path.clone(), strip_frame));
            }
            self.enqueue_latest_preview(path, clamped, self.max_edge, false);
        }
    }

    pub fn begin_scrub(&mut self, target_ms: u64) {
        if self.path.is_none() {
            return;
        }
        if !self.scrubbing {
            self.scrubbing = true;
            self.resume_after_scrub = self.playing;
            if self.playing {
                self.pause();
            }
        }
        self.scrub_to(target_ms);
    }

    /// Zero-stutter timeline scrubbing:
    /// - Keeps `position_ms` locked 1:1 to cursor immediately (never snaps backwards!)
    /// - Delivers 0ms preview frames from the in-memory `ScrubStripTask` without spawning `ffmpeg`
    /// - Schedules full-res refinement only if the pointer dwells `>= 150ms` or on `end_scrub()`.
    pub fn scrub_to(&mut self, target_ms: u64) {
        if !self.scrubbing {
            self.begin_scrub(target_ms);
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        let clamped = self.clamp_seek_ms(target_ms);
        self.position_ms = clamped;
        self.ended = false;
        self.last_error = None;
        self.request_seq = self.request_seq.wrapping_add(1);

        let tol = self.scrub_strip_tolerance_ms();
        if let Some(strip_frame) = self
            .scrub_strip
            .as_ref()
            .and_then(|s| s.nearest_frame_within(clamped, tol))
        {
            self.last_presented_seq = self.request_seq;
            self.pending_instant_frame = Some((path, strip_frame));
            // Refine to exact 1080p frame only if user holds cursor still >= 150ms
            self.scrub_dwell_refine = Some((clamped, Instant::now()));
        } else {
            // Strip still warming on initial open: throttle fast 720p keyframe fallback
            let allow_fallback = self
                .last_fallback_scrub_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(65));
            if allow_fallback {
                self.last_fallback_scrub_at = Some(Instant::now());
                self.enqueue_latest_preview(path, clamped, SCRUB_FALLBACK_MAX_EDGE, true);
            }
            self.scrub_dwell_refine = Some((clamped, Instant::now()));
        }
    }

    pub fn end_scrub(&mut self) {
        if !self.scrubbing {
            return;
        }
        self.scrubbing = false;
        self.scrub_dwell_refine = None;
        let should_resume = self.resume_after_scrub;
        self.resume_after_scrub = false;
        if should_resume {
            self.play();
        } else if let Some(path) = self.path.clone() {
            self.request_seq = self.request_seq.wrapping_add(1);
            self.enqueue_latest_preview(path, self.position_ms, self.max_edge, false);
        }
    }

    fn clamp_seek_ms(&self, target_ms: u64) -> u64 {
        match self.duration_ms {
            Some(dur) if dur > 40 => target_ms.min(dur - 40),
            Some(dur) => target_ms.min(dur),
            None => target_ms,
        }
    }

    fn enqueue_latest_preview(
        &self,
        path: PathBuf,
        timestamp_ms: u64,
        max_edge: u32,
        fast_keyframe: bool,
    ) {
        let mut guard = self.preview_shared.slot.lock();
        guard.1 = Some(PreviewRequest {
            session_id: self.session_id,
            req_seq: self.request_seq,
            path,
            timestamp_ms,
            max_edge,
            fast_keyframe,
        });
        self.preview_shared.cvar.notify_one();
    }

    fn stop_active_stream(&mut self) {
        if let Some(mut active) = self.stream.take() {
            active.stop();
        }
    }

    fn stop_scrub_strip(&mut self) {
        if let Some(mut strip) = self.scrub_strip.take() {
            strip.stop();
        }
    }

    fn start_scrub_strip_if_needed(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.scrub_strip.is_none() {
            self.scrub_strip = Some(ScrubStripTask::spawn(path, self.probe.clone()));
        }
    }

    fn start_stream_from(&mut self, path: PathBuf, start_ms: u64) {
        self.stop_active_stream();
        self.session_id = self.session_id.wrapping_add(1);
        let session_id = self.session_id;
        let max_edge = self.max_edge;
        let muted = Arc::clone(&self.muted);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);
        let child_slot: Arc<Mutex<Option<ChildGuard>>> = Arc::new(Mutex::new(None));
        let worker_child_slot = Arc::clone(&child_slot);

        // Ensure probe info is resolved BEFORE launching audio & video so both know audio_streams
        // and share the exact A/V start barrier & hardware DAC master clock from frame 0!
        if self.probe.is_none()
            && let Ok(info) = probe_cached(&path)
        {
            self.duration_ms = info.duration_ms.or(self.duration_ms);
            self.probe = Some(info);
        }
        let known_probe = self.probe.clone();
        let expect_audio = known_probe.as_ref().is_some_and(|p| p.audio_streams > 0);
        let sync_clock = AvSyncClock::new(start_ms, expect_audio);

        let audio = if expect_audio {
            AudioStreamHandle::spawn(
                path.clone(),
                start_ms,
                Arc::clone(&muted),
                Arc::clone(&sync_clock),
            )
        } else {
            None
        };

        let (tx, rx) = mpsc::sync_channel::<StreamItem>(STREAM_FRAME_BUFFER_CAP);
        let stream_path = path.clone();
        let video_clock = Arc::clone(&sync_clock);

        let video_worker = thread::Builder::new()
            .name("lumaview-video-stream".into())
            .spawn(move || {
                run_video_stream_worker(
                    stream_path,
                    start_ms,
                    max_edge,
                    known_probe,
                    video_clock,
                    worker_stop,
                    worker_child_slot,
                    tx,
                );
            })
            .ok();

        self.last_video_pts_ms = start_ms;
        self.last_av_drift_ms = 0;
        self.stream = Some(ActiveVideoStream {
            session_id,
            path,
            stop_flag,
            sync_clock,
            video_child: child_slot,
            video_rx: Some(rx),
            video_worker,
            audio,
            pending_frames: VecDeque::with_capacity(STREAM_FRAME_BUFFER_CAP + 1),
            stream_eof: false,
        });
    }

    /// Non-blocking UI poll: emits instant scrub frames, refines dwell seeks, and paces
    /// streaming video strictly against the hardware audio-master clock (`waveOutGetPosition`).
    pub fn poll(&mut self) -> Vec<VideoPlayerEvent> {
        let mut events = Vec::new();

        // 1. Emit any 0ms instant scrub-strip frame right away
        if let Some((path, frame)) = self.pending_instant_frame.take()
            && self.path.as_deref() == Some(path.as_path())
            && !self.playing
        {
            events.push(VideoPlayerEvent::FrameReady { path, frame });
        }

        // 2. If user paused mouse while holding the scrub slider >= 150ms, refine to crisp HD frame
        if self.scrubbing
            && let Some((dwell_ms, since)) = self.scrub_dwell_refine
            && since.elapsed() >= Duration::from_millis(150)
            && let Some(path) = self.path.clone()
        {
            self.scrub_dwell_refine = None;
            self.request_seq = self.request_seq.wrapping_add(1);
            self.enqueue_latest_preview(path, dwell_ms, self.max_edge, false);
        }

        // 3. Drain single-slot async preview / HD refine frames
        while let Ok(res) = self.preview_rx.try_recv() {
            match res {
                PreviewResult::Ready {
                    session_id,
                    req_seq,
                    path,
                    probe,
                    frame,
                } => {
                    if self.path.as_deref() != Some(path.as_path()) {
                        continue;
                    }
                    if let Some(info) = probe {
                        self.duration_ms = info.duration_ms.or(self.duration_ms);
                        self.probe = Some(info.clone());
                        events.push(VideoPlayerEvent::ProbeReady {
                            path: path.clone(),
                            probe: info,
                        });
                    }
                    // Give the poster frame priority on cold storage. The timeline strip is
                    // useful after the first image is visible, but starting a second ffmpeg
                    // decode at open time can otherwise contend with the poster for disk and
                    // decoder bandwidth.
                    self.start_scrub_strip_if_needed();
                    // Reject stale preview frames from older drag positions!
                    if session_id == self.session_id
                        && !self.playing
                        && req_seq >= self.last_presented_seq
                    {
                        self.last_presented_seq = req_seq;
                        self.has_frame = true;
                        self.last_error = None;
                        // NEVER snap slider position backwards while the user is actively dragging!
                        if !self.scrubbing {
                            self.position_ms = frame.timestamp_ms;
                        }
                        events.push(VideoPlayerEvent::FrameReady { path, frame });
                    }
                }
                PreviewResult::Failed {
                    session_id,
                    req_seq,
                    path,
                    message,
                } => {
                    if session_id == self.session_id
                        && req_seq >= self.last_presented_seq
                        && self.path.as_deref() == Some(path.as_path())
                    {
                        self.last_error = Some(message.clone());
                        events.push(VideoPlayerEvent::Error { path, message });
                    }
                }
            }
        }

        // 4. Pace streaming video frames strictly against the synchronized Audio-Master Clock!
        let mut finish_eof_path: Option<PathBuf> = None;
        let mut stream_err: Option<(PathBuf, String)> = None;

        if let Some(active) = self.stream.as_mut()
            && active.session_id == self.session_id
            && self.playing
        {
            if let Some(rx) = active.video_rx.as_ref() {
                while active.pending_frames.len() <= STREAM_FRAME_BUFFER_CAP {
                    match rx.try_recv() {
                        Ok(StreamItem::Frame(frame)) => {
                            active.pending_frames.push_back(frame);
                        }
                        Ok(StreamItem::Eof) => {
                            active.stream_eof = true;
                            break;
                        }
                        Ok(StreamItem::Error(msg)) => {
                            stream_err = Some((active.path.clone(), msg));
                            break;
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            active.stream_eof = true;
                            break;
                        }
                    }
                }
            }

            if stream_err.is_none() {
                if let Some(now_ms) = active.sync_clock.playback_now_ms() {
                    let mut chosen: Option<RawVideoFrame> = None;
                    while let Some(front) = active.pending_frames.front() {
                        if front.timestamp_ms <= now_ms.saturating_add(8) {
                            chosen = active.pending_frames.pop_front();
                        } else {
                            break;
                        }
                    }
                    if let Some(frame) = chosen {
                        self.has_frame = true;
                        self.last_error = None;
                        self.last_video_pts_ms = frame.timestamp_ms;
                        self.last_av_drift_ms = (frame.timestamp_ms as i64) - (now_ms as i64);
                        self.position_ms = match self.duration_ms {
                            Some(dur) => now_ms.min(dur),
                            None => now_ms,
                        };
                        events.push(VideoPlayerEvent::FrameReady {
                            path: active.path.clone(),
                            frame,
                        });
                    } else if let Some(dur) = self.duration_ms {
                        self.position_ms = now_ms.min(dur);
                    }
                }

                if active.stream_eof && active.pending_frames.is_empty() {
                    finish_eof_path = Some(active.path.clone());
                }
            }
        }

        if let Some((path, message)) = stream_err {
            self.playing = false;
            self.last_error = Some(message.clone());
            self.stop_active_stream();
            events.push(VideoPlayerEvent::Error { path, message });
        } else if let Some(path) = finish_eof_path {
            self.playing = false;
            self.ended = true;
            if let Some(dur) = self.duration_ms {
                self.position_ms = dur;
            }
            self.stop_active_stream();
            events.push(VideoPlayerEvent::PlaybackEnded { path });
        }

        if self.probe.is_none()
            && let Some(path) = self.path.as_ref()
            && let Some(info) = crate::get_cached_probe(path)
        {
            self.duration_ms = info.duration_ms.or(self.duration_ms);
            self.probe = Some(info.clone());
            events.push(VideoPlayerEvent::ProbeReady {
                path: path.clone(),
                probe: info,
            });
        }

        events
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop_active_stream();
        self.stop_scrub_strip();
        {
            let mut guard = self.preview_shared.slot.lock();
            guard.0 = true;
            guard.1 = None;
            self.preview_shared.cvar.notify_all();
        }
        if let Some(handle) = self.preview_thread.take() {
            let _ = handle.join();
        }
    }
}

fn build_scrub_strip_worker(
    path: PathBuf,
    known_probe: Option<VideoProbeInfo>,
    stop_flag: Arc<AtomicBool>,
    completed: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<ChildGuard>>>,
    frames_out: Arc<Mutex<Vec<RawVideoFrame>>>,
) {
    let probe = match known_probe {
        Some(p) => p,
        None => match probe_cached(&path) {
            Ok(p) => p,
            Err(_) => return,
        },
    };
    let Some(dur_ms) = probe.duration_ms else {
        return;
    };
    if dur_ms < 400 || stop_flag.load(Ordering::Relaxed) {
        return;
    }
    let Some((orig_w, orig_h)) = probe.effective_dimensions() else {
        return;
    };
    let Some((out_w, out_h)) = probe.scaled_even_dimensions(SCRUB_STRIP_MAX_EDGE) else {
        return;
    };
    let Some(ffmpeg) = resolve_tool("ffmpeg") else {
        return;
    };

    // Up to 48 evenly spaced frames (~16-24 MB total for the active video only)
    let target_count = ((dur_ms / 250) as usize).clamp(8, SCRUB_STRIP_MAX_FRAMES);
    let dur_secs = (dur_ms as f64) / 1000.0;
    let strip_fps = ((target_count as f64) / dur_secs).clamp(0.05, 4.0);
    let filter = format!("fps={strip_fps:.4},scale={out_w}:{out_h}:flags=fast_bilinear,format=bgra");

    let mut cmd = Command::new(ffmpeg);
    hide_console_window(&mut cmd);
    cmd.args(["-hide_banner", "-loglevel", "error"]);
    // For long clips (>45s), decode keyframes only so building the 48-frame scrub strip finishes in <300ms!
    if dur_ms > 45_000 {
        cmd.args(["-skip_frame", "nokey"]);
    }
    let Ok(child) = cmd
        .arg("-i")
        .arg(&path)
        .args([
            "-an",
            "-sn",
            "-dn",
            "-vf",
            &filter,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };

    let guard = ChildGuard::new(child);
    *child_slot.lock() = Some(guard.clone_handle());
    let Some(mut stdout) = guard.take_stdout() else {
        return;
    };

    let frame_bytes = (out_w as usize) * (out_h as usize) * 4;
    let mut idx = 0usize;
    while !stop_flag.load(Ordering::Relaxed) && idx < SCRUB_STRIP_MAX_FRAMES {
        let mut buf = vec![0u8; frame_bytes];
        let mut read_total = 0usize;
        while read_total < frame_bytes {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            match stdout.read(&mut buf[read_total..]) {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(_) => break,
            }
        }
        if stop_flag.load(Ordering::Relaxed) || read_total < frame_bytes {
            break;
        }
        let ts_ms = (((idx as f64) + 0.5) * 1000.0 / strip_fps)
            .round()
            .min(dur_ms as f64) as u64;
        idx += 1;
        frames_out.lock().push(RawVideoFrame {
            width: out_w,
            height: out_h,
            orig_width: orig_w,
            orig_height: orig_h,
            timestamp_ms: ts_ms,
            bgra: Arc::new(buf),
        });
    }

    guard.kill_and_reap();
    *child_slot.lock() = None;
    if !stop_flag.load(Ordering::Relaxed) {
        completed.store(true, Ordering::Relaxed);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_video_stream_worker(
    path: PathBuf,
    start_ms: u64,
    max_edge: u32,
    known_probe: Option<VideoProbeInfo>,
    sync_clock: Arc<AvSyncClock>,
    stop_flag: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<ChildGuard>>>,
    tx: SyncSender<StreamItem>,
) {
    let probe = match known_probe {
        Some(p) => p,
        None => match probe_cached(&path) {
            Ok(p) => p,
            Err(err) => {
                sync_clock.cancel();
                let _ = tx.send(StreamItem::Error(err.to_string()));
                return;
            }
        },
    };
    let Some((orig_w, orig_h)) = probe.effective_dimensions() else {
        sync_clock.cancel();
        let _ = tx.send(StreamItem::Error("视频缺少有效宽高信息".into()));
        return;
    };
    let Some((out_w, out_h)) = probe.scaled_even_dimensions(max_edge) else {
        sync_clock.cancel();
        let _ = tx.send(StreamItem::Error("无法计算视频输出尺寸".into()));
        return;
    };
    let Some(ffmpeg) = resolve_tool("ffmpeg") else {
        sync_clock.cancel();
        let _ = tx.send(StreamItem::Error("未找到 ffmpeg 解码工具".into()));
        return;
    };

    let stream_fps = probe.fps.clamp(10.0, 60.0);
    let start_sec = format!("{:.3}", start_ms as f64 / 1000.0);
    let filter = format!("fps={stream_fps:.3},scale={out_w}:{out_h}:flags=fast_bilinear,format=bgra");

    let mut cmd = Command::new(ffmpeg);
    hide_console_window(&mut cmd);
    let child = match cmd
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-ss",
            &start_sec,
            "-i",
        ])
        .arg(&path)
        .args([
            "-an",
            "-sn",
            "-dn",
            "-vf",
            &filter,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(err) => {
            sync_clock.cancel();
            let _ = tx.send(StreamItem::Error(format!("启动 ffmpeg 失败: {err}")));
            return;
        }
    };

    let guard = ChildGuard::new(child);
    *child_slot.lock() = Some(guard.clone_handle());
    let Some(mut stdout) = guard.take_stdout() else {
        sync_clock.cancel();
        return;
    };

    let frame_bytes = (out_w as usize) * (out_h as usize) * 4;
    let mut frame_idx = 0u64;

    while !stop_flag.load(Ordering::Relaxed) {
        let mut buf = vec![0u8; frame_bytes];
        let mut read_total = 0usize;
        while read_total < frame_bytes {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            match stdout.read(&mut buf[read_total..]) {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(_) => break,
            }
        }
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        if read_total < frame_bytes {
            if frame_idx == 0 {
                sync_clock.signal_video_ready_and_wait();
            }
            let _ = tx.send(StreamItem::Eof);
            break;
        }

        // Wait on the synchronized A/V start barrier right after Frame 0 is ready in RAM so
        // video Frame 0 and audio Chunk 0 launch at the exact same millisecond!
        if frame_idx == 0 {
            sync_clock.signal_video_ready_and_wait();
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
        }

        let pts_ms =
            start_ms.saturating_add(((frame_idx as f64) * 1000.0 / stream_fps).round() as u64);
        frame_idx += 1;

        let raw_frame = RawVideoFrame {
            width: out_w,
            height: out_h,
            orig_width: orig_w,
            orig_height: orig_h,
            timestamp_ms: pts_ms,
            bgra: Arc::new(buf),
        };
        if tx.send(StreamItem::Frame(raw_frame)).is_err() {
            break;
        }
    }

    guard.kill_and_reap();
    *child_slot.lock() = None;
}

#[cfg(test)]
mod state_machine_tests {
    use super::*;

    #[test]
    fn video_state_machine_covers_full_lifecycle_and_error_recovery() {
        assert_eq!(
            resolve_video_state(false, false, false, false, false, false, false),
            VideoState::Idle
        );
        assert_eq!(
            resolve_video_state(true, false, false, false, false, false, false),
            VideoState::Loading
        );
        assert_eq!(
            resolve_video_state(true, false, false, false, false, true, false),
            VideoState::Ready
        );
        assert_eq!(
            resolve_video_state(true, false, false, true, false, true, true),
            VideoState::Playing
        );
        assert_eq!(
            resolve_video_state(true, false, false, false, false, true, true),
            VideoState::Paused
        );
        assert_eq!(
            resolve_video_state(true, false, true, false, false, true, true),
            VideoState::Seeking
        );
        assert_eq!(
            resolve_video_state(true, false, false, false, true, true, true),
            VideoState::Ended
        );
        assert_eq!(
            resolve_video_state(true, true, false, false, false, false, false),
            VideoState::Failed
        );
    }

    #[test]
    fn video_player_seek_scrub_end_replay_and_close_transitions() {
        let mut player = VideoPlayer::new(1280);
        assert_eq!(player.state(), VideoState::Idle);

        // Simulate opened video with known duration without spawning real ffmpeg playback
        player.path = Some(PathBuf::from("clip.mp4"));
        player.duration_ms = Some(10_000);
        assert_eq!(player.state(), VideoState::Loading);

        // First frame ready -> Ready
        player.has_frame = true;
        assert_eq!(player.state(), VideoState::Ready);

        // Seek to 0 and to far right (clamped safely to dur - 40ms)
        player.seek_to(0);
        assert_eq!(player.position_ms(), 0);
        player.seek_to(12_000);
        assert_eq!(player.position_ms(), 9_960);

        // Scrubbing while paused transitions to Seeking, end_scrub returns to Ready
        player.begin_scrub(5_000);
        assert_eq!(player.state(), VideoState::Seeking);
        assert_eq!(player.position_ms(), 5_000);
        player.scrub_to(0);
        assert_eq!(player.position_ms(), 0);
        player.end_scrub();
        assert_eq!(player.state(), VideoState::Ready);

        // Ended state -> seek_to(0) clears Ended cleanly
        player.has_played = true;
        player.ended = true;
        player.position_ms = 10_000;
        assert_eq!(player.state(), VideoState::Ended);
        player.seek_to(0);
        assert!(!player.is_ended());
        assert_eq!(player.state(), VideoState::Paused);

        // Close cancels session & returns cleanly to Idle
        player.close();
        assert_eq!(player.state(), VideoState::Idle);
        assert_eq!(player.position_ms(), 0);
        assert!(player.current_path().is_none());
    }
}
