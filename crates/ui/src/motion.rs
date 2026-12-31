//! 120Hz Motion Engine: interruptible damped harmonic springs, presence enter/exit lifecycle,
//! adaptive rapid page-flip duration, and Safe Triangle submenu hover guard.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringConfig {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
    pub epsilon: f32,
}

impl SpringConfig {
    pub const fn new(stiffness: f32, damping: f32, mass: f32) -> Self {
        Self {
            stiffness,
            damping,
            mass,
            epsilon: 0.002,
        }
    }

    /// Snappy UI popovers, menus, submenus, and micro-interactions (~130-150ms).
    pub const fn snappy() -> Self {
        Self::new(420.0, 34.0, 1.0)
    }

    /// Smooth drawer slides, filmstrip dock reveal, and modals (~180-210ms).
    pub const fn gentle() -> Self {
        Self::new(280.0, 28.0, 1.0)
    }

    /// Silky critically-damped zoom animation (~155ms, zeta = 1.0, zero overshoot) for
    /// click zoom, double-click, Fit, presets, and mouse-wheel steps.
    pub const fn zoom() -> Self {
        Self::new(360.0, 38.0, 1.0)
    }

    /// Snappy critically-damped rubber-band return when releasing a zoomed pan past edges.
    pub const fn pan_bounce() -> Self {
        Self::new(300.0, 34.6, 1.0)
    }

    /// Smooth horizontal filmstrip scroll & centering spring.
    pub const fn filmstrip() -> Self {
        Self::new(260.0, 32.2, 1.0)
    }

    /// Playful subtle tactile flip/rotate response (~160ms).
    pub const fn transform() -> Self {
        Self::new(360.0, 30.0, 1.0)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SpringState {
    value: f32,
    target: f32,
    velocity: f32,
}

impl SpringState {
    pub const fn new(initial: f32) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
        }
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn velocity(&self) -> f32 {
        self.velocity
    }

    /// Retargets the spring while preserving instantaneous velocity for butter-smooth interruption.
    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn set_velocity(&mut self, velocity: f32) {
        self.velocity = velocity;
    }

    pub fn snap_to(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() <= 0.005 && self.velocity.abs() <= 0.05
    }

    /// Advances the spring by `dt` seconds using semi-implicit sub-stepped integration for stability.
    pub fn step(&mut self, dt: f32, cfg: SpringConfig) -> bool {
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        let clamped_dt = dt.clamp(0.0001, 0.05);
        let substeps = 4;
        let h = clamped_dt / substeps as f32;
        for _ in 0..substeps {
            let force = -cfg.stiffness * (self.value - self.target) - cfg.damping * self.velocity;
            let accel = force / cfg.mass.max(0.01);
            self.velocity += accel * h;
            self.value += self.velocity * h;
        }
        if (self.value - self.target).abs() <= cfg.epsilon && self.velocity.abs() <= cfg.epsilon * 20.0
        {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        true
    }
}

/// Manages enter/exit animation lifecycle so menus, submenus, drawers, and modals finish
/// animating out before unmounting.
#[derive(Clone, Copy, Debug)]
pub struct PresenceAnim {
    open: bool,
    spring: SpringState,
    config: SpringConfig,
}

impl PresenceAnim {
    pub const fn closed() -> Self {
        Self {
            open: false,
            spring: SpringState::new(0.0),
            config: SpringConfig::snappy(),
        }
    }

    pub const fn opened() -> Self {
        Self {
            open: true,
            spring: SpringState::new(1.0),
            config: SpringConfig::snappy(),
        }
    }

    pub const fn with_config(mut self, config: SpringConfig) -> Self {
        self.config = config;
        self
    }

    pub fn open(&mut self) {
        self.open = true;
        self.spring.set_target(1.0);
    }

    pub fn close(&mut self) {
        self.open = false;
        self.spring.set_target(0.0);
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn progress(&self) -> f32 {
        self.spring.value().clamp(0.0, 1.0)
    }

    pub fn raw_value(&self) -> f32 {
        self.spring.value()
    }

    pub fn should_render(&self) -> bool {
        self.open || self.spring.value() > 0.015
    }

    pub fn tick(&mut self, dt: f32) -> bool {
        self.spring.step(dt, self.config)
    }

    pub fn tick_with_reduced_motion(&mut self, dt: f32, reduced_motion: bool) -> bool {
        if reduced_motion {
            self.spring.snap_to(if self.open { 1.0 } else { 0.0 });
            return false;
        }
        self.spring.step(dt, self.config)
    }

    pub fn snap(&mut self, open: bool) {
        self.open = open;
        self.spring.snap_to(if open { 1.0 } else { 0.0 });
    }
}

/// Tracks arrow-key / page-flip cadence and automatically compresses transition duration
/// during rapid key hold so animation NEVER slows down fast photo scrubbing.
#[derive(Clone, Debug)]
pub struct AdaptiveFlipTimer {
    recent: VecDeque<Instant>,
}

impl Default for AdaptiveFlipTimer {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveFlipTimer {
    pub fn new() -> Self {
        Self {
            recent: VecDeque::with_capacity(16),
        }
    }

    pub fn record_flip(&mut self) -> Duration {
        self.record_flip_at(Instant::now())
    }

    pub fn record_flip_at(&mut self, now: Instant) -> Duration {
        let window = Duration::from_millis(450);
        while let Some(&front) = self.recent.front() {
            if now.saturating_duration_since(front) > window {
                self.recent.pop_front();
            } else {
                break;
            }
        }
        self.recent.push_back(now);
        // Only apply a subtle transition on isolated slow flips (>= 450ms apart).
        // Any continuous or rapid flipping immediately drops to 0ms to eliminate twitching.
        if self.recent.len() <= 1 {
            Duration::from_millis(110)
        } else {
            Duration::from_millis(0)
        }
    }
}

/// 2D Safe Triangle keeping secondary submenus open while the pointer glides diagonally
/// from a parent menu item toward the submenu panel.
#[derive(Clone, Copy, Debug)]
pub struct SafeTriangle {
    a: (f32, f32),
    b: (f32, f32),
    c: (f32, f32),
}

impl SafeTriangle {
    pub const fn new(origin: (f32, f32), submenu_top: (f32, f32), submenu_bottom: (f32, f32)) -> Self {
        Self {
            a: origin,
            b: submenu_top,
            c: submenu_bottom,
        }
    }

    pub fn contains(&self, p: (f32, f32)) -> bool {
        fn sign(p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)) -> f32 {
            (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
        }
        let d1 = sign(p, self.a, self.b);
        let d2 = sign(p, self.b, self.c);
        let d3 = sign(p, self.c, self.a);
        let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
        let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
        !(has_neg && has_pos)
    }
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let x = 1.0 - t.clamp(0.0, 1.0);
    1.0 - x * x * x
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
