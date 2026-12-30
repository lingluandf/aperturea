//! Low-latency Windows native PCM audio companion (`winmm.dll` `waveOut`) fed by an
//! `ffmpeg` 48kHz stereo `s16le` pipe, with synchronized A/V start barrier, hardware
//! DAC playback clock (`waveOutGetPosition`), 0ms live Mute/Unmute, and instant stop.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::{hide_console_window, resolve_tool};

pub(crate) struct ChildGuard(Arc<Mutex<Option<Child>>>);

impl ChildGuard {
    pub(crate) fn new(child: Child) -> Self {
        Self(Arc::new(Mutex::new(Some(child))))
    }

    pub(crate) fn clone_handle(&self) -> Self {
        Self(Arc::clone(&self.0))
    }

    pub(crate) fn take_stdout(&self) -> Option<std::process::ChildStdout> {
        self.0.lock().as_mut()?.stdout.take()
    }

    pub(crate) fn kill_and_reap(&self) {
        if let Some(mut child) = self.0.lock().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if Arc::strong_count(&self.0) == 1 {
            self.kill_and_reap();
        }
    }
}

struct BarrierState {
    expect_audio: bool,
    video_ready: bool,
    audio_ready: bool,
    released_at: Option<Instant>,
    cancelled: bool,
}

/// Shared A/V start barrier + hardware audio-master playback clock (`waveOutGetPosition`).
pub(crate) struct AvSyncClock {
    start_ms: u64,
    barrier: Mutex<BarrierState>,
    cvar: Condvar,
    audio_sample: Mutex<Option<(u64, Instant)>>,
}

impl AvSyncClock {
    pub(crate) fn new(start_ms: u64, expect_audio: bool) -> Arc<Self> {
        Arc::new(Self {
            start_ms,
            barrier: Mutex::new(BarrierState {
                expect_audio,
                video_ready: false,
                audio_ready: !expect_audio,
                released_at: None,
                cancelled: false,
            }),
            cvar: Condvar::new(),
            audio_sample: Mutex::new(None),
        })
    }

    /// Called by the video stream worker right after Frame 0 is decoded into RAM.
    /// Waits briefly for Audio Chunk 0 so audio and video start at the exact same instant.
    pub(crate) fn signal_video_ready_and_wait(&self) {
        let mut st = self.barrier.lock();
        st.video_ready = true;
        if st.audio_ready || !st.expect_audio {
            if st.released_at.is_none() {
                st.released_at = Some(Instant::now());
            }
            self.cvar.notify_all();
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(1200);
        while !st.audio_ready && !st.cancelled {
            let res = self.cvar.wait_until(&mut st, deadline);
            if res.timed_out() {
                break;
            }
        }
        if st.released_at.is_none() {
            st.released_at = Some(Instant::now());
        }
        self.cvar.notify_all();
    }

    /// Called by the audio stream worker right after Chunk 0 is buffered in RAM.
    /// Waits for Video Frame 0 so forward seeks never let audio race ahead of video!
    pub(crate) fn signal_audio_ready_and_wait(&self) {
        let mut st = self.barrier.lock();
        st.audio_ready = true;
        if st.video_ready {
            if st.released_at.is_none() {
                st.released_at = Some(Instant::now());
            }
            self.cvar.notify_all();
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        while !st.video_ready && !st.cancelled {
            let res = self.cvar.wait_until(&mut st, deadline);
            if res.timed_out() {
                break;
            }
        }
        if st.released_at.is_none() {
            st.released_at = Some(Instant::now());
        }
        self.cvar.notify_all();
    }

    /// Called if audio fails to open / hits immediate EOF so video does not wait for timeout.
    pub(crate) fn mark_audio_unavailable(&self) {
        let mut st = self.barrier.lock();
        st.expect_audio = false;
        st.audio_ready = true;
        if st.video_ready && st.released_at.is_none() {
            st.released_at = Some(Instant::now());
        }
        self.cvar.notify_all();
    }

    pub(crate) fn cancel(&self) {
        let mut st = self.barrier.lock();
        st.cancelled = true;
        self.cvar.notify_all();
    }

    pub(crate) fn update_audio_played_ms(&self, played_ms: u64) {
        let abs_ms = self.start_ms.saturating_add(played_ms);
        *self.audio_sample.lock() = Some((abs_ms, Instant::now()));
    }

    /// Returns the authoritative current playback timestamp in milliseconds:
    /// prefers the live WinMM DAC hardware clock (`waveOutGetPosition`) when active,
    /// smoothly interpolated between 10ms samples, falling back to barrier wall-clock.
    pub(crate) fn playback_now_ms(&self) -> Option<u64> {
        if let Some((sample_ms, sampled_at)) = *self.audio_sample.lock() {
            let interp = sampled_at.elapsed().as_millis().min(120) as u64;
            return Some(sample_ms.saturating_add(interp));
        }
        let released = self.barrier.lock().released_at?;
        Some(self.start_ms.saturating_add(released.elapsed().as_millis() as u64))
    }
}

pub(crate) struct AudioStreamHandle {
    stop_flag: Arc<AtomicBool>,
    child_guard: Option<ChildGuard>,
    worker: Option<JoinHandle<()>>,
}

impl AudioStreamHandle {
    pub(crate) fn spawn(
        path: PathBuf,
        start_ms: u64,
        muted: Arc<AtomicBool>,
        sync_clock: Arc<AvSyncClock>,
    ) -> Option<Self> {
        #[cfg(not(windows))]
        {
            let _ = (path, start_ms, muted);
            sync_clock.mark_audio_unavailable();
            None
        }

        #[cfg(windows)]
        {
            let Some(ffmpeg) = resolve_tool("ffmpeg") else {
                sync_clock.mark_audio_unavailable();
                return None;
            };
            let Some(child) = spawn_audio_ffmpeg(&ffmpeg, &path, start_ms) else {
                sync_clock.mark_audio_unavailable();
                return None;
            };
            let guard = ChildGuard::new(child);
            let worker_guard = guard.clone_handle();
            let stop_flag = Arc::new(AtomicBool::new(false));
            let worker_stop = Arc::clone(&stop_flag);

            let worker = match thread::Builder::new()
                .name("lumaview-audio-out".into())
                .spawn(move || {
                    winmm_output::run_audio_loop(worker_guard, worker_stop, muted, sync_clock);
                }) {
                Ok(h) => h,
                Err(_) => {
                    guard.kill_and_reap();
                    return None;
                }
            };

            Some(Self {
                stop_flag,
                child_guard: Some(guard),
                worker: Some(worker),
            })
        }
    }

    pub(crate) fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(guard) = self.child_guard.take() {
            guard.kill_and_reap();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AudioStreamHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_audio_ffmpeg(ffmpeg: &Path, path: &Path, start_ms: u64) -> Option<Child> {
    let start_sec = format!("{:.3}", start_ms as f64 / 1000.0);
    let mut cmd = Command::new(ffmpeg);
    hide_console_window(&mut cmd);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-ss",
        &start_sec,
        "-i",
    ])
    .arg(path)
    .args([
        "-vn",
        "-sn",
        "-dn",
        "-ac",
        "2",
        "-ar",
        "48000",
        "-f",
        "s16le",
        "pipe:1",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()
    .ok()
}

#[cfg(windows)]
mod winmm_output {
    use super::*;
    use std::ffi::c_void;

    type HWaveOut = *mut c_void;
    type MmResult = u32;

    const MMSYSERR_NOERROR: MmResult = 0;
    const WAVE_MAPPER: u32 = u32::MAX;
    const CALLBACK_NULL: u32 = 0;
    const WAVE_FORMAT_PCM: u16 = 1;
    const WHDR_DONE: u32 = 0x0000_0001;
    const WHDR_PREPARED: u32 = 0x0000_0002;
    const TIME_BYTES: u32 = 0x0004;

    // 20ms @ 48kHz stereo 16-bit PCM = 48000 * 0.02 * 4 = 3840 bytes per block (6 blocks = 120ms max queue)
    const SAMPLE_RATE: u32 = 48_000;
    const CHANNELS: u16 = 2;
    const BITS_PER_SAMPLE: u16 = 16;
    const BYTES_PER_SEC: u64 = (SAMPLE_RATE as u64) * (CHANNELS as u64) * ((BITS_PER_SAMPLE / 8) as u64);
    const CHUNK_BYTES: usize = 3_840;
    const RING_SLOTS: usize = 6;

    #[repr(C, packed)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C)]
    struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }

    #[repr(C)]
    struct MmTime {
        w_type: u32,
        cb: u32,
        pad: u32,
    }

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveOutOpen(
            phwo: *mut HWaveOut,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> MmResult;
        fn waveOutPrepareHeader(hwo: HWaveOut, pwh: *mut WaveHdr, cbwh: u32) -> MmResult;
        fn waveOutUnprepareHeader(hwo: HWaveOut, pwh: *mut WaveHdr, cbwh: u32) -> MmResult;
        fn waveOutWrite(hwo: HWaveOut, pwh: *mut WaveHdr, cbwh: u32) -> MmResult;
        fn waveOutGetPosition(hwo: HWaveOut, pmmt: *mut MmTime, cbmmt: u32) -> MmResult;
        fn waveOutReset(hwo: HWaveOut) -> MmResult;
        fn waveOutClose(hwo: HWaveOut) -> MmResult;
    }

    struct WaveSlot {
        buffer: Box<[u8; CHUNK_BYTES]>,
        header: Box<WaveHdr>,
        in_use: bool,
    }

    fn read_pcm_chunk(
        stdout: &mut std::process::ChildStdout,
        dst: &mut [u8; CHUNK_BYTES],
        stop_flag: &AtomicBool,
    ) -> (usize, bool) {
        let mut filled = 0usize;
        let mut eof = false;
        while filled < CHUNK_BYTES {
            if stop_flag.load(Ordering::Relaxed) {
                return (0, true);
            }
            match stdout.read(&mut dst[filled..]) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => filled += n,
                Err(_) => return (0, true),
            }
        }
        (filled & !3usize, eof)
    }

    fn sample_dac_clock(
        hwo: HWaveOut,
        last_raw_cb: &mut u32,
        total_played_bytes: &mut u64,
        sync_clock: &AvSyncClock,
    ) {
        let mut mmt = MmTime {
            w_type: TIME_BYTES,
            cb: 0,
            pad: 0,
        };
        let res = unsafe { waveOutGetPosition(hwo, &mut mmt, std::mem::size_of::<MmTime>() as u32) };
        if res == MMSYSERR_NOERROR && mmt.w_type == TIME_BYTES {
            let delta = mmt.cb.wrapping_sub(*last_raw_cb) as u64;
            *last_raw_cb = mmt.cb;
            *total_played_bytes = total_played_bytes.saturating_add(delta);
            let played_ms = (*total_played_bytes * 1000) / BYTES_PER_SEC;
            sync_clock.update_audio_played_ms(played_ms);
        }
    }

    pub(super) fn run_audio_loop(
        child_guard: ChildGuard,
        stop_flag: Arc<AtomicBool>,
        muted: Arc<AtomicBool>,
        sync_clock: Arc<AvSyncClock>,
    ) {
        let Some(mut stdout) = child_guard.take_stdout() else {
            sync_clock.mark_audio_unavailable();
            return;
        };

        let block_align = CHANNELS * (BITS_PER_SAMPLE / 8);
        let fmt = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: CHANNELS,
            n_samples_per_sec: SAMPLE_RATE,
            n_avg_bytes_per_sec: SAMPLE_RATE * (block_align as u32),
            n_block_align: block_align,
            w_bits_per_sample: BITS_PER_SAMPLE,
            cb_size: 0,
        };

        let mut hwo: HWaveOut = std::ptr::null_mut();
        let open_res = unsafe { waveOutOpen(&mut hwo, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL) };
        if open_res != MMSYSERR_NOERROR || hwo.is_null() {
            sync_clock.mark_audio_unavailable();
            child_guard.kill_and_reap();
            return;
        }

        // Pre-buffer Chunk 0 before releasing the A/V start barrier so seeking never starts audio early!
        let mut first_chunk = [0u8; CHUNK_BYTES];
        let (first_len, first_eof) = read_pcm_chunk(&mut stdout, &mut first_chunk, &stop_flag);
        if first_len == 0 || stop_flag.load(Ordering::Relaxed) {
            sync_clock.mark_audio_unavailable();
            unsafe {
                let _ = waveOutClose(hwo);
            }
            child_guard.kill_and_reap();
            return;
        }

        // Synchronize launch with Video Frame 0!
        sync_clock.signal_audio_ready_and_wait();
        if stop_flag.load(Ordering::Relaxed) {
            unsafe {
                let _ = waveOutClose(hwo);
            }
            child_guard.kill_and_reap();
            return;
        }

        let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
        let mut slots: Vec<WaveSlot> = (0..RING_SLOTS)
            .map(|_| {
                let mut buffer = Box::new([0u8; CHUNK_BYTES]);
                let header = Box::new(WaveHdr {
                    lp_data: buffer.as_mut_ptr(),
                    dw_buffer_length: CHUNK_BYTES as u32,
                    dw_bytes_recorded: 0,
                    dw_user: 0,
                    dw_flags: 0,
                    dw_loops: 0,
                    lp_next: std::ptr::null_mut(),
                    reserved: 0,
                });
                WaveSlot {
                    buffer,
                    header,
                    in_use: false,
                }
            })
            .collect();

        let mut last_raw_cb = 0u32;
        let mut total_played_bytes = 0u64;
        let mut cursor = 0usize;
        let mut pending_first = Some((first_chunk, first_len, first_eof));
        let mut scratch = [0u8; CHUNK_BYTES];

        while !stop_flag.load(Ordering::Relaxed) {
            let (aligned_len, hit_eof) = if let Some((buf, len, eof)) = pending_first.take() {
                scratch = buf;
                (len, eof)
            } else {
                read_pcm_chunk(&mut stdout, &mut scratch, &stop_flag)
            };
            if aligned_len == 0 {
                break;
            }

            while !stop_flag.load(Ordering::Relaxed) {
                sample_dac_clock(hwo, &mut last_raw_cb, &mut total_played_bytes, &sync_clock);
                let slot = &mut slots[cursor];
                if !slot.in_use || (slot.header.dw_flags & WHDR_DONE) != 0 {
                    if slot.in_use && (slot.header.dw_flags & WHDR_PREPARED) != 0 {
                        unsafe {
                            let _ = waveOutUnprepareHeader(hwo, &mut *slot.header, hdr_size);
                        }
                        slot.in_use = false;
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(3));
            }
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }

            let slot = &mut slots[cursor];
            if muted.load(Ordering::Relaxed) {
                slot.buffer[..aligned_len].fill(0);
            } else {
                slot.buffer[..aligned_len].copy_from_slice(&scratch[..aligned_len]);
            }
            slot.header.lp_data = slot.buffer.as_mut_ptr();
            slot.header.dw_buffer_length = aligned_len as u32;
            slot.header.dw_flags = 0;

            let prep = unsafe { waveOutPrepareHeader(hwo, &mut *slot.header, hdr_size) };
            if prep == MMSYSERR_NOERROR {
                let wr = unsafe { waveOutWrite(hwo, &mut *slot.header, hdr_size) };
                if wr == MMSYSERR_NOERROR {
                    slot.in_use = true;
                } else {
                    unsafe {
                        let _ = waveOutUnprepareHeader(hwo, &mut *slot.header, hdr_size);
                    }
                }
            }
            sample_dac_clock(hwo, &mut last_raw_cb, &mut total_played_bytes, &sync_clock);

            cursor = (cursor + 1) % RING_SLOTS;
            if hit_eof {
                break;
            }
        }

        if !stop_flag.load(Ordering::Relaxed) {
            let drain_deadline = Instant::now() + Duration::from_millis(240);
            while !stop_flag.load(Ordering::Relaxed) && Instant::now() < drain_deadline {
                sample_dac_clock(hwo, &mut last_raw_cb, &mut total_played_bytes, &sync_clock);
                let any_playing = slots
                    .iter()
                    .any(|s| s.in_use && (s.header.dw_flags & WHDR_DONE) == 0);
                if !any_playing {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
        }

        unsafe {
            let _ = waveOutReset(hwo);
            for slot in &mut slots {
                if (slot.header.dw_flags & WHDR_PREPARED) != 0 {
                    let _ = waveOutUnprepareHeader(hwo, &mut *slot.header, hdr_size);
                }
            }
            let _ = waveOutClose(hwo);
        }
        child_guard.kill_and_reap();
    }
}
