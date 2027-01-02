//! Animated floating OSD / Toast capsule feedback (drag target, transforms, RAW mode, etc.).

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{AnyElement, IntoElement, MouseButton, ParentElement, Styled, div, px};

use crate::motion::{MotionToken, PresenceAnim};
use crate::theme::{ThemePalette, with_alpha};

pub struct ToastState {
    pub message: String,
    pub action_label: Option<String>,
    pub accent_dot: Option<gpui::Rgba>,
    pub presence: PresenceAnim,
    pub expires_at: Option<Instant>,
}

impl Default for ToastState {
    fn default() -> Self {
        Self {
            message: String::new(),
            action_label: None,
            accent_dot: None,
            presence: PresenceAnim::closed().with_config(MotionToken::Menu.spring_config()),
            expires_at: None,
        }
    }
}

impl ToastState {
    pub fn show(&mut self, msg: impl Into<String>, duration: Duration, accent_dot: Option<gpui::Rgba>) {
        self.message = msg.into();
        self.action_label = None;
        self.accent_dot = accent_dot;
        self.presence.open();
        self.expires_at = Some(Instant::now() + duration);
    }

    pub fn show_with_action(
        &mut self,
        msg: impl Into<String>,
        action_label: impl Into<String>,
        duration: Duration,
        accent_dot: Option<gpui::Rgba>,
    ) {
        self.message = msg.into();
        self.action_label = Some(action_label.into());
        self.accent_dot = accent_dot;
        self.presence.open();
        self.expires_at = Some(Instant::now() + duration);
    }

    pub fn dismiss(&mut self) {
        self.presence.snap(false);
        self.expires_at = None;
        self.action_label = None;
    }

    pub fn tick(&mut self, dt: f32) -> bool {
        if let Some(exp) = self.expires_at
            && Instant::now() >= exp
        {
            self.presence.close();
            self.expires_at = None;
        }
        let animating = self.presence.tick(dt);
        if !self.presence.should_render() {
            self.action_label = None;
        }
        animating
    }

    pub fn render(&self, palette: &ThemePalette) -> Option<impl IntoElement> {
        self.render_with_action(palette, None)
    }

    pub fn render_with_action(
        &self,
        palette: &ThemePalette,
        action_button: Option<AnyElement>,
    ) -> Option<impl IntoElement> {
        if !self.presence.should_render() || self.message.is_empty() {
            return None;
        }
        let p = self.presence.progress();
        let offset_y = (1.0 - p) * 10.0;
        let mut pill = div()
            .id("floating-toast-pill")
            .occlude()
            .max_w(px(520.0))
            .overflow_hidden()
            .px(px(14.0))
            .py(px(7.0))
            .mt(px(offset_y))
            .rounded(px(999.0))
            .bg(with_alpha(palette.surface_elevated, 0.94 * p))
            .border_1()
            .border_color(with_alpha(palette.border, p))
            .shadow_md()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(12.5))
            .text_color(with_alpha(palette.text_primary, p))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        if let Some(dot) = self.accent_dot {
            pill = pill.child(
                div()
                    .flex_shrink_0()
                    .size(px(7.0))
                    .rounded_full()
                    .bg(with_alpha(dot, p)),
            );
        }
        pill = pill.child(div().min_w_0().truncate().child(self.message.clone()));
        if let Some(btn) = action_button {
            pill = pill.child(btn);
        }
        Some(pill)
    }
}
