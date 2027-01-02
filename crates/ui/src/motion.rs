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

    pub const fn with_epsilon(mut self, epsilon: f32) -> Self {
        self.epsilon = epsilon;
        self
    }

    /// Snappy UI popovers, menus, submenus, and micro-interactions (~130-150ms).
    pub const fn snappy() -> Self {
        Self::new(420.0, 34.0, 1.0)
    }

    /// Smooth drawer slides, filmstrip dock reveal, and modals (~180-210ms).
    pub const fn gentle() -> Self {
        Self::new(280.0, 28.0, 1.0)
    }

    /// Silky critically-damped log-zoom spring (zeta = 1.0, ~200ms settle, zero overshoot,
    /// sub-pixel precision) for click zoom, double-click, Fit, presets, and mouse-wheel steps.
    pub const fn zoom() -> Self {
        Self::new(484.0, 44.0, 1.0).with_epsilon(0.0004)
    }

    /// Snappy critically-damped rubber-band return when releasing a zoomed pan past edges.
    pub const fn pan_bounce() -> Self {
        Self::new(300.0, 34.64, 1.0).with_epsilon(0.2)
    }

    /// Smooth horizontal filmstrip scroll & centering spring.
    pub const fn filmstrip() -> Self {
        Self::new(260.0, 32.25, 1.0).with_epsilon(0.2)
    }

    /// Smooth view transition spring (Gallery <-> Viewer shared-element glide, ~250ms, zeta = 1.0).
    pub const fn view_transition() -> Self {
        Self::new(340.0, 36.88, 1.0).with_epsilon(0.001)
    }

    /// Playful subtle tactile flip/rotate response (~160ms).
    pub const fn transform() -> Self {
        Self::new(360.0, 30.0, 1.0)
    }

    /// Smooth directional page/tab cross-slide (~200ms, critically damped, zero overshoot).
    pub const fn page() -> Self {
        Self::new(360.0, 37.95, 1.0).with_epsilon(0.001)
    }
}

/// Unified design-system Motion Tokens governing spring physics and spatial travel across
/// menus, drawers, modals, shared-element transitions, and settings tab pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionToken {
    Micro,
    Menu,
    Drawer,
    Modal,
    SharedElement,
    Page,
}

impl MotionToken {
    pub const fn spring_config(self) -> SpringConfig {
        match self {
            Self::Micro => SpringConfig::transform(),
            Self::Menu => SpringConfig::snappy(),
            Self::Drawer => SpringConfig::gentle(),
            Self::Modal => SpringConfig::gentle(),
            Self::SharedElement => SpringConfig::view_transition(),
            Self::Page => SpringConfig::page(),
        }
    }

    pub const fn max_offset_px(self) -> f32 {
        match self {
            Self::Micro => 4.0,
            Self::Menu => 6.0,
            Self::Drawer => 18.0,
            Self::Modal => 14.0,
            Self::SharedElement => 0.0,
            Self::Page => 16.0,
        }
    }

    pub const fn fade_floor(self) -> f32 {
        match self {
            Self::Micro => 0.7,
            Self::Menu | Self::Drawer | Self::Modal | Self::Page => 0.0,
            Self::SharedElement => 1.0,
        }
    }
}

/// Interruptible directional tab transition + spring-gliding indicator controller.
/// Drives both the continuous active-underline indicator and the outgoing/incoming cross-slide
/// content layers for Settings tabs (mouse click and keyboard Left/Right share one pipeline).
#[derive(Clone, Copy, Debug)]
pub struct TabSlideTransition {
    active: usize,
    previous: Option<usize>,
    direction: f32,
    progress: SpringState,
    indicator: SpringState,
}

impl TabSlideTransition {
    pub const fn new(initial: usize) -> Self {
        Self {
            active: initial,
            previous: None,
            direction: 1.0,
            progress: SpringState::new(1.0),
            indicator: SpringState::new(initial as f32),
        }
    }

    pub const fn active(&self) -> usize {
        self.active
    }

    pub const fn previous(&self) -> Option<usize> {
        self.previous
    }

    pub fn indicator_pos(&self) -> f32 {
        self.indicator.value()
    }

    pub fn progress(&self) -> f32 {
        self.progress.value().clamp(0.0, 1.0)
    }

    pub fn is_animating(&self) -> bool {
        self.previous.is_some() && self.progress.value() < 0.995
    }

    /// Selects a new tab index. Preserves indicator velocity across rapid multi-clicks
    /// and mid-flight reversals; snaps immediately when `reduced_motion` is enabled.
    pub fn select(&mut self, next: usize, reduced_motion: bool) {
        if next == self.active {
            return;
        }
        let dir = if next > self.active { 1.0 } else { -1.0 };
        self.direction = dir;
        if reduced_motion {
            self.active = next;
            self.previous = None;
            self.progress.snap_to(1.0);
            self.indicator.snap_to(next as f32);
        } else {
            self.previous = Some(self.active);
            self.active = next;
            self.progress.snap_to(0.0);
            self.progress.set_target(1.0);
            self.indicator.set_target(next as f32);
        }
    }

    pub fn snap_to(&mut self, tab: usize) {
        self.active = tab;
        self.previous = None;
        self.progress.snap_to(1.0);
        self.indicator.snap_to(tab as f32);
    }

    pub fn tick(&mut self, dt: f32, reduced_motion: bool) -> bool {
        if reduced_motion {
            self.previous = None;
            self.progress.snap_to(1.0);
            self.indicator.snap_to(self.active as f32);
            return false;
        }
        let prog_moving = self.progress.step(dt, MotionToken::Page.spring_config());
        let ind_moving = self
            .indicator
            .step(dt, MotionToken::Menu.spring_config().with_epsilon(0.002));
        if !prog_moving {
            self.previous = None;
        }
        prog_moving || ind_moving
    }

    pub fn incoming_opacity(&self) -> f32 {
        self.progress.value().clamp(0.0, 1.0)
    }

    pub fn outgoing_opacity(&self) -> f32 {
        let rem = 1.0 - self.progress.value().clamp(0.0, 1.0);
        rem * rem
    }

    pub fn incoming_offset_px(&self) -> f32 {
        (1.0 - self.progress.value().clamp(0.0, 1.0))
            * MotionToken::Page.max_offset_px()
            * self.direction
    }

    pub fn outgoing_offset_px(&self) -> f32 {
        -self.progress.value().clamp(0.0, 1.0) * MotionToken::Page.max_offset_px() * self.direction
    }

    /// Interpolates `(relative_left, width)` for the gliding underline indicator from measured
    /// per-tab `(window_left, width)` bounds relative to `bar_origin_x`.
    pub fn interpolate_indicator_rect(
        &self,
        rects: &[(f32, f32)],
        bar_origin_x: f32,
    ) -> Option<(f32, f32)> {
        if rects.is_empty() {
            return None;
        }
        let max_idx = (rects.len() - 1) as f32;
        let pos = self.indicator.value().clamp(0.0, max_idx);
        let lo = (pos.floor() as usize).min(rects.len() - 1);
        let hi = (lo + 1).min(rects.len() - 1);
        let frac = (pos - lo as f32).clamp(0.0, 1.0);
        let (l0, w0) = rects[lo];
        let (l1, w1) = rects[hi];
        if w0 <= 1.0 || w1 <= 1.0 {
            return None;
        }
        let left = lerp(l0, l1, frac) - bar_origin_x;
        let width = lerp(w0, w1, frac);
        Some((left.max(0.0), width.max(12.0)))
    }
}

/// Responsive log-zoom exponential ease-out rate (`lambda = 13.5 s^-1`, half-life ~51ms,
/// ~260–280ms visual settle matching measured Windows 11 Photos double-click curve):
/// moves ~10.6% on the first 120Hz frame (~20% at 60Hz) for instant response, glides
/// monotonically to rest (~95% by 220ms) with zero overshoot, zero direction-reversal lag,
/// and 100% frame-rate independence across 60Hz / 120Hz / 144Hz / 240Hz displays.
pub const ZOOM_EASE_RATE: f32 = 13.5;
pub const ZOOM_EPSILON: f32 = 0.0004;

/// Computes a hitch-free animation delta:
/// - Waking from idle (`!was_animating` or gap > 50ms) starts with one nominal 120Hz frame
///   instead of lunging forward by 33ms on Frame 0.
/// - During continuous animation uses true inter-frame elapsed time (0ms on duplicate same-ms
///   repaints, capped at 25ms against OS scheduling hitches).
pub fn compute_frame_dt(raw_dt_secs: f32, was_animating: bool) -> f32 {
    if !was_animating || raw_dt_secs > 0.05 {
        1.0 / 120.0
    } else {
        raw_dt_secs.clamp(0.0, 0.025)
    }
}

/// Geometrically locks `(pan_x, pan_y)` to the live zoom scale `z` during any animated zoom
/// so the pixel under the cursor drifts by 0.000px on every single frame and Fit-to-Window
/// glides in exact lockstep with zero S-curve wobble or edge overshoot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomPanLink {
    pub start_zoom: f32,
    pub target_zoom: f32,
    pub start_pan: (f32, f32),
    pub target_pan: (f32, f32),
}

impl ZoomPanLink {
    pub fn pan_for_zoom(&self, zoom: f32) -> (f32, f32) {
        let span = self.target_zoom - self.start_zoom;
        if span.abs() <= 1e-6 {
            return self.target_pan;
        }
        // Allow gentle extrapolation during mid-flight wheel direction reversals so velocity
        // turnaround stays mathematically cursor-locked instead of freezing pan.
        let t = ((zoom - self.start_zoom) / span).clamp(-0.5, 1.5);
        (
            self.start_pan.0 + (self.target_pan.0 - self.start_pan.0) * t,
            self.start_pan.1 + (self.target_pan.1 - self.start_pan.1) * t,
        )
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
        (self.value - self.target).abs() <= 0.002 && self.velocity.abs() <= 0.04
    }

    pub fn is_settled_with(&self, cfg: SpringConfig) -> bool {
        (self.value - self.target).abs() <= cfg.epsilon
            && self.velocity.abs() <= cfg.epsilon * 12.0
    }

    /// Advances the spring by `dt` seconds using semi-implicit sub-stepped integration for stability.
    pub fn step(&mut self, dt: f32, cfg: SpringConfig) -> bool {
        if self.is_settled_with(cfg) {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        if dt <= 0.0 {
            return true;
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
        if self.is_settled_with(cfg) {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        true
    }

    /// Exact analytical exponential ease-out (`target - (target - value) * exp(-lambda * dt)`):
    /// instant first-frame response, silky deceleration, zero overshoot, zero reversal lag,
    /// and mathematically identical across 60Hz / 120Hz / 144Hz / 240Hz displays.
    pub fn step_exponential(&mut self, dt: f32, lambda: f32, epsilon: f32) -> bool {
        let diff = self.target - self.value;
        if diff.abs() <= epsilon {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        if dt <= 0.0 {
            return true;
        }
        let rate = lambda.max(0.1);
        let decay = (-dt.clamp(0.0, 0.05) * rate).exp();
        self.value = self.target - diff * decay;
        self.velocity = (self.target - self.value) * rate;
        if (self.target - self.value).abs() <= epsilon {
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
