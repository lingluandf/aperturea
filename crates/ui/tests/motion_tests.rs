use std::time::{Duration, Instant};

use lumaview_ui::motion::{
    AdaptiveFlipTimer, PresenceAnim, SafeTriangle, SpringConfig, SpringState,
};

#[test]
fn test_spring_converges_cleanly_and_preserves_velocity_on_midflight_retarget() {
    let cfg = SpringConfig::snappy();
    let mut spring = SpringState::new(0.0);
    spring.set_target(100.0);

    // Step 4 frames (~33ms at 120Hz)
    for _ in 0..4 {
        spring.step(1.0 / 120.0, cfg);
    }
    let mid_pos = spring.value();
    let mid_vel = spring.velocity();
    assert!(mid_pos > 5.0 && mid_pos < 95.0);
    assert!(mid_vel > 0.0);

    // Retarget mid-flight -> velocity preserved (no discontinuity)
    spring.set_target(20.0);
    assert_eq!(spring.velocity(), mid_vel);

    for _ in 0..240 {
        spring.step(1.0 / 120.0, cfg);
    }
    assert!(spring.is_settled());
    assert!((spring.value() - 20.0).abs() < 0.05);
}

#[test]
fn test_adaptive_flip_timer_drops_duration_under_rapid_key_hold() {
    let mut timer = AdaptiveFlipTimer::new();
    let t0 = Instant::now();
    let d_single = timer.record_flip_at(t0);
    assert_eq!(d_single, Duration::from_millis(110));

    // Any 2nd flip within 450ms (continuous browsing) immediately drops to 0ms (zero twitch!)
    let d_second = timer.record_flip_at(t0 + Duration::from_millis(120));
    assert_eq!(d_second, Duration::ZERO);

    // Slow flip after >= 500ms pause restores gentle transition cleanly
    let d_slow = timer.record_flip_at(t0 + Duration::from_millis(700));
    assert_eq!(d_slow, Duration::from_millis(110));
}

#[test]
fn test_submenu_safe_triangle_keeps_submenu_open_on_diagonal_cursor_path() {
    // Cursor exits parent menu at (100, 100) moving toward submenu spanning x=180, y=[60..200]
    let tri = SafeTriangle::new((100.0, 100.0), (180.0, 60.0), (180.0, 200.0));
    assert!(tri.contains((140.0, 120.0)), "midpoint moving toward submenu is safe");
    assert!(!tri.contains((140.0, 20.0)), "far above submenu exits safe zone");
    assert!(!tri.contains((60.0, 100.0)), "moving left away from submenu exits safe zone");
}

#[test]
fn test_presence_anim_completes_exit_before_unmount() {
    let mut p = PresenceAnim::closed();
    assert!(!p.should_render());
    p.open();
    assert!(p.should_render());
    for _ in 0..60 {
        p.tick(1.0 / 120.0);
    }
    assert!(p.progress() > 0.99);

    p.close();
    // Immediately after close(), must STAY mounted while exit animation runs!
    assert!(p.should_render());
    for _ in 0..60 {
        p.tick(1.0 / 120.0);
    }
    assert!(!p.should_render(), "must unmount cleanly once exit animation reaches 0");
}

#[test]
fn test_presence_anim_reduced_motion_snaps_immediately() {
    let mut p = PresenceAnim::closed();
    p.open();
    let still_running = p.tick_with_reduced_motion(1.0 / 120.0, true);
    assert!(!still_running);
    assert_eq!(p.progress(), 1.0);
    p.close();
    let still_running2 = p.tick_with_reduced_motion(1.0 / 120.0, true);
    assert!(!still_running2);
    assert!(!p.should_render());
}

#[test]
fn test_texture_retirement_queue_respects_active_arc_refs_and_bounds_thumbs() {
    use std::path::PathBuf;
    use std::sync::Arc;
    use lumaview_ui::interaction::{BoundedThumbAtlas, TextureRetirementQueue};

    let mut q: TextureRetirementQueue<u32> = TextureRetirementQueue::new();
    let shared = Arc::new(42u32);
    let pinned_in_compare = Arc::clone(&shared);

    // Retire from VRAM while compare pane still holds a clone -> MUST NOT drop yet!
    q.retire(shared);
    assert!(q.drain_ready_to_drop().is_empty(), "must not drop texture while another pane holds Arc");

    // Once compare pane drops its clone (and retires it), strong_count becomes 1 -> safe to drop!
    q.retire(pinned_in_compare);
    let dropped = q.drain_ready_to_drop();
    assert_eq!(dropped.len(), 1);
    assert_eq!(*dropped[0], 42);

    // Bounded thumb atlas retires oldest textures past capacity
    let mut atlas: BoundedThumbAtlas<u32> = BoundedThumbAtlas::new(2);
    let mut retired = Vec::new();
    for i in 0..4u32 {
        if let Some(evicted) = atlas.insert(PathBuf::from(format!("p{i}.jpg")), Arc::new(i)) {
            retired.push(*evicted);
        }
    }
    assert_eq!(atlas.len(), 2);
    assert_eq!(retired, vec![0, 1]);
}

#[test]
fn test_drag_out_threshold_8px_and_slider_bounds_math() {
    use lumaview_ui::interaction::{
        exceeds_drag_threshold, slider_x_to_zoom, zoom_to_slider_t,
    };

    assert!(!exceeds_drag_threshold((100.0, 100.0), (105.0, 105.0))); // dist = 7.07 < 8
    assert!(exceeds_drag_threshold((100.0, 100.0), (108.0, 100.0))); // dist = 8.0 >= 8

    // Dynamic track bounds: left=800, width=112 covering full 5%..1600% logarithmic zoom range
    let z_left = slider_x_to_zoom(800.0, 800.0, 112.0);
    let z_right = slider_x_to_zoom(912.0, 800.0, 112.0);
    assert!((z_left - 0.05).abs() < 0.001);
    assert!((z_right - 16.0).abs() < 0.01);
    let t_mid = zoom_to_slider_t(1.0);
    let z_roundtrip = slider_x_to_zoom(800.0 + t_mid * 112.0, 800.0, 112.0);
    assert!((z_roundtrip - 1.0).abs() < 0.01);
    let t_800 = zoom_to_slider_t(8.0);
    let z_800 = slider_x_to_zoom(800.0 + t_800 * 112.0, 800.0, 112.0);
    assert!((z_800 - 8.0).abs() < 0.05);
}

#[test]
fn test_rename_text_buffer_cjk_ime_utf16_and_cursor_editing() {
    use lumaview_ui::interaction::RenameTextBuffer;

    let mut buf = RenameTextBuffer::new("北京_001");
    assert_eq!(buf.text(), "北京_001");
    // Cursor starts at end (UTF-8 len = 10, UTF-16 len = 6)
    assert_eq!(buf.selected_utf16_range(), 6..6);

    // Move left 4 chars (before "_001") and insert Chinese via IME composition
    for _ in 0..4 {
        buf.move_left();
    }
    buf.replace_and_mark_utf16(None, "夜景", None);
    assert_eq!(buf.text(), "北京夜景_001");
    assert!(buf.marked_utf16_range().is_some());

    // Commit IME text replacing marked range
    buf.replace_text_utf16(None, "故宫夜景");
    assert_eq!(buf.text(), "北京故宫夜景_001");
    assert!(buf.marked_utf16_range().is_none());

    // Backspace deletes whole CJK char cleanly without panicking on UTF-8 boundary
    buf.backspace();
    assert_eq!(buf.text(), "北京故宫夜_001");
}

#[test]
fn test_modal_shortcut_guard_cursor_zoom_and_submenu_flip_left() {
    use lumaview_ui::interaction::{
        clamp_pan_offset, compute_cursor_zoom_pan, compute_submenu_layout,
        should_block_canvas_shortcut,
    };

    // Modal blocks Delete/Arrows behind Settings/FirstRun, only allows Escape
    assert!(should_block_canvas_shortcut(true, false, "delete"));
    assert!(should_block_canvas_shortcut(false, true, "right"));
    assert!(!should_block_canvas_shortcut(true, false, "escape"));
    assert!(!should_block_canvas_shortcut(false, false, "delete"));

    // Cursor zoom keeps focal point fixed: cursor 100px right of center, 2x zoom shifts pan_x by -100px
    let (nx, ny) = compute_cursor_zoom_pan((0.0, 0.0), (100.0, -50.0), 1.0, 2.0);
    assert!((nx - (-100.0)).abs() < 0.01);
    assert!((ny - 50.0).abs() < 0.01);

    // Pan clamp keeps zoomed image within viewport
    let (cx, cy) = clamp_pan_offset((5000.0, -5000.0), (2000.0, 1000.0), (1000.0, 800.0));
    assert!((cx - 500.0).abs() < 0.01);
    assert!((cy - (-100.0)).abs() < 0.01);

    // Narrow 680px window: primary menu at x=230 (w=236 -> right=466), submenu w=236 would reach 708 > 680 -> flip left!
    let (primary_x, flip_left) = compute_submenu_layout(230.0, 236.0, 236.0, 680.0);
    assert!(flip_left, "submenu must flip to left side when exceeding 680px narrow viewport");
    assert!(primary_x >= 8.0);
}

#[test]
fn test_wheel_zoom_curve_touchpad_normalization_and_1to1_pan_edge_reanchor() {
    use lumaview_ui::interaction::{
        MAX_ZOOM_FACTOR, WHEEL_ZOOM_BASE, compute_clamped_pan_drag, compute_wheel_zoom_target,
        normalize_wheel_lines_to_notches, normalize_wheel_pixels_to_notches,
    };

    // Windows mouse wheel (1 notch = 3 lines) -> 1.0 notch -> exact 1.25x step
    let mouse_notches = normalize_wheel_lines_to_notches(3.0);
    assert!((mouse_notches - 1.0).abs() < 0.001);
    let (z1, snap1) = compute_wheel_zoom_target(1.0, 0.30, mouse_notches, 0.10, MAX_ZOOM_FACTOR);
    assert!(!snap1);
    assert!((z1 - WHEEL_ZOOM_BASE).abs() < 0.001);

    // Precision Touchpad micro-tick (0.3 lines = 0.1 notch) -> gentle ~1.1% step, NEVER explodes!
    let tp_notches = normalize_wheel_lines_to_notches(0.3);
    let (z_tp, _) = compute_wheel_zoom_target(1.0, 0.30, tp_notches, 0.10, MAX_ZOOM_FACTOR);
    assert!(z_tp > 1.005 && z_tp < 1.03, "touchpad micro-tick must scale gently, got {z_tp}");
    assert!((normalize_wheel_pixels_to_notches(100.0) - 1.0).abs() < 0.001);

    // Zooming OUT across fit_zoom from above magnetically snaps cleanly to Fit-to-Window
    let (z_fit, snapped) = compute_wheel_zoom_target(0.33, 0.30, -1.0, 0.10, MAX_ZOOM_FACTOR);
    assert!(snapped);
    assert!((z_fit - 0.30).abs() < 0.001);

    // Continuing to zoom OUT from exact fit smoothly goes below fit without getting stuck
    let (z_below, snapped_below) = compute_wheel_zoom_target(0.30, 0.30, -1.0, 0.10, MAX_ZOOM_FACTOR);
    assert!(!snapped_below);
    assert!((z_below - (0.30 / WHEEL_ZOOM_BASE)).abs() < 0.005);

    // 1:1 pan drag tracks exact pointer delta and re-anchors immediately upon hitting edge
    let (pan, origin, start) =
        compute_clamped_pan_drag((600.0, 300.0), (100.0, 300.0), (0.0, 0.0), (1600.0, 1000.0), (1000.0, 800.0));
    // max_x = (1600-1000)/2 = 300 -> clamped at +300 and origin re-anchored to pointer x=600
    assert!((pan.0 - 300.0).abs() < 0.01);
    assert!((origin.0 - 600.0).abs() < 0.01);
    assert!((start.0 - 300.0).abs() < 0.01);
    // Reversing mouse left by 20px immediately moves pan to 280px (zero dead-zone!)
    let (pan_rev, _, _) =
        compute_clamped_pan_drag((580.0, 300.0), origin, start, (1600.0, 1000.0), (1000.0, 800.0));
    assert!((pan_rev.0 - 280.0).abs() < 0.01);
}

#[test]
fn test_rubber_band_pan_inertia_and_virtualized_filmstrip_gestures() {
    use lumaview_ui::interaction::{
        FilmstripDragIntent, RenameTextBuffer, classify_filmstrip_drag,
        compute_filmstrip_visible_range, compute_rubber_band_pan_drag,
        filmstrip_center_scroll_for, filmstrip_max_scroll, should_block_canvas_shortcut_any,
        step_inertial_coast,
    };

    // 1. Rubber-band pan tracks 1:1 inside bounds and applies soft resistance past edges
    let inside = compute_rubber_band_pan_drag(
        (200.0, 300.0),
        (100.0, 300.0),
        (0.0, 0.0),
        (1600.0, 1000.0),
        (1000.0, 800.0),
    );
    assert!((inside.0 - 100.0).abs() < 0.01);

    let over = compute_rubber_band_pan_drag(
        (600.0, 300.0),
        (100.0, 300.0),
        (0.0, 0.0),
        (1600.0, 1000.0),
        (1000.0, 800.0),
    );
    // max_x = 300, raw = 500 -> overscroll resisted smoothly between 300 and 388
    assert!(over.0 > 300.0 && over.0 < 388.0, "got {}", over.0);

    // 2. Exponential flick inertia glides smoothly and stops cleanly at edge
    let (p1, v1, moving1) = step_inertial_coast(0.0, 1200.0, -300.0, 300.0, 1.0 / 60.0, 7.5);
    assert!(moving1 && p1 > 10.0 && v1 < 1200.0);
    let (p_edge, v_edge, moving_edge) = step_inertial_coast(295.0, 1200.0, -300.0, 300.0, 1.0 / 60.0, 7.5);
    assert!(!moving_edge && (p_edge - 300.0).abs() < 0.01 && v_edge == 0.0);

    // 3. Virtualized filmstrip handles 1,000 photos in O(1) visible range!
    let max_s = filmstrip_max_scroll(1000, 1200.0);
    assert!(max_s > 90_000.0);
    let center_500 = filmstrip_center_scroll_for(500, 1000, 1200.0);
    let vis = compute_filmstrip_visible_range(center_500, 1200.0, 1000, 2);
    assert!(vis.contains(&500));
    assert!(vis.len() <= 20, "must virtualize visible slice, got {} tiles", vis.len());

    // 4. Filmstrip drag disambiguation: horizontal = pan strip, strong pull upward = OLE copy!
    assert_eq!(
        classify_filmstrip_drag((400.0, 700.0), (402.0, 701.0), 660.0),
        FilmstripDragIntent::Undecided
    );
    assert_eq!(
        classify_filmstrip_drag((400.0, 700.0), (360.0, 698.0), 660.0),
        FilmstripDragIntent::PanStrip
    );
    assert_eq!(
        classify_filmstrip_drag((400.0, 700.0), (403.0, 650.0), 660.0),
        FilmstripDragIntent::DragOutFile
    );

    // 5. Rename auto-select-all & replace-on-type + Shift selection
    let mut rbuf = RenameTextBuffer::default();
    rbuf.set_text_selected_all("DSC_0123");
    assert!(rbuf.has_selection());
    assert_eq!(rbuf.selected_text(), "DSC_0123");
    assert_eq!(rbuf.visual_segments(), ("", "DSC_0123", ""));
    rbuf.insert_str("夜景封面");
    assert_eq!(rbuf.text(), "夜景封面");
    assert!(!rbuf.has_selection());
    rbuf.move_left_ext(true);
    rbuf.move_left_ext(true);
    assert_eq!(rbuf.selected_text(), "封面");
    rbuf.backspace();
    assert_eq!(rbuf.text(), "夜景");

    // 6. Extended shortcut guard blocks canvas shortcuts behind Delete Confirm and popup menus
    assert!(should_block_canvas_shortcut_any(false, false, true, false, "right"));
    assert!(should_block_canvas_shortcut_any(false, false, false, true, "delete"));
    assert!(!should_block_canvas_shortcut_any(false, false, false, true, "escape"));
}

#[test]
fn test_zoom_spring_honors_fine_epsilon_without_visible_end_snap() {
    // Regression: SpringState::step previously early-exited at hardcoded 0.005 regardless of cfg.epsilon,
    // causing up to a 39px sudden jump on a 7835px photo when settling.
    let cfg = SpringConfig::zoom();
    assert!(
        cfg.epsilon <= 0.0005,
        "zoom spring epsilon must be <= 0.0005 for sub-pixel settle, got {}",
        cfg.epsilon
    );
    let mut s = SpringState::new(0.0);
    s.set_target(0.004); // 0.4% change (~31px on a 7835px photo) must animate, not snap immediately!
    let still_moving = s.step(1.0 / 120.0, cfg);
    assert!(
        still_moving && (s.value() - 0.004).abs() > 0.001,
        "must smoothly step small sub-0.005 deltas instead of snapping immediately; val={}",
        s.value()
    );
}

#[test]
fn test_inertial_coast_is_frame_rate_independent_between_60hz_and_120hz() {
    use lumaview_ui::interaction::step_inertial_coast;

    // 1 step at 60Hz (1/60s) vs 2 steps at 120Hz (1/120s each) must cover identical distance.
    let (p60, v60, _) = step_inertial_coast(0.0, 1200.0, -5000.0, 5000.0, 1.0 / 60.0, 7.5);
    let (p120_a, v120_a, _) = step_inertial_coast(0.0, 1200.0, -5000.0, 5000.0, 1.0 / 120.0, 7.5);
    let (p120_b, v120_b, _) = step_inertial_coast(p120_a, v120_a, -5000.0, 5000.0, 1.0 / 120.0, 7.5);

    assert!(
        (p60 - p120_b).abs() < 0.01,
        "analytical coast must match across 60Hz ({p60}) and 120Hz ({p120_b})"
    );
    assert!((v60 - v120_b).abs() < 0.05);
}

#[test]
fn test_idle_frame_dt_avoids_33ms_lunge_and_zoom_pan_link_locks_cursor_anchor() {
    use lumaview_ui::interaction::compute_cursor_zoom_pan;
    use lumaview_ui::motion::{ZoomPanLink, compute_frame_dt};

    // Waking after 2 seconds idle must take one smooth 120Hz step (~8.33ms), NEVER lunge 33ms!
    let first_dt = compute_frame_dt(2.0, false);
    assert!((0.007..=0.009).contains(&first_dt), "got {first_dt}");
    // Continuous VSync frame uses true elapsed time (0ms on duplicate same-ms repaint)
    assert_eq!(compute_frame_dt(0.0, true), 0.0);
    assert!((compute_frame_dt(1.0 / 60.0, true) - 1.0 / 60.0).abs() < 1e-5);
    assert_eq!(compute_frame_dt(0.040, true), 0.025);

    // Log-zoom animation from Fit (0.15) to 154% (1.54) anchored on cursor at (+220, -140):
    // Every intermediate frame must keep the exact image point under cursor with 0.000px drift!
    let start_zoom = 0.15f32;
    let target_zoom = 1.54f32;
    let cursor_rel = (220.0f32, -140.0f32);
    let start_pan = (0.0f32, 0.0f32);
    let target_pan = compute_cursor_zoom_pan(start_pan, cursor_rel, start_zoom, target_zoom);
    let link = ZoomPanLink {
        start_zoom,
        target_zoom,
        start_pan,
        target_pan,
    };

    let expected_img_x = (cursor_rel.0 - start_pan.0) / start_zoom;
    let expected_img_y = (cursor_rel.1 - start_pan.1) / start_zoom;

    let mut log_spring = SpringState::new(start_zoom.ln());
    log_spring.set_target(target_zoom.ln());
    let cfg = SpringConfig::zoom();
    for frame in 0..120 {
        let moving = log_spring.step(1.0 / 120.0, cfg);
        let z = log_spring.value().exp();
        let pan = link.pan_for_zoom(z);
        let img_x = (cursor_rel.0 - pan.0) / z;
        let img_y = (cursor_rel.1 - pan.1) / z;
        assert!(
            (img_x - expected_img_x).abs() < 0.01 && (img_y - expected_img_y).abs() < 0.01,
            "cursor anchor drifted at frame {frame}: ({img_x}, {img_y}) vs ({expected_img_x}, {expected_img_y})"
        );
        if !moving {
            break;
        }
    }
    assert!(log_spring.is_settled_with(cfg));

    // Mid-flight wheel reversal: pan stays cursor-locked even while momentum briefly carries zoom past start_zoom!
    let rev_start_z = 1.20f32;
    let rev_target_z = 0.96f32;
    let rev_start_pan = compute_cursor_zoom_pan((0.0, 0.0), cursor_rel, 0.50, rev_start_z);
    let rev_target_pan = compute_cursor_zoom_pan(rev_start_pan, cursor_rel, rev_start_z, rev_target_z);
    let rev_link = ZoomPanLink {
        start_zoom: rev_start_z,
        target_zoom: rev_target_z,
        start_pan: rev_start_pan,
        target_pan: rev_target_pan,
    };
    // Momentum carries zoom briefly to 1.24 before curving back to 0.96:
    let pan_overshoot = rev_link.pan_for_zoom(1.24);
    let expected_overshoot = compute_cursor_zoom_pan(rev_start_pan, cursor_rel, rev_start_z, 1.24);
    assert!((pan_overshoot.0 - expected_overshoot.0).abs() < 0.02);
    assert!((pan_overshoot.1 - expected_overshoot.1).abs() < 0.02);
}

#[test]
fn test_zoom_first_frame_is_immediately_responsive_with_no_sluggish_ease_in() {
    use lumaview_ui::motion::{ZOOM_EASE_RATE, ZOOM_EPSILON};

    // Exponential log-zoom ease-out responds immediately on Frame 0 (no sluggish S-curve delay)
    // and is mathematically frame-rate independent across 60Hz and 120Hz!
    let start = 0.15f32.ln();
    let target = 1.0f32.ln();
    let total = (target - start).abs();

    let mut s120 = SpringState::new(start);
    s120.set_target(target);
    assert!(s120.step_exponential(1.0 / 120.0, ZOOM_EASE_RATE, ZOOM_EPSILON));
    let first_frame_frac = (s120.value() - start).abs() / total;
    assert!(
        first_frame_frac >= 0.10,
        "first 120Hz frame must respond immediately (>=10% of log-zoom travel), got {:.1}%",
        first_frame_frac * 100.0
    );

    // 2 steps at 120Hz must match 1 step at 60Hz identically (< 1e-5)!
    s120.step_exponential(1.0 / 120.0, ZOOM_EASE_RATE, ZOOM_EPSILON);
    let mut s60 = SpringState::new(start);
    s60.set_target(target);
    s60.step_exponential(1.0 / 60.0, ZOOM_EASE_RATE, ZOOM_EPSILON);
    assert!(
        (s120.value() - s60.value()).abs() < 1e-5,
        "60Hz ({}) vs 120Hz ({}) mismatch",
        s60.value(),
        s120.value()
    );

    // Reversing direction mid-flight turns around on Frame 0 with ZERO fighting old momentum!
    let mid_val = s120.value();
    s120.set_target(start);
    s120.step_exponential(1.0 / 120.0, ZOOM_EASE_RATE, ZOOM_EPSILON);
    assert!(
        s120.value() < mid_val,
        "reversing double-click mid-flight must shrink immediately on Frame 0"
    );
}

#[test]
fn test_double_click_tracker_handles_back_to_back_jitter_long_press_and_small_photos() {
    use lumaview_ui::interaction::{DoubleClickTracker, compute_double_click_zoom};

    let mut dc = DoubleClickTracker::new();
    let t0 = Instant::now();

    // 1. Back-to-back double-clicks (zoom in -> immediately zoom out 180ms later) MUST BOTH fire!
    //    (Previously GPUI's ClickState counted 3, 4 and locked out the second double-click!)
    assert!(!dc.on_mouse_down(t0, (500.0, 400.0)));
    dc.on_mouse_up(t0 + Duration::from_millis(40));
    assert!(
        dc.on_mouse_down(t0 + Duration::from_millis(140), (508.0, 404.0)),
        "natural 9px hand jitter must still register as double-click"
    );
    dc.on_mouse_up(t0 + Duration::from_millis(180));

    // Only 160ms after previous double-click -> immediate 2nd double-click!
    assert!(!dc.on_mouse_down(t0 + Duration::from_millis(340), (508.0, 404.0)));
    dc.on_mouse_up(t0 + Duration::from_millis(380));
    assert!(
        dc.on_mouse_down(t0 + Duration::from_millis(480), (505.0, 400.0)),
        "back-to-back double-click must NEVER be locked out by 500ms ClickState count"
    );

    // 2. Relaxed slightly longer Click 1 (240ms hold, then Click 2 280ms after release = 520ms down-to-down)
    let t1 = t0 + Duration::from_secs(2);
    assert!(!dc.on_mouse_down(t1, (300.0, 300.0)));
    dc.on_mouse_up(t1 + Duration::from_millis(240));
    assert!(
        dc.on_mouse_down(t1 + Duration::from_millis(520), (303.0, 301.0)),
        "slightly longer click-1 press followed promptly by click-2 must still trigger"
    );

    // 3. Real pan drag (> 14px) cancels pending click so clicking after a drag never false-triggers
    let t2 = t0 + Duration::from_secs(4);
    assert!(!dc.on_mouse_down(t2, (300.0, 300.0)));
    dc.on_mouse_move((340.0, 300.0));
    dc.on_mouse_up(t2 + Duration::from_millis(80));
    assert!(!dc.on_mouse_down(t2 + Duration::from_millis(160), (340.0, 300.0)));

    // 4. Smart double-click zoom target: 4K–45MP photo (fit<=50%) -> 100%, 1080p/small photo (fit>50%) -> >=200%!
    assert!((compute_double_click_zoom(0.15) - 1.0).abs() < 0.001);
    assert!((compute_double_click_zoom(0.45) - 1.0).abs() < 0.001);
    assert!(compute_double_click_zoom(0.68) >= 2.0);
    assert!(compute_double_click_zoom(0.85) >= 2.0);
    assert!(compute_double_click_zoom(1.0) >= 2.0);
}

#[test]
fn test_linked_zoom_pan_has_zero_lateral_whiplash_on_portrait_zoom_in_and_out() {
    use lumaview_ui::interaction::{
        clamp_pan_offset, compute_cursor_zoom_pan, compute_zoom_pan_for_frame,
    };
    use lumaview_ui::motion::{ZOOM_EASE_RATE, ZOOM_EPSILON, ZoomPanLink};

    // Reproduce Portrait 3648x5472 @ 150% DPI inside 1066x500 logical viewport:
    // At Fit (z ~ 0.132), disp_w = 321 < vp_w = 1066 (letterboxed horizontally).
    // Double-clicking off-center on the top-left red dot (-100, -120) zooms to 100% (disp = 2432x3648).
    let orig_logical_100 = (3648.0 / 1.5, 5472.0 / 1.5);
    let vp = (1066.0f32, 500.0f32);
    let fit_z = ((vp.0 - 24.0) / orig_logical_100.0).min((vp.1 - 16.0) / orig_logical_100.1);
    let cursor_rel = (-100.0f32, -120.0f32);

    // 1. Zoom IN: Fit -> 100%
    let raw_target_pan = compute_cursor_zoom_pan((0.0, 0.0), cursor_rel, fit_z, 1.0);
    let disp_100 = (orig_logical_100.0 * 1.0, orig_logical_100.1 * 1.0);
    let target_pan = clamp_pan_offset(raw_target_pan, disp_100, vp);
    let link_in = ZoomPanLink {
        start_zoom: fit_z,
        target_zoom: 1.0,
        start_pan: (0.0, 0.0),
        target_pan,
    };

    // Track a fiducial at (-25%, -25%) of image width/height across every 60Hz frame
    let u = (-0.25 * orig_logical_100.0, -0.25 * orig_logical_100.1);
    let mut spring = SpringState::new(fit_z.ln());
    spring.set_target(1.0f32.ln());
    let mut prev_sx = u.0 * fit_z;
    let mut sign_x = 0.0f32;
    for frame in 0..80 {
        let moving = spring.step_exponential(1.0 / 60.0, ZOOM_EASE_RATE, ZOOM_EPSILON);
        let z = spring.value().exp();
        let disp = (orig_logical_100.0 * z, orig_logical_100.1 * z);
        let pan = compute_zoom_pan_for_frame(link_in, z, moving, disp, vp);
        let sx = pan.0 + u.0 * z;
        let dx = sx - prev_sx;
        if dx.abs() > 0.05 {
            if sign_x == 0.0 {
                sign_x = dx.signum();
            } else {
                assert_eq!(
                    dx.signum(),
                    sign_x,
                    "Zoom-IN lateral whiplash detected at frame {frame}: prev_sx={prev_sx:.2} -> sx={sx:.2} (dx={dx:+.2})"
                );
            }
        }
        prev_sx = sx;
        if !moving {
            break;
        }
    }

    // 2. Zoom OUT: 100% -> Fit
    let link_out = ZoomPanLink {
        start_zoom: 1.0,
        target_zoom: fit_z,
        start_pan: target_pan,
        target_pan: (0.0, 0.0),
    };
    let mut spring_out = SpringState::new(1.0f32.ln());
    spring_out.set_target(fit_z.ln());
    let mut prev_sx_out = target_pan.0 + u.0 * 1.0;
    let mut sign_x_out = 0.0f32;
    for frame in 0..80 {
        let moving = spring_out.step_exponential(1.0 / 60.0, ZOOM_EASE_RATE, ZOOM_EPSILON);
        let z = spring_out.value().exp();
        let disp = (orig_logical_100.0 * z, orig_logical_100.1 * z);
        let pan = compute_zoom_pan_for_frame(link_out, z, moving, disp, vp);
        let sx = pan.0 + u.0 * z;
        let dx = sx - prev_sx_out;
        if dx.abs() > 0.05 {
            if sign_x_out == 0.0 {
                sign_x_out = dx.signum();
            } else {
                assert_eq!(
                    dx.signum(),
                    sign_x_out,
                    "Zoom-OUT lateral whiplash detected at frame {frame}: prev_sx={prev_sx_out:.2} -> sx={sx:.2} (dx={dx:+.2})"
                );
            }
        }
        prev_sx_out = sx;
        if !moving {
            break;
        }
    }
}

#[test]
fn test_pan_drag_deadzone_and_inertia_guard_block_double_click_jitter() {
    use lumaview_ui::interaction::{
        exceeds_pan_drag_threshold, exceeds_slider_drag_threshold, should_launch_pan_inertia,
    };

    // Tiny 2-3.5 logical px hand tremor during Click 1 of a double-click must NOT engage pan
    assert!(!exceeds_pan_drag_threshold((500.0, 300.0), (502.5, 302.0)));
    assert!(exceeds_pan_drag_threshold((500.0, 300.0), (504.5, 300.0)));

    // Tiny 5px click jitter with apparent high velocity (200 px/s over 25ms) must NEVER launch flick inertia!
    assert!(!should_launch_pan_inertia(true, 5.0, 220.0, true, false));
    assert!(!should_launch_pan_inertia(false, 25.0, 400.0, true, false));
    // Genuine flick drag (>= 12px travel, > 140 px/s, recent release) DOES coast smoothly
    assert!(should_launch_pan_inertia(true, 45.0, 420.0, true, false));

    // Clicking the zoom slider track with 2px finger jitter must NOT snap into immediate drag mode!
    assert!(!exceeds_slider_drag_threshold(900.0, 902.0));
    assert!(exceeds_slider_drag_threshold(900.0, 904.5));
}

#[test]
fn test_button_zoom_out_magnetically_snaps_back_to_fit() {
    use lumaview_ui::interaction::{MAX_ZOOM_FACTOR, compute_button_zoom_step};

    let fit = 0.236f32;
    // Zooming IN once from Fit -> 1.25 * fit, not fit mode
    let (z_in, snap_in) = compute_button_zoom_step(fit, fit, true, 0.10, MAX_ZOOM_FACTOR);
    assert!(!snap_in);
    assert!((z_in - fit * 1.25).abs() < 0.001);

    // Clicking (-) once from 1.25 * fit -> snaps cleanly back to exact Fit mode!
    let (z_out, snap_out) = compute_button_zoom_step(z_in, fit, false, 0.10, MAX_ZOOM_FACTOR);
    assert!(snap_out, "clicking (-) from 1 step above Fit must restore Fit mode");
    assert!((z_out - fit).abs() < 0.0005);

    // Clicking (-) again FROM exact Fit cleanly zooms below Fit without getting stuck
    let (z_below, snap_below) = compute_button_zoom_step(fit, fit, false, 0.10, MAX_ZOOM_FACTOR);
    assert!(!snap_below);
    assert!((z_below - fit / 1.25).abs() < 0.001);
}

#[test]
fn test_settings_tab_slide_transition_forward_reverse_interrupt_and_reduced_motion() {
    use lumaview_ui::motion::{MotionToken, PresenceAnim, TabSlideTransition};

    // 1. Forward transition (0 -> 3): incoming slides from +dx to 0, outgoing slides 0 -> -dx
    let mut anim = TabSlideTransition::new(0);
    assert!(!anim.is_animating());
    anim.select(3, false);
    assert!(anim.is_animating());
    assert_eq!(anim.active(), 3);
    assert_eq!(anim.previous(), Some(0));
    assert!(anim.incoming_offset_px() > 0.0);

    let mut prev_prog = 0.0f32;
    let mut steps = 0usize;
    while anim.tick(1.0 / 120.0, false) {
        let p = anim.progress();
        assert!(p >= prev_prog - 0.0001 && p <= 1.005, "non-monotonic progress: {p}");
        prev_prog = p;
        steps += 1;
        assert!(steps < 200, "tab slide failed to settle");
    }
    assert!(!anim.is_animating());
    assert!((anim.indicator_pos() - 3.0).abs() < 0.01);

    // 2. Mid-flight reversal (3 -> 1, then interrupt halfway back to 4): indicator never jumps
    anim.select(1, false);
    for _ in 0..8 {
        anim.tick(1.0 / 120.0, false);
    }
    let ind_mid = anim.indicator_pos();
    assert!(ind_mid < 3.0 && ind_mid > 1.0);
    anim.select(4, false);
    assert!(
        (anim.indicator_pos() - ind_mid).abs() < 1e-4,
        "mid-flight tab switch must preserve indicator position without snapping"
    );

    // Indicator rect interpolation smoothly tracks measured tab rects
    let rects = [
        (100.0, 90.0),
        (194.0, 80.0),
        (278.0, 100.0),
        (382.0, 90.0),
        (476.0, 110.0),
    ];
    let (left, width) = anim.interpolate_indicator_rect(&rects, 100.0).unwrap();
    assert!(left > 0.0 && (80.0..=110.0).contains(&width));

    // 3. Reduced motion settles in a single instant step with zero offset
    anim.select(0, true);
    assert!(!anim.is_animating());
    assert_eq!(anim.active(), 0);
    assert_eq!(anim.incoming_offset_px(), 0.0);
    assert_eq!(anim.indicator_pos(), 0.0);

    // 4. Interruptible Menu presence preserves momentum when re-opened mid-exit (no snap reset!)
    let mut menu = PresenceAnim::opened().with_config(MotionToken::Menu.spring_config());
    menu.close();
    for _ in 0..6 {
        menu.tick(1.0 / 120.0);
    }
    let mid_close = menu.progress();
    assert!(mid_close > 0.1 && mid_close < 0.95);
    menu.open();
    assert!(
        (menu.progress() - mid_close).abs() < 1e-4,
        "re-opening menu mid-exit must not snap back to 0.0"
    );
}

#[test]
fn test_motion_tokens_and_tab_slide_stability_across_60hz_120hz_and_frame_drops() {
    use lumaview_ui::motion::{MotionToken, PresenceAnim, TabSlideTransition};

    // Rapid bounce spam across all 5 tabs under mixed 60Hz, 120Hz, and heavy frame-drop dt (50ms)
    let mut tab = TabSlideTransition::new(0);
    let sequence = [4usize, 1, 3, 0, 2, 4, 2];
    let dts = [1.0 / 120.0, 1.0 / 60.0, 0.05];
    for (step_idx, &target) in sequence.iter().enumerate() {
        tab.select(target, false);
        for tick_i in 0..4 {
            let dt = dts[(step_idx + tick_i) % dts.len()];
            tab.tick(dt, false);
            let pos = tab.indicator_pos();
            assert!(pos.is_finite() && (-0.25..=4.25).contains(&pos), "out-of-bounds indicator: {pos}");
            let op_in = tab.incoming_opacity();
            let op_out = tab.outgoing_opacity();
            assert!((0.0..=1.0).contains(&op_in));
            assert!((0.0..=1.0).contains(&op_out));
        }
    }
    let mut settle_steps = 0;
    while tab.tick(1.0 / 60.0, false) {
        settle_steps += 1;
        assert!(settle_steps < 200, "tab bounce failed to settle");
    }
    assert!((tab.indicator_pos() - 2.0).abs() < 0.02);

    // Every MotionToken converges smoothly without NaN or runaway overshoot under 60Hz, 120Hz, and drops
    for token in [
        MotionToken::Micro,
        MotionToken::Menu,
        MotionToken::Drawer,
        MotionToken::Modal,
        MotionToken::SharedElement,
        MotionToken::Page,
    ] {
        for &dt in &[1.0 / 120.0f32, 1.0 / 60.0, 0.045] {
            let mut anim = PresenceAnim::closed().with_config(token.spring_config());
            anim.open();
            let mut steps = 0usize;
            while anim.tick(dt) {
                let p = anim.progress();
                assert!(p.is_finite() && (0.0..=1.05).contains(&p));
                steps += 1;
                assert!(steps < 300, "{token:?} failed to converge at dt={dt}");
            }
            assert!((anim.progress() - 1.0).abs() < 0.01);

            // Reduced motion completes in a single instant step
            let mut rm = PresenceAnim::closed().with_config(token.spring_config());
            rm.open();
            assert!(!rm.tick_with_reduced_motion(dt, true));
            assert_eq!(rm.progress(), 1.0);
        }
    }
}

