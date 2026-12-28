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

    // Rapid 8 flips within 120ms (holding arrow key)
    let mut last_d = d_single;
    for i in 1..=8 {
        last_d = timer.record_flip_at(t0 + Duration::from_millis(i * 15));
    }
    assert!(
        last_d <= Duration::from_millis(35),
        "rapid hold must collapse flip animation duration, got {last_d:?}"
    );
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
