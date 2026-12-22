//! The app's own animations, as `app.animation` sets them: how long they
//! take and how they ease, or none at all (Off, or macOS's Reduce Motion).
//!
//! Each one is short and ends: `with_animation` redraws the whole window
//! every frame while it runs, so anything that keeps going wants a timer
//! instead (as the Claude spinner does). Easings stay within 0..=1, which
//! gpui's animation element asserts.

use crate::settings::{AnimationStyle, Settings};
use gpui::{Animation, App};
use std::time::Duration;

/// The app's animations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Unfocused panes dimming, the focused one brightening.
    Focus,
    /// The sidebar sliding in or out.
    Sidebar,
    /// A sidebar group's rows folding away or back.
    Group,
    /// Sidebar rows gliding to where they were moved.
    Glide,
    /// A new pane fading in.
    PaneIn,
    /// A split opening or a pane closing: the divider gliding.
    Split,
    /// The shine across a terminal selection on copy.
    CopyShine,
    /// A pane's notification ring pulsing once when it lights up.
    Pulse,
}

impl Kind {
    /// How long it takes when Snappy, in milliseconds.
    fn ms(self) -> u64 {
        match self {
            Kind::Focus => 120,
            Kind::Sidebar | Kind::Group => 160,
            Kind::PaneIn => 140,
            Kind::Split => 180,
            Kind::Glide => 200,
            Kind::CopyShine => 450,
            Kind::Pulse => 700,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Motion {
    pub duration: Duration,
    pub easing: fn(f32) -> f32,
}

impl Motion {
    pub fn animation(self) -> Animation {
        Animation::new(self.duration).with_easing(self.easing)
    }

    /// The eased progress `elapsed` into it, 1 once it's over.
    pub fn progress(self, elapsed: Duration) -> f32 {
        let t = elapsed.as_secs_f32() / self.duration.as_secs_f32();
        (self.easing)(t.clamp(0., 1.))
    }
}

/// How animation `kind` runs now, or None to change things at once.
pub fn current(kind: Kind, cx: &App) -> Option<Motion> {
    style(cx.global::<Settings>().app.animation, kind, reduce_motion())
}

fn style(style: AnimationStyle, kind: Kind, reduce_motion: bool) -> Option<Motion> {
    let ms = kind.ms();
    match style {
        _ if reduce_motion => None,
        AnimationStyle::Off => None,
        AnimationStyle::Snappy => Some(Motion {
            duration: Duration::from_millis(ms),
            easing: ease_out_cubic,
        }),
        AnimationStyle::Natural => Some(Motion {
            duration: Duration::from_millis(ms * 7 / 4),
            easing: ease_in_out_sine,
        }),
    }
}

/// macOS's Reduce Motion, asked at most once a second: animations start
/// every frame of a drag, and the answer rarely changes.
fn reduce_motion() -> bool {
    use std::sync::Mutex;
    use std::time::Instant;
    static CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match *c {
        Some((at, on)) if at.elapsed() < Duration::from_secs(1) => on,
        _ => {
            let on = abromux_platform::appearance::reduce_motion();
            *c = Some((Instant::now(), on));
            on
        }
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

fn ease_in_out_sine(t: f32) -> f32 {
    (1. - (std::f32::consts::PI * t).cos()) / 2.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easings_stay_in_range() {
        for f in [ease_out_cubic, ease_in_out_sine] {
            assert!(f(0.).abs() < 1e-6);
            assert!((f(1.) - 1.).abs() < 1e-6);
            assert!((0..=100).all(|i| (0. ..=1.).contains(&f(i as f32 / 100.))));
        }
    }

    #[test]
    fn styles() {
        assert!(style(AnimationStyle::Off, Kind::Focus, false).is_none());
        assert!(style(AnimationStyle::Snappy, Kind::Focus, true).is_none());
        let snappy = style(AnimationStyle::Snappy, Kind::Pulse, false).unwrap();
        let natural = style(AnimationStyle::Natural, Kind::Pulse, false).unwrap();
        assert_eq!(snappy.duration, Duration::from_millis(700));
        assert!(natural.duration > snappy.duration);
        assert_eq!(snappy.progress(Duration::from_secs(5)), 1.);
        assert_eq!(snappy.progress(Duration::ZERO), 0.);
    }
}
