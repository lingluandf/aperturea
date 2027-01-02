//! Native Windows taskbar AppUserModelID and DPI-matched `WM_SETICON` (`ICON_SMALL` + `ICON_BIG`).
//!
//! `gpui_platform_windows 0.3.0` registers a single `WNDCLASSW` icon via `LR_DEFAULTSIZE` and
//! never sends `WM_SETICON(ICON_SMALL)`, causing Windows to scale down a 32/48px icon for
//! 16/24px slots. Explicitly loading exact DPI-matched sizes from embedded resource `#1`
//! ensures crisp taskbar, Alt+Tab, and window titlebar icons across 100%–200% DPI.

pub const APP_USER_MODEL_ID: &str = "Aperturea.ImageViewer";

#[cfg(windows)]
pub fn set_process_app_user_model_id(app_id: &str) {
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    use windows::core::PCWSTR;

    let wide: Vec<u16> = app_id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(wide.as_ptr()));
    }
}

#[cfg(windows)]
pub fn apply_embedded_window_icons_for_current_thread(dpi_scale: f32) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumThreadWindows, GW_OWNER, GetSystemMetrics, GetWindow, ICON_BIG, ICON_SMALL, IMAGE_ICON,
        LR_DEFAULTCOLOR, LR_SHARED, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON,
    };
    use windows::core::PCWSTR;
    use windows_core::BOOL;

    struct IconHandles {
        small: isize,
        big: isize,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            // Apply to top-level windows owned by this thread (owner == null)
            let is_top_level = GetWindow(hwnd, GW_OWNER)
                .map(|o| o.0.is_null())
                .unwrap_or(true);
            if is_top_level {
                let icons = &*(lparam.0 as *const IconHandles);
                if icons.small != 0 {
                    let _ = SendMessageW(
                        hwnd,
                        WM_SETICON,
                        Some(WPARAM(ICON_SMALL as usize)),
                        Some(LPARAM(icons.small)),
                    );
                }
                if icons.big != 0 {
                    let _ = SendMessageW(
                        hwnd,
                        WM_SETICON,
                        Some(WPARAM(ICON_BIG as usize)),
                        Some(LPARAM(icons.big)),
                    );
                }
            }
        }
        BOOL(1)
    }

    let scale = dpi_scale.clamp(1.0, 3.0);
    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return;
        };
        let sm_px = ((16.0 * scale).round() as i32)
            .max(GetSystemMetrics(SM_CXSMICON))
            .clamp(16, 64);
        let big_px = ((32.0 * scale).round() as i32)
            .max(GetSystemMetrics(SM_CXICON))
            .clamp(32, 128);

        // winresource::set_icon embeds the primary application icon at integer resource ID 1 (MAKEINTRESOURCEW(1))
        let res_id = PCWSTR(std::ptr::without_provenance::<u16>(1));
        let small = LoadImageW(
            Some(hmod.into()),
            res_id,
            IMAGE_ICON,
            sm_px,
            sm_px,
            LR_DEFAULTCOLOR | LR_SHARED,
        )
        .map(|h| h.0 as isize)
        .unwrap_or(0);
        let big = LoadImageW(
            Some(hmod.into()),
            res_id,
            IMAGE_ICON,
            big_px,
            big_px,
            LR_DEFAULTCOLOR | LR_SHARED,
        )
        .map(|h| h.0 as isize)
        .unwrap_or(0);

        if small == 0 && big == 0 {
            return;
        }
        let handles = IconHandles { small, big };
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(enum_cb),
            LPARAM(&handles as *const IconHandles as isize),
        );
    }
}

#[cfg(not(windows))]
pub fn set_process_app_user_model_id(_app_id: &str) {}

#[cfg(not(windows))]
pub fn apply_embedded_window_icons_for_current_thread(_dpi_scale: f32) {}
