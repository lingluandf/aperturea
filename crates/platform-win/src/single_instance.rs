//! Fast Windows Named Pipe single-instance IPC (<15ms file path forwarding on Explorer double-click).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use crate::PlatformError;

pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\LumaViewSingleInstance_v1";

pub struct SingleInstanceServer {
    rx: mpsc::Receiver<PathBuf>,
    stop: Arc<AtomicBool>,
    pipe_name: String,
}

impl SingleInstanceServer {
    pub fn bind_default() -> Result<Self, PlatformError> {
        Self::bind(DEFAULT_PIPE_NAME)
    }

    #[cfg(windows)]
    pub fn bind(pipe_name: &str) -> Result<Self, PlatformError> {
        use windows::Win32::Foundation::{CloseHandle, ERROR_NO_DATA, ERROR_PIPE_CONNECTED};
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND, ReadFile,
        };
        use windows::Win32::System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
            PIPE_TYPE_BYTE, PIPE_WAIT,
        };
        use windows::core::PCWSTR;

        let wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
        // Verify we own the first instance synchronously before spawning listener thread
        let initial_handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                4,
                4096,
                4096,
                0,
                None,
            )
        };
        if initial_handle.is_invalid() {
            return Err(PlatformError::Win32("命名管道已被现有实例占用".into()));
        }

        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let pipe_owned = pipe_name.to_owned();
        let raw_handle = initial_handle.0 as usize;

        std::thread::Builder::new()
            .name("lumaview-ipc".into())
            .spawn(move || {
                let mut current = windows::Win32::Foundation::HANDLE(raw_handle as *mut _);
                let wide_bg: Vec<u16> = pipe_owned
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();

                loop {
                    let connected = unsafe {
                        match ConnectNamedPipe(current, None) {
                            Ok(()) => true,
                            Err(e) => {
                                e.code() == ERROR_PIPE_CONNECTED.to_hresult()
                                    || e.code() == ERROR_NO_DATA.to_hresult()
                            }
                        }
                    };
                    if stop_bg.load(Ordering::SeqCst) {
                        unsafe {
                            let _ = CloseHandle(current);
                        }
                        break;
                    }
                    if connected {
                        let mut collected = Vec::new();
                        let mut chunk = [0u8; 4096];
                        loop {
                            let mut read_len = 0u32;
                            let res = unsafe {
                                ReadFile(current, Some(&mut chunk), Some(&mut read_len), None)
                            };
                            if read_len > 0 {
                                collected.extend_from_slice(&chunk[..read_len as usize]);
                            }
                            if res.is_err() || read_len == 0 {
                                break;
                            }
                        }
                        if !collected.is_empty() {
                            let msg = String::from_utf8_lossy(&collected).trim().to_owned();
                            if !msg.is_empty() {
                                let _ = tx.send(PathBuf::from(msg));
                            }
                        }
                        unsafe {
                            let _ = DisconnectNamedPipe(current);
                        }
                    }
                    unsafe {
                        let _ = CloseHandle(current);
                    }
                    if stop_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let next = unsafe {
                        CreateNamedPipeW(
                            PCWSTR(wide_bg.as_ptr()),
                            PIPE_ACCESS_INBOUND,
                            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                            4,
                            4096,
                            4096,
                            0,
                            None,
                        )
                    };
                    if next.is_invalid() {
                        break;
                    }
                    current = next;
                }
            })
            .map_err(PlatformError::Io)?;

        Ok(Self {
            rx,
            stop,
            pipe_name: pipe_name.to_owned(),
        })
    }

    #[cfg(not(windows))]
    pub fn bind(pipe_name: &str) -> Result<Self, PlatformError> {
        let (_tx, rx) = mpsc::channel();
        Ok(Self {
            rx,
            stop: Arc::new(AtomicBool::new(false)),
            pipe_name: pipe_name.to_owned(),
        })
    }

    pub fn try_recv(&self) -> Option<PathBuf> {
        self.rx.try_recv().ok()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<PathBuf> {
        self.rx.recv_timeout(timeout).ok()
    }
}

impl Drop for SingleInstanceServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = try_forward_to_named_pipe(&self.pipe_name, None);
    }
}

pub fn try_forward_to_running_instance(arg: Option<&Path>) -> bool {
    try_forward_to_named_pipe(DEFAULT_PIPE_NAME, arg)
}

pub fn try_forward_to_named_pipe(pipe_name: &str, arg: Option<&Path>) -> bool {
    let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(pipe_name) else {
        return false;
    };
    if let Some(p) = arg {
        let payload = format!("{}\n", p.display());
        let _ = file.write_all(payload.as_bytes());
        let _ = file.flush();
    }
    true
}
