//! How things move. All of it stays still when the system asks for less motion.

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{Animation, AnimationElement, AnimationExt, App, Div, ElementId, Stateful, Window};
use oriel_theme::{CubicBezier, MOTION, Px};

use crate::u;

/// The vault opens.
pub const OPEN: Duration = Duration::from_millis(560);
pub const CLOSE: Duration = Duration::from_millis(320);

fn eased(curve: CubicBezier) -> impl Fn(f32) -> f32 {
    move |x| {
        let at = |a: f32, b: f32, t: f32| {
            let left = 1.0 - t;
            3.0 * left * left * t * a + 3.0 * left * t * t * b + t * t * t
        };
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..16 {
            let middle = f32::midpoint(low, high);
            if at(curve.x1, curve.x2, middle) < x {
                low = middle;
            } else {
                high = middle;
            }
        }
        // It has to end exactly, because what stays depends on it.
        if x >= 1.0 {
            1.0
        } else {
            at(curve.y1, curve.y2, f32::midpoint(low, high))
        }
    }
}

/// The longest step of a [`Film`].
const STEP: Duration = Duration::from_millis(34);

/// Something large that moves once. A slow frame makes it longer instead of skipping a part, because
/// the first frame of a screen is often the slowest one.
pub struct Film {
    length: Duration,
    passed: Duration,
    seen_at: Option<Instant>,
}

impl Film {
    #[must_use]
    pub const fn new(length: Duration) -> Self {
        Self {
            length,
            passed: Duration::ZERO,
            seen_at: None,
        }
    }

    /// Where it is now, from 0 to 1. To be called once for every frame.
    pub fn next(&mut self, window: &Window, cx: &App) -> f32 {
        let now = Instant::now();
        if let Some(seen_at) = self.seen_at.replace(now) {
            self.passed += now.duration_since(seen_at).min(STEP);
        }
        if self.passed >= self.length || cx.reduce_motion() {
            self.passed = self.length;
            return 1.0;
        }
        window.request_animation_frame();
        eased(MOTION.easing_standard)(self.passed.div_duration_f32(self.length))
    }
}

/// For what was not there before.
#[must_use]
pub fn entering() -> Animation {
    Animation::new(MOTION.duration_move).with_easing(eased(MOTION.easing_enter))
}

/// How far `x` is between `from` and `to`, from 0 to 1.
#[must_use]
pub fn part(x: f32, from: f32, to: f32) -> f32 {
    ((x - from) / (to - from)).clamp(0.0, 1.0)
}

pub trait Moves: Sized {
    /// Fades in and rises by `from`. Happens again when `id` changes.
    fn enters(self, id: impl Into<ElementId>, from: Px) -> AnimationElement<Self>;
}

impl<T: Styled + IntoElement + 'static> Moves for T {
    fn enters(self, id: impl Into<ElementId>, from: Px) -> AnimationElement<Self> {
        self.with_animation(id, entering(), move |this, at| {
            this.relative()
                .top(u(Px(from.0 * (1.0 - at))))
                .opacity(at.max(0.01))
        })
    }
}

/// Shakes when `times` changes, as somebody does who says no. Still at zero.
#[must_use]
pub fn shaken(it: Stateful<Div>, times: usize) -> gpui::AnyElement {
    if times == 0 {
        return it.into_any_element();
    }
    let shake = Animation::new(Duration::from_millis(360));
    it.with_animation(("shake", times), shake, |this, at| {
        let swing = (at * std::f32::consts::TAU * 2.5).sin() * (1.0 - at) * 10.0;
        this.relative().left(u(Px(swing)))
    })
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begins_and_ends_where_it_should() {
        let ease = eased(MOTION.easing_standard);
        assert!(ease(0.0).abs() < 0.001);
        assert!((ease(1.0) - 1.0).abs() < f32::EPSILON);
        assert!((0..100).all(|it| {
            let x = |it: u8| f32::from(it) / 100.0;
            ease(x(it)) <= ease(x(it + 1))
        }));
    }
}
