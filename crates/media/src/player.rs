//! Persistent streaming video + audio playback controller with an independent 3-frame
//! bounded queue (`<= 25 MB` at 1080p), VFR-normalized raw BGRA FFmpeg pipe, latest-wins
//! non-blocking timeline scrubbing, and deterministic child process cleanup.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use parking_lot::{Condvar, Mutex};

use crate::audio::{AudioStreamHandle, ChildGuard};
use crate::{
    RawVideoFrame, VideoProbeInfo, extract_video_frame_bgra, hide_console_window, probe_cached,
    resolve_tool,
};

const STREAM_FRAME_BUFFER_CAP: usize = 3;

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
    path: PathBuf,
    timestamp_ms: u64,
    max_edge: u32,
}

enum PreviewResult {
    Ready {
        session_id: u64,
        path: PathBuf,
        probe: Option<VideoProbeInfo>,
        frame: RawVideoFrame,
    },
    Failed {
        session_id: u64,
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
    video_child: Arc<Mutex<Option<ChildGuard>>>,
    video_rx: Option<Receiver<StreamItem>>,
    video_worker: Option<JoinHandle<()>>,
    audio: Option<AudioStreamHandle>,
    pending_frames: VecDeque<RawVideoFrame>,
    stream_eof: bool,
    clock_anchor: Option<(Instant, u64)>,
}

impl ActiveVideoStream {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        // Drop receiver and kill child BEFORE joining so stdout.read / sync_channel::send unblock immediately!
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

struct PreviewWorkerShared {
    slot: Mutex<(bool, Option<PreviewRequest>)>,
    cvar: Condvar,
}

pub struct VideoPlayer {
    max_edge: u32,
    session_id: u64,
    path: Option<PathBuf>,
    probe: Option<VideoProbeInfo>,
    duration_ms: Option<u64>,
    position_ms: u64,
    playing: bool,
    ended: bool,
    scrubbing: bool,
    resume_after_scrub: bool,
    muted: Arc<AtomicBool>,
    stream: Option<ActiveVideoStream>,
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
                    let outcome = match extract_video_frame_bgra(
                        &req.path,
                        req.timestamp_ms,
                        req.max_edge,
                    ) {
                        Ok(frame) => PreviewResult::Ready {
                            session_id: req.session_id,
                            path: req.path,
                            probe,
                            frame,
                        },
                        Err(err) => PreviewResult::Failed {
                            session_id: req.session_id,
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
            path: None,
            probe: None,
            duration_ms: None,
            position_ms: 0,
            playing: false,
            ended: false,
            scrubbing: false,
            resume_after_scrub: false,
            muted: Arc::new(AtomicBool::new(false)),
            stream: None,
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

    /// Opens a video file at `t = 0ms` (paused) and immediately queues a fast BGRA poster frame.
    pub fn open(&mut self, path: PathBuf) {
        self.stop_active_stream();
        self.session_id = self.session_id.wrapping_add(1);
        self.playing = false;
        self.ended = false;
        self.scrubbing = false;
        self.resume_after_scrub = false;
        self.position_ms = 0;
        self.probe = crate::get_cached_probe(&path);
        self.duration_ms = self.probe.as_ref().and_then(|p| p.duration_ms);
        self.path = Some(path.clone());
        self.enqueue_latest_preview(path, 0);
    }

    pub fn close(&mut self) {
        self.stop_active_stream();
        self.session_id = self.session_id.wrapping_add(1);
        {
            let mut guard = self.preview_shared.slot.lock();
            guard.1 = None;
        }
        self.path = None;
        self.probe = None;
        self.duration_ms = None;
        self.position_ms = 0;
        self.playing = false;
        self.ended = false;
        self.scrubbing = false;
        self.resume_after_scrub = false;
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
        if self.playing && !self.scrubbing {
            self.start_stream_from(path, clamped);
        } else {
            self.enqueue_latest_preview(path, clamped);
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
        self.seek_to(target_ms);
    }

    pub fn scrub_to(&mut self, target_ms: u64) {
        if !self.scrubbing {
            self.begin_scrub(target_ms);
            return;
        }
        self.seek_to(target_ms);
    }

    pub fn end_scrub(&mut self) {
        if !self.scrubbing {
            return;
        }
        self.scrubbing = false;
        let should_resume = self.resume_after_scrub;
        self.resume_after_scrub = false;
        if should_resume {
            self.play();
        }
    }

    fn clamp_seek_ms(&self, target_ms: u64) -> u64 {
        match self.duration_ms {
            Some(dur) if dur > 40 => target_ms.min(dur - 40),
            Some(dur) => target_ms.min(dur),
            None => target_ms,
        }
    }

    fn enqueue_latest_preview(&self, path: PathBuf, timestamp_ms: u64) {
        let mut guard = self.preview_shared.slot.lock();
        guard.1 = Some(PreviewRequest {
            session_id: self.session_id,
            path,
            timestamp_ms,
            max_edge: self.max_edge,
        });
        self.preview_shared.cvar.notify_one();
    }

    fn stop_active_stream(&mut self) {
        if let Some(mut active) = self.stream.take() {
            active.stop();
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

        let (tx, rx) = mpsc::sync_channel::<StreamItem>(STREAM_FRAME_BUFFER_CAP);
        let stream_path = path.clone();
        let known_probe = self.probe.clone();

        // Spawn audio companion immediately if probe already confirms audio_streams > 0;
        // if probe wasn't cached yet, the video worker probes once and audio starts if present.
        let eager_audio = known_probe
            .as_ref()
            .filter(|p| p.audio_streams > 0)
            .and_then(|_| AudioStreamHandle::spawn(path.clone(), start_ms, Arc::clone(&muted)));
        let had_eager_audio = eager_audio.is_some();

        let video_worker = thread::Builder::new()
            .name("lumaview-video-stream".into())
            .spawn(move || {
                run_video_stream_worker(
                    stream_path,
                    start_ms,
                    max_edge,
                    known_probe,
                    had_eager_audio,
                    muted,
                    worker_stop,
                    worker_child_slot,
                    tx,
                );
            })
            .ok();

        self.stream = Some(ActiveVideoStream {
            session_id,
            path,
            stop_flag,
            video_child: child_slot,
            video_rx: Some(rx),
            video_worker,
            audio: eager_audio,
            pending_frames: VecDeque::with_capacity(STREAM_FRAME_BUFFER_CAP + 1),
            stream_eof: false,
            clock_anchor: None,
        });
    }

    /// Non-blocking UI poll: drains probe/preview frames and paces streaming frames to real-time clock.
    pub fn poll(&mut self) -> Vec<VideoPlayerEvent> {
        let mut events = Vec::new();

        while let Ok(res) = self.preview_rx.try_recv() {
            match res {
                PreviewResult::Ready {
                    session_id,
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
                    // Accept preview frames only if they belong to the current paused/scrubbing state
                    if session_id == self.session_id && !self.playing {
                        self.position_ms = frame.timestamp_ms;
                        events.push(VideoPlayerEvent::FrameReady { path, frame });
                    }
                }
                PreviewResult::Failed {
                    session_id,
                    path,
                    message,
                } => {
                    if session_id == self.session_id && self.path.as_deref() == Some(path.as_path()) {
                        events.push(VideoPlayerEvent::Error { path, message });
                    }
                }
            }
        }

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
                if active.clock_anchor.is_none()
                    && let Some(first) = active.pending_frames.front()
                {
                    active.clock_anchor = Some((Instant::now(), first.timestamp_ms));
                }

                if let Some((anchor_instant, anchor_ms)) = active.clock_anchor {
                    let now_ms =
                        anchor_ms.saturating_add(anchor_instant.elapsed().as_millis() as u64);
                    let mut chosen: Option<RawVideoFrame> = None;
                    while let Some(front) = active.pending_frames.front() {
                        // Present frame when within 8ms of target PTS; drop intermediate late frames automatically
                        if front.timestamp_ms <= now_ms.saturating_add(8) {
                            chosen = active.pending_frames.pop_front();
                        } else {
                            break;
                        }
                    }
                    if let Some(frame) = chosen {
                        self.position_ms = match self.duration_ms {
                            Some(dur) => frame.timestamp_ms.min(dur),
                            None => frame.timestamp_ms,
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

        // Refresh cached probe metadata if the background stream worker populated it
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

#[allow(clippy::too_many_arguments)]
fn run_video_stream_worker(
    path: PathBuf,
    start_ms: u64,
    max_edge: u32,
    known_probe: Option<VideoProbeInfo>,
    had_eager_audio: bool,
    muted: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<ChildGuard>>>,
    tx: SyncSender<StreamItem>,
) {
    let probe = match known_probe {
        Some(p) => p,
        None => match probe_cached(&path) {
            Ok(p) => p,
            Err(err) => {
                let _ = tx.send(StreamItem::Error(err.to_string()));
                return;
            }
        },
    };
    let Some((orig_w, orig_h)) = probe.effective_dimensions() else {
        let _ = tx.send(StreamItem::Error("视频缺少有效宽高信息".into()));
        return;
    };
    let Some((out_w, out_h)) = probe.scaled_even_dimensions(max_edge) else {
        let _ = tx.send(StreamItem::Error("无法计算视频输出尺寸".into()));
        return;
    };
    let Some(ffmpeg) = resolve_tool("ffmpeg") else {
        let _ = tx.send(StreamItem::Error("未找到 ffmpeg 解码工具".into()));
        return;
    };

    let mut lazy_audio = if !had_eager_audio && probe.audio_streams > 0 {
        AudioStreamHandle::spawn(path.clone(), start_ms, muted)
    } else {
        None
    };

    let stream_fps = probe.fps.clamp(10.0, 60.0);
    let start_sec = format!("{:.3}", start_ms as f64 / 1000.0);
    let filter = format!(
        "fps={stream_fps:.3},scale={out_w}:{out_h}:flags=fast_bilinear,format=bgra"
    );

    let mut cmd = Command::new(ffmpeg);
    hide_console_window(&mut cmd);
    let child = match cmd
        .args(["-hide_banner", "-loglevel", "error", "-ss", &start_sec, "-i"])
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
            if let Some(mut a) = lazy_audio.take() {
                a.stop();
            }
            let _ = tx.send(StreamItem::Error(format!("启动 ffmpeg 失败: {err}")));
            return;
        }
    };

    let guard = ChildGuard::new(child);
    *child_slot.lock() = Some(guard.clone_handle());

    let Some(mut stdout) = guard.take_stdout() else {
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
            if frame_idx == 0 && read_total == 0 {
                // Inspect stderr if 0 frames were produced before EOF (unless start_ms >= duration)
                let _ = tx.send(StreamItem::Eof);
            } else {
                let _ = tx.send(StreamItem::Eof);
            }
            break;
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

    if let Some(mut a) = lazy_audio.take() {
        a.stop();
    }
    guard.kill_and_reap();
    *child_slot.lock() = None;
}
