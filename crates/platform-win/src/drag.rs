//! Windows native OLE COM drag-out copy (`CF_HDROP` + `DROPEFFECT_COPY` only).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::PlatformError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragOutcome {
    Copied,
    Cancelled,
}

/// Build the raw `DROPFILES` + UTF-16 double-null-terminated payload for Windows `CF_HDROP`.
/// Header layout (20 bytes):
/// - `pFiles: u32` = 20
/// - `pt.x: i32` = 0
/// - `pt.y: i32` = 0
/// - `fNC: u32` = 0
/// - `fWide: u32` = 1 (UTF-16LE Unicode paths)
pub fn build_hdrop_payload(paths: &[PathBuf]) -> Vec<u8> {
    let mut wide_units: Vec<u16> = Vec::new();
    for p in paths {
        let s = p.to_string_lossy();
        wide_units.extend(s.encode_utf16());
        wide_units.push(0);
    }
    wide_units.push(0); // final double-null terminator

    let header_len = 20u32;
    let mut buf = Vec::with_capacity(header_len as usize + wide_units.len() * 2);
    buf.extend_from_slice(&header_len.to_le_bytes()); // pFiles
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    buf.extend_from_slice(&0u32.to_le_bytes()); // fNC
    buf.extend_from_slice(&1u32.to_le_bytes()); // fWide = TRUE
    for u in wide_units {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf
}

/// Remove stale temporary embedded-JPG drag exports (both unique subdirectories and legacy files)
/// older than `max_age` (called at startup/exit so Explorer always finishes async copies cleanly).
pub fn cleanup_stale_drag_exports(temp_dir: &Path, max_age: Duration) {
    let Ok(rd) = fs::read_dir(temp_dir) else { return };
    let now = SystemTime::now();
    for entry in rd.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
            && now.duration_since(modified).unwrap_or_default() > max_age
        {
            if meta.is_dir() {
                let _ = fs::remove_dir_all(path);
            } else if meta.is_file() {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(windows)]
pub fn start_copy_drag(paths: Vec<PathBuf>) -> Result<DragOutcome, PlatformError> {
    if paths.is_empty() {
        return Err(PlatformError::EmptyTargets);
    }
    let existing: Vec<PathBuf> = paths.into_iter().filter(|p| p.exists()).collect();
    if existing.is_empty() {
        return Err(PlatformError::EmptyTargets);
    }

    let payload = build_hdrop_payload(&existing);
    // Execute Windows OLE DoDragDrop directly on the calling STA UI thread owning the HWND
    // and mouse-capture message loop so Explorer receives reliable DROPEFFECT_COPY drops.
    unsafe { run_ole_copy_drag(payload) }
}

#[cfg(not(windows))]
pub fn start_copy_drag(paths: Vec<PathBuf>) -> Result<DragOutcome, PlatformError> {
    if paths.is_empty() {
        return Err(PlatformError::EmptyTargets);
    }
    Ok(DragOutcome::Cancelled)
}

/// Copies physical files onto the Windows clipboard as `CF_HDROP` so users can press `Ctrl+V`
/// directly into Desktop, File Explorer, WeChat, QQ, or photo editors to paste real files.
#[cfg(windows)]
pub fn copy_files_to_clipboard(paths: &[PathBuf]) -> Result<(), PlatformError> {
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GHND, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_HDROP;

    if paths.is_empty() {
        return Err(PlatformError::EmptyTargets);
    }
    let existing: Vec<PathBuf> = paths.iter().filter(|p| p.exists()).cloned().collect();
    if existing.is_empty() {
        return Err(PlatformError::EmptyTargets);
    }
    let payload = build_hdrop_payload(&existing);

    unsafe {
        let mut opened = false;
        for _ in 0..6 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        if !opened {
            return Err(PlatformError::Win32("无法打开系统剪贴板（正被其他程序占用）".into()));
        }

        let res = (|| -> Result<(), PlatformError> {
            EmptyClipboard().map_err(|e| PlatformError::Win32(e.to_string()))?;
            let hglobal: HGLOBAL = GlobalAlloc(GHND, payload.len())
                .map_err(|e| PlatformError::Win32(e.to_string()))?;
            let ptr = GlobalLock(hglobal) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hglobal));
                return Err(PlatformError::Win32("GlobalLock 失败".into()));
            }
            std::ptr::copy_nonoverlapping(payload.as_ptr(), ptr, payload.len());
            let _ = GlobalUnlock(hglobal);

            if let Err(e) = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hglobal.0))) {
                let _ = GlobalFree(Some(hglobal));
                return Err(PlatformError::Win32(e.to_string()));
            }
            Ok(())
        })();

        let _ = CloseClipboard();
        res
    }
}

#[cfg(not(windows))]
pub fn copy_files_to_clipboard(paths: &[PathBuf]) -> Result<(), PlatformError> {
    if paths.is_empty() {
        return Err(PlatformError::EmptyTargets);
    }
    Ok(())
}

#[cfg(windows)]
unsafe fn run_ole_copy_drag(payload: Vec<u8>) -> Result<DragOutcome, PlatformError> {
    use windows::Win32::Foundation::{
        DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_NOTIMPL,
        GlobalFree, HGLOBAL, S_OK,
    };
    use windows::Win32::System::Com::{
        DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
        IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
    };
    use windows::Win32::System::Memory::{GHND, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::{
        CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, IDropSource,
        IDropSource_Impl, OleInitialize, OleUninitialize,
    };
    use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
    use windows::core::{BOOL, Error, HRESULT, Ref, implement};

    #[implement(IDropSource)]
    struct CopyDropSource;

    impl IDropSource_Impl for CopyDropSource_Impl {
        fn QueryContinueDrag(
            &self,
            fescapepressed: BOOL,
            grfkeystate: MODIFIERKEYS_FLAGS,
        ) -> HRESULT {
            if fescapepressed.as_bool() {
                return DRAGDROP_S_CANCEL;
            }
            if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
                return DRAGDROP_S_DROP;
            }
            S_OK
        }

        fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    #[implement(IDataObject)]
    struct HdropDataObject {
        payload: Vec<u8>,
    }

    impl HdropDataObject {
        fn is_hdrop(fmt: *const FORMATETC) -> bool {
            if fmt.is_null() {
                return false;
            }
            let f = unsafe { &*fmt };
            f.cfFormat == CF_HDROP.0 && (f.tymed & (TYMED_HGLOBAL.0 as u32)) != 0
        }
    }

    impl IDataObject_Impl for HdropDataObject_Impl {
        fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
            if !HdropDataObject::is_hdrop(pformatetcin) {
                return Err(Error::from(DV_E_FORMATETC));
            }
            unsafe {
                let hglobal: HGLOBAL = GlobalAlloc(GHND, self.payload.len())?;
                let ptr = GlobalLock(hglobal) as *mut u8;
                if ptr.is_null() {
                    let _ = GlobalFree(Some(hglobal));
                    return Err(Error::from_win32());
                }
                std::ptr::copy_nonoverlapping(self.payload.as_ptr(), ptr, self.payload.len());
                let _ = GlobalUnlock(hglobal);

                Ok(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 { hGlobal: hglobal },
                    pUnkForRelease: std::mem::ManuallyDrop::new(None),
                })
            }
        }

        fn GetDataHere(
            &self,
            _pformatetc: *const FORMATETC,
            _pmedium: *mut STGMEDIUM,
        ) -> windows::core::Result<()> {
            Err(Error::from(E_NOTIMPL))
        }

        fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
            if HdropDataObject::is_hdrop(pformatetc) {
                S_OK
            } else {
                DV_E_FORMATETC
            }
        }

        fn GetCanonicalFormatEtc(
            &self,
            _pformatectin: *const FORMATETC,
            pformatetcout: *mut FORMATETC,
        ) -> HRESULT {
            if !pformatetcout.is_null() {
                unsafe {
                    (*pformatetcout).ptd = std::ptr::null_mut();
                }
            }
            E_NOTIMPL
        }

        fn SetData(
            &self,
            _pformatetc: *const FORMATETC,
            _pmedium: *const STGMEDIUM,
            _frelease: BOOL,
        ) -> windows::core::Result<()> {
            Err(Error::from(E_NOTIMPL))
        }

        fn EnumFormatEtc(&self, dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
            if dwdirection != DATADIR_GET.0 as u32 {
                return Err(Error::from(E_NOTIMPL));
            }
            let fmt = FORMATETC {
                cfFormat: CF_HDROP.0,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            unsafe {
                windows::Win32::UI::Shell::SHCreateStdEnumFmtEtc(&[fmt])
            }
        }

        fn DAdvise(
            &self,
            _pformatetc: *const FORMATETC,
            _advf: u32,
            _padvsink: Ref<'_, IAdviseSink>,
        ) -> windows::core::Result<u32> {
            Err(Error::from(E_NOTIMPL))
        }

        fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
            Err(Error::from(E_NOTIMPL))
        }

        fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
            Err(Error::from(E_NOTIMPL))
        }
    }

    unsafe {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetAsyncKeyState(vkey: i32) -> i16;
        }
        const VK_LBUTTON: i32 = 0x01;
        // If the user already released the left mouse button before the deferred async
        // task ran, do NOT enter DoDragDrop's modal loop (which would stall keyboard input
        // until the next mouse event or Escape).
        if (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) == 0 {
            log::info!("Skipping OLE DoDragDrop: left mouse button already released");
            return Ok(DragOutcome::Cancelled);
        }

        let ole_inited = OleInitialize(None).is_ok();
        let data_obj: IDataObject = HdropDataObject { payload }.into();
        let drop_src: IDropSource = CopyDropSource.into();
        let mut effect = DROPEFFECT_NONE;
        // Strictly DROPEFFECT_COPY only — never MOVE!
        let hr = DoDragDrop(&data_obj, &drop_src, DROPEFFECT_COPY, &mut effect);
        if ole_inited {
            OleUninitialize();
        }

        if hr == DRAGDROP_S_DROP && (effect.0 & DROPEFFECT_COPY.0) != 0 {
            Ok(DragOutcome::Copied)
        } else {
            Ok(DragOutcome::Cancelled)
        }
    }
}
