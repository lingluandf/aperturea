//! Low-latency Windows native PCM audio companion (`winmm.dll` `waveOut`) fed by an
//! `ffmpeg` 48kHz stereo `s16le` pipe, supporting 0ms live Mute/Unmute and instant stop.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use parking_lot::Mutex;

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
        // When the last owner drops without explicit reap, ensure no child escapes.
        if Arc::strong_count(&self.0) == 1 {
            self.kill_and_reap();
        }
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
    ) -> Option<Self> {
        #[cfg(not(windows))]
        {
            let _ = (path, start_ms, muted);
            None
        }

        #[cfg(windows)]
        {
            let ffmpeg = resolve_tool("ffmpeg")?;
            let child = spawn_audio_ffmpeg(&ffmpeg, &path, start_ms)?;
            let guard = ChildGuard::new(child);
            let worker_guard = guard.clone_handle();
            let stop_flag = Arc::new(AtomicBool::new(false));
            let worker_stop = Arc::clone(&stop_flag);

            let worker = thread::Builder::new()
                .name("lumaview-audio-out".into())
                .spawn(move || {
                    winmm_output::run_audio_loop(worker_guard, worker_stop, muted);
                })
                .ok()?;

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
    cmd.args(["-hide_banner", "-loglevel", "error", "-ss", &start_sec, "-i"])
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

    // 40ms @ 48kHz stereo 16-bit PCM = 48000 * 0.04 * 4 = 7680 bytes per block (8 blocks = 61.4 KB)
    const SAMPLE_RATE: u32 = 48_000;
    const CHANNELS: u16 = 2;
    const BITS_PER_SAMPLE: u16 = 16;
    const CHUNK_BYTES: usize = 7_680;
    const RING_SLOTS: usize = 8;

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
        fn waveOutReset(hwo: HWaveOut) -> MmResult;
        fn waveOutClose(hwo: HWaveOut) -> MmResult;
    }

    struct WaveSlot {
        buffer: Box<[u8; CHUNK_BYTES]>,
        header: Box<WaveHdr>,
        in_use: bool,
    }

    pub(super) fn run_audio_loop(
        child_guard: ChildGuard,
        stop_flag: Arc<AtomicBool>,
        muted: Arc<AtomicBool>,
    ) {
        let mut stdout = {
            let mut lock = child_guard.0.lock();
            let Some(child) = lock.as_mut() else {
                return;
            };
            let Some(out) = child.stdout.take() else {
                return;
            };
            out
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
        let open_res = unsafe {
            waveOutOpen(
                &mut hwo,
                WAVE_MAPPER,
                &fmt,
                0,
                0,
                CALLBACK_NULL,
            )
        };
        if open_res != MMSYSERR_NOERROR || hwo.is_null() {
            // Headless or audio-less system: drain silently at real-time pace or exit cleanly.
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

        let mut scratch = [0u8; CHUNK_BYTES];
        let mut cursor = 0usize;

        'pump: while !stop_flag.load(Ordering::Relaxed) {
            let mut filled = 0usize;
            while filled < CHUNK_BYTES {
                if stop_flag.load(Ordering::Relaxed) {
                    break 'pump;
                }
                match stdout.read(&mut scratch[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(_) => break 'pump,
                }
            }
            // Align to 4-byte stereo s16le sample frame boundary
            let aligned_len = filled & !3usize;
            if aligned_len == 0 {
                break;
            }

            // Wait until the next ring slot finishes playing
            while !stop_flag.load(Ordering::Relaxed) {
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
                thread::sleep(Duration::from_millis(4));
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

            cursor = (cursor + 1) % RING_SLOTS;
            if filled < CHUNK_BYTES {
                break;
            }
        }

        // Wait briefly for natural tail drain ONLY when not explicitly stopped/paused
        if !stop_flag.load(Ordering::Relaxed) {
            let drain_deadline = std::time::Instant::now() + Duration::from_millis(360);
            while !stop_flag.load(Ordering::Relaxed) && std::time::Instant::now() < drain_deadline {
                let any_playing = slots
                    .iter()
                    .any(|s| s.in_use && (s.header.dw_flags & WHDR_DONE) == 0);
                if !any_playing {
                    break;
                }
                thread::sleep(Duration::from_millis(6));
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
