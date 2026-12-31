//! Native Windows two-state hand cursors (Open Palm ✋ / Closed Grabbing Hand ✊) matching
//! Windows 11 Photos ergonomics, bypassing `gpui_platform_windows 0.3.0`'s missing
//! `CursorStyle::OpenHand` / `ClosedHand` mappings via a lightweight `WM_SETCURSOR` hook.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandCursorMode {
    /// Let GPUI manage normal system cursors (`IDC_ARROW`, `IDC_HAND`, `IDC_IBEAM`, resize borders).
    Default = 0,
    /// Five-finger open palm (white fill + crisp dark outline) when hovering a pannable surface.
    OpenHand = 1,
    /// Curled four-finger grabbing hand when actively dragging a pannable surface.
    ClosedHand = 2,
}

/// Rasterizes a crisp DPI-aware 32-bit BGRA hand cursor bitmap (`size × size`) modeled directly
/// after Windows 11 Photos' measured open palm (`16×21 dip`) and closed grabbing hand (`16×16 dip`).
/// Returns premultiplied BGRA pixels + `(hotspot_x, hotspot_y)`.
pub fn rasterize_hand_cursor(closed: bool, size: u32) -> (Vec<u8>, u32, u32) {
    let s = size.clamp(24, 96);
    let mut bgra = vec![0u8; (s * s * 4) as usize];

    // Normalized coordinate space: 0.0..32.0 (matching 1x logical 32px cursor canvas).
    // Open hand spans roughly x=[8..24] (16u wide), y=[5..26] (21u tall).
    // Closed hand keeps identical palm/thumb while curling the 4 fingers down by ~5.5u (16u tall).
    let scale = 32.0 / s as f32;

    // Distance from point (px, py) to line segment (ax, ay)-(bx, by) minus capsule radius `r`.
    let sd_capsule = |px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, r: f32| -> f32 {
        let pax = px - ax;
        let pay = py - ay;
        let bax = bx - ax;
        let bay = by - ay;
        let denom = (bax * bax + bay * bay).max(1e-6);
        let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
        ((pax - bax * h).powi(2) + (pay - bay * h).powi(2)).sqrt() - r
    };

    // Distance from point to rounded box centered at (cx, cy) with half-extents (hx, hy) and radius `r`.
    let sd_round_box = |px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32| -> f32 {
        let qx = (px - cx).abs() - (hx - r).max(0.0);
        let qy = (py - cy).abs() - (hy - r).max(0.0);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    };

    // Finger top Y positions in 32u grid (Windows 11 Photos proportions: middle tallest, pinky shortest)
    let (f1_top, f2_top, f3_top, f4_top, palm_top, palm_bot) = if closed {
        // Curled gripping fingers (~5.5u shorter than open palm)
        (11.6f32, 10.8f32, 11.4f32, 12.6f32, 16.0f32, 24.4f32)
    } else {
        // Straight upright open fingers
        (7.2f32, 5.4f32, 6.4f32, 8.6f32, 15.8f32, 26.2f32)
    };

    // Finger X centers (4 parallel fingers across x=11.5..22.6)
    let f_xs = [12.1f32, 15.35, 18.6, 21.75];
    let f_tops = [f1_top, f2_top, f3_top, f4_top];
    let f_r = 1.55f32;

    // Thumb geometry angled diagonally upper-left from lower-left palm (tucks inward when gripping)
    let (th_ax, th_ay, th_bx, th_by, th_r) = if closed {
        (11.8f32, 20.6f32, 9.5f32, 17.5f32, 1.50f32)
    } else {
        (11.8f32, 21.6f32, 8.2f32, 17.4f32, 1.55f32)
    };

    // Outline width in 32u space (~1.15u -> ~1.7px crisp dark outline at 150% DPI)
    let outline_w = 1.15f32;
    let aa = (scale * 0.75).max(0.35);

    for py_i in 0..s {
        let py = (py_i as f32 + 0.5) * scale;
        for px_i in 0..s {
            let px = (px_i as f32 + 0.5) * scale;

            // Union of palm + 4 fingers + angled thumb
            let mut d = sd_round_box(
                px,
                py,
                16.9,
                (palm_top + palm_bot) * 0.5,
                6.3,
                (palm_bot - palm_top) * 0.5,
                4.2,
            );
            for i in 0..4 {
                let df = sd_capsule(px, py, f_xs[i], f_tops[i], f_xs[i], palm_top + 1.4, f_r);
                d = d.min(df);
            }
            let d_thumb = sd_capsule(px, py, th_ax, th_ay, th_bx, th_by, th_r);
            d = d.min(d_thumb);

            // Subtle dark interior crease lines separating the 4 fingers (matching Windows 11 Photos!)
            let mut d_crease = 100.0f32;
            let crease_bot = if closed { palm_top + 2.1 } else { palm_top + 0.4 };
            for i in 0..3 {
                let cx = (f_xs[i] + f_xs[i + 1]) * 0.5;
                let cy_top = f_tops[i].max(f_tops[i + 1]) + 0.2;
                let dc = sd_capsule(px, py, cx, cy_top, cx, crease_bot, 0.48);
                d_crease = d_crease.min(dc);
            }
            // Subtle thumb-palm inner fold crease
            let d_thumb_fold = sd_capsule(px, py, 10.6, palm_top + 1.5, 12.2, palm_top + 4.4, 0.42);
            d_crease = d_crease.min(d_thumb_fold);

            // Coverage of clean outer silhouette (white fill + crisp black outline; Windows DWM
            // supplies the native system cursor drop shadow automatically with zero hard halo!)
            let outer_cov = ((outline_w - d) / aa + 0.5).clamp(0.0, 1.0);
            if outer_cov <= 0.004 {
                continue;
            }
            let inner_white = ((-d) / aa + 0.5).clamp(0.0, 1.0);
            let crease_dark = ((-d_crease) / (aa * 0.9) + 0.5).clamp(0.0, 1.0);
            let white_amt = (inner_white * (1.0 - crease_dark * 0.92)).clamp(0.0, 1.0);

            // Pure white inside, crisp dark charcoal (#14161A) on outline & creases
            let hand_lum = 20.0 + white_amt * 235.0;
            let premul_c = (hand_lum * outer_cov).round().clamp(0.0, 255.0) as u8;
            let a_u8 = (outer_cov * 255.0).round().clamp(0.0, 255.0) as u8;

            let idx = ((py_i * s + px_i) * 4) as usize;
            bgra[idx] = premul_c;
            bgra[idx + 1] = premul_c;
            bgra[idx + 2] = premul_c;
            bgra[idx + 3] = a_u8;
        }
    }

    let hotspot = s / 2;
    (bgra, hotspot, hotspot)
}

#[cfg(windows)]
mod win_impl {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};
    use std::sync::{Mutex, OnceLock};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, CreateIconIndirect, EnumThreadWindows, GWLP_WNDPROC, HCURSOR, HTCLIENT,
        ICONINFO, IsWindowVisible, SendMessageW, SetCursor, SetWindowLongPtrW, WM_MOUSEMOVE,
        WM_SETCURSOR, WM_USER, WNDPROC,
    };
    use windows_core::BOOL;

    use super::{HandCursorMode, rasterize_hand_cursor};

    static ACTIVE_MODE: AtomicU8 = AtomicU8::new(0);
    static ACTIVE_OPEN_CURSOR: AtomicIsize = AtomicIsize::new(0);
    static ACTIVE_CLOSED_CURSOR: AtomicIsize = AtomicIsize::new(0);
    static HOOKED_HWND: AtomicIsize = AtomicIsize::new(0);
    static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);

    static CURSOR_CACHE: OnceLock<Mutex<HashMap<(bool, u32), isize>>> = OnceLock::new();

    fn cursor_size_for_dpi(dpi_scale: f32) -> u32 {
        let px = (32.0 * dpi_scale.clamp(1.0, 3.0)).round() as u32;
        // Bucket to crisp standard cursor sizes (32 / 40 / 48 / 56 / 64 / 80 / 96)
        ((px + 4) / 8 * 8).clamp(32, 96)
    }

    pub(super) fn create_win32_hand_cursor(closed: bool, size: u32) -> Option<isize> {
        let (bgra, hx, hy) = rasterize_hand_cursor(closed, size);
        unsafe {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size as i32,
                    biHeight: -(size as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm_color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            if hbm_color.is_invalid() || bits.is_null() {
                let _ = DeleteObject(hbm_color.into());
                return None;
            }
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());

            // 1-bpp AND mask initialized to 0 (fully driven by 32-bit alpha channel in color DIB)
            let row_bytes = ((size as usize).div_ceil(16)) * 2;
            let mask_buf = vec![0u8; row_bytes * size as usize];
            let hbm_mask = CreateBitmap(
                size as i32,
                size as i32,
                1,
                1,
                Some(mask_buf.as_ptr() as *const std::ffi::c_void),
            );
            if hbm_mask.is_invalid() {
                let _ = DeleteObject(hbm_color.into());
                return None;
            }

            let ii = ICONINFO {
                fIcon: BOOL(0),
                xHotspot: hx,
                yHotspot: hy,
                hbmMask: hbm_mask,
                hbmColor: hbm_color,
            };
            let hicon = CreateIconIndirect(&ii).ok();
            let _ = DeleteObject(hbm_color.into());
            let _ = DeleteObject(hbm_mask.into());
            hicon.map(|h| h.0 as isize).filter(|&raw| raw != 0)
        }
    }

    fn cached_hand_cursor(closed: bool, dpi_scale: f32) -> isize {
        let size = cursor_size_for_dpi(dpi_scale);
        let cache = CURSOR_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&raw) = guard.get(&(closed, size)) {
            return raw;
        }
        let created = create_win32_hand_cursor(closed, size).unwrap_or(0);
        if created != 0 {
            guard.insert((closed, size), created);
        }
        created
    }

    fn active_override_cursor() -> Option<HCURSOR> {
        let raw = match ACTIVE_MODE.load(Ordering::Acquire) {
            1 => ACTIVE_OPEN_CURSOR.load(Ordering::Acquire),
            2 => ACTIVE_CLOSED_CURSOR.load(Ordering::Acquire),
            _ => 0,
        };
        if raw != 0 {
            Some(HCURSOR(raw as *mut std::ffi::c_void))
        } else {
            None
        }
    }

    unsafe extern "system" fn cursor_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_SETCURSOR {
            let hit_test = (lparam.0 & 0xFFFF) as u16;
            if hit_test == HTCLIENT as u16
                && let Some(hcur) = active_override_cursor()
            {
                unsafe {
                    SetCursor(Some(hcur));
                }
                return LRESULT(1);
            }
        }

        let orig_raw = ORIG_WNDPROC.load(Ordering::Acquire);
        let result = if orig_raw != 0 {
            let orig: WNDPROC = unsafe { std::mem::transmute(orig_raw) };
            unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) }
        } else {
            LRESULT(0)
        };

        // Re-assert our hand cursor right after GPUI's internal WM_USER cursor-change message
        // so GPUI can never overwrite our OpenHand/ClosedHand with IDC_ARROW mid-hover/drag.
        if msg >= WM_USER
            && let Some(hcur) = active_override_cursor()
        {
            unsafe {
                SetCursor(Some(hcur));
            }
        }
        result
    }

    unsafe extern "system" fn enum_thread_wnd_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                let out = lparam.0 as *mut isize;
                if !out.is_null() {
                    *out = hwnd.0 as isize;
                }
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    fn find_current_thread_hwnd() -> Option<HWND> {
        unsafe {
            let mut found: isize = 0;
            let _ = EnumThreadWindows(
                GetCurrentThreadId(),
                Some(enum_thread_wnd_cb),
                LPARAM(&mut found as *mut isize as isize),
            );
            if found != 0 {
                Some(HWND(found as *mut std::ffi::c_void))
            } else {
                None
            }
        }
    }

    fn ensure_hooked(hwnd: HWND) {
        let raw = hwnd.0 as isize;
        if raw == 0 || HOOKED_HWND.load(Ordering::Acquire) == raw {
            return;
        }
        unsafe {
            let prev = SetWindowLongPtrW(
                hwnd,
                GWLP_WNDPROC,
                cursor_wndproc as *const () as usize as isize,
            );
            if prev != 0 && prev != cursor_wndproc as *const () as usize as isize {
                ORIG_WNDPROC.store(prev, Ordering::Release);
                HOOKED_HWND.store(raw, Ordering::Release);
            }
        }
    }

    pub fn apply_hand_cursor_override(mode: HandCursorMode, dpi_scale: f32) {
        let open_raw = cached_hand_cursor(false, dpi_scale);
        let closed_raw = cached_hand_cursor(true, dpi_scale);
        ACTIVE_OPEN_CURSOR.store(open_raw, Ordering::Release);
        ACTIVE_CLOSED_CURSOR.store(closed_raw, Ordering::Release);

        let prev_mode = ACTIVE_MODE.swap(mode as u8, Ordering::AcqRel);
        let hwnd = find_current_thread_hwnd();
        if let Some(h) = hwnd {
            ensure_hooked(h);
        }

        if let Some(hcur) = active_override_cursor() {
            unsafe {
                SetCursor(Some(hcur));
            }
        } else if prev_mode != HandCursorMode::Default as u8
            && let Some(h) = hwnd
        {
            // Restore GPUI's native cursor immediately when leaving hand mode (no wait for mouse move)
            unsafe {
                let lparam = LPARAM((HTCLIENT as isize) | ((WM_MOUSEMOVE as isize) << 16));
                let _ = SendMessageW(h, WM_SETCURSOR, Some(WPARAM(h.0 as usize)), Some(lparam));
            }
        }
    }

    #[cfg(test)]
    pub(super) fn create_test_cursor(closed: bool, size: u32) -> Option<isize> {
        create_win32_hand_cursor(closed, size)
    }
}

#[cfg(windows)]
pub use win_impl::apply_hand_cursor_override;

#[cfg(not(windows))]
pub fn apply_hand_cursor_override(_mode: HandCursorMode, _dpi_scale: f32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_and_closed_hand_cursors_render_distinct_outlined_palm_bitmaps() {
        let (open_px, ox, oy) = rasterize_hand_cursor(false, 48);
        let (closed_px, cx, cy) = rasterize_hand_cursor(true, 48);
        assert_eq!((ox, oy), (24, 24));
        assert_eq!((cx, cy), (24, 24));
        assert_ne!(open_px, closed_px, "open and closed hand bitmaps must differ");

        // Measure visible vertical bounds (alpha > 128) — open hand must be taller than curled closed hand!
        let y_span = |buf: &[u8]| -> (u32, u32, usize, usize) {
            let mut min_y = 48u32;
            let mut max_y = 0u32;
            let mut white_count = 0usize;
            let mut outline_count = 0usize;
            for y in 0..48u32 {
                for x in 0..48u32 {
                    let i = ((y * 48 + x) * 4) as usize;
                    let a = buf[i + 3];
                    if a > 128 {
                        min_y = min_y.min(y);
                        max_y = max_y.max(y);
                        if buf[i] > 200 {
                            white_count += 1;
                        } else if buf[i] < 80 {
                            outline_count += 1;
                        }
                    }
                }
            }
            (min_y, max_y, white_count, outline_count)
        };

        let (o_min, o_max, o_white, o_dark) = y_span(&open_px);
        let (c_min, c_max, c_white, c_dark) = y_span(&closed_px);
        let open_h = o_max - o_min + 1;
        let closed_h = c_max - c_min + 1;
        assert!(
            open_h > closed_h + 4,
            "open palm ({open_h}px) must be noticeably taller than curled grab hand ({closed_h}px)"
        );
        assert!(o_white > 120 && o_dark > 80, "open palm needs white fill + crisp dark outline");
        assert!(c_white > 100 && c_dark > 80, "closed hand needs white fill + crisp dark outline");

        #[cfg(windows)]
        {
            let h_open = win_impl::create_test_cursor(false, 48);
            let h_closed = win_impl::create_test_cursor(true, 48);
            assert!(h_open.is_some() && h_closed.is_some());
            assert_ne!(h_open, h_closed);
        }
    }
}
