//! Monitor ICC profile lookup, Recycle Bin deletion, Reveal in Explorer, and atomic batch rename.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::PlatformError;

#[cfg(windows)]
pub fn read_primary_monitor_icc() -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    use windows::Win32::UI::ColorSystem::GetICMProfileW;
    use windows::core::PWSTR;

    unsafe {
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let mut buf_len = 0u32;
        let _ = GetICMProfileW(hdc, &mut buf_len, None);
        if buf_len == 0 || buf_len > 4096 {
            let _ = ReleaseDC(None, hdc);
            return None;
        }
        let mut wide = vec![0u16; buf_len as usize];
        let ok = GetICMProfileW(hdc, &mut buf_len, Some(PWSTR(wide.as_mut_ptr()))).as_bool();
        let _ = ReleaseDC(None, hdc);
        if !ok {
            return None;
        }
        while wide.last() == Some(&0) {
            wide.pop();
        }
        let path_str = String::from_utf16(&wide).ok()?;
        fs::read(path_str).ok()
    }
}

#[cfg(not(windows))]
pub fn read_primary_monitor_icc() -> Option<Vec<u8>> {
    None
}

pub fn move_to_recycle_bin(paths: &[PathBuf]) -> Result<(), PlatformError> {
    if paths.is_empty() {
        return Err(PlatformError::EmptyTargets);
    }
    trash::delete_all(paths).map_err(|e| PlatformError::Win32(e.to_string()))
}

pub fn format_explorer_select_arg(path: &Path) -> String {
    format!("/select,\"{}\"", path.display())
}

pub fn reveal_in_explorer(path: &Path) -> Result<(), PlatformError> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("explorer.exe")
            .raw_arg(format_explorer_select_arg(path))
            .spawn()?;
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
    Ok(())
}

/// Two-step atomic batch rename supporting Windows case-only renames (`abc.jpg -> ABC.JPG`)
/// and full rollback if any target file in a RAW+JPG pair conflicts or fails.
pub fn atomic_rename_batch(pairs: &[(PathBuf, PathBuf)]) -> Result<(), PlatformError> {
    if pairs.is_empty() {
        return Err(PlatformError::EmptyTargets);
    }

    // 1. Pre-flight collision check (ignoring case-only self-renames)
    for (src, dst) in pairs {
        let is_case_only = src
            .to_string_lossy()
            .eq_ignore_ascii_case(&dst.to_string_lossy());
        if !is_case_only && dst.exists() {
            return Err(PlatformError::RenameConflict(dst.display().to_string()));
        }
    }

    // 2. Stage all sources to unique same-directory temp names
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut staged: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::with_capacity(pairs.len());

    for (idx, (src, dst)) in pairs.iter().enumerate() {
        let parent = src.parent().unwrap_or_else(|| Path::new("."));
        let tmp = parent.join(format!(
            ".lumaview_rename_{}_{}_{}.tmp",
            std::process::id(),
            stamp,
            idx
        ));
        if let Err(e) = fs::rename(src, &tmp) {
            // Rollback previously staged files
            for (orig, prev_tmp, _) in staged.into_iter().rev() {
                let _ = fs::rename(prev_tmp, orig);
            }
            return Err(PlatformError::Io(e));
        }
        staged.push((src.clone(), tmp, dst.clone()));
    }

    // 3. Move staged temps to final destinations with full rollback on error
    let mut committed: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(staged.len());
    for (i, (_orig, tmp, dst)) in staged.iter().enumerate() {
        if let Err(e) = fs::rename(tmp, dst) {
            // Undo already-committed finals back to originals
            for (orig_path, final_path) in committed.into_iter().rev() {
                let _ = fs::rename(final_path, orig_path);
            }
            // Undo remaining staged temps back to originals
            for (orig_path, rem_tmp, _) in staged[i..].iter().rev() {
                let _ = fs::rename(rem_tmp, orig_path);
            }
            return Err(PlatformError::Io(e));
        }
        committed.push((staged[i].0.clone(), dst.clone()));
    }

    Ok(())
}

pub fn open_ms_store_hevc_page() -> Result<(), PlatformError> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::PCWSTR;

        let op: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        let uri: Vec<u16> = "ms-windows-store://pdp/?ProductId=9NMZLZ57R3T7"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let _ = ShellExecuteW(
                None,
                PCWSTR(op.as_ptr()),
                PCWSTR(uri.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }
    Ok(())
}
