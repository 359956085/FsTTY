//! Application shortcut matching, independent of the UI and terminal SDK.
use crate::models::{ShortcutBinding, ShortcutSettings};
use std::time::{Duration, Instant};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}
fn matches(binding: &Option<ShortcutBinding>, code: &str, m: Modifiers) -> bool {
    !m.meta
        && binding.as_ref().is_some_and(|b| {
            b.code == code && b.ctrl == m.ctrl && b.alt == m.alt && b.shift == m.shift
        })
}
pub fn key_step(
    settings: &ShortcutSettings,
    code: &str,
    modifiers: Modifiers,
    terminal_focused: bool,
    composing: bool,
) -> Option<i32> {
    if !terminal_focused || composing {
        return None;
    }
    if matches(&settings.terminal_font_increase, code, modifiers) {
        Some(1)
    } else if matches(&settings.terminal_font_decrease, code, modifiers) {
        Some(-1)
    } else {
        None
    }
}
pub struct Wheel {
    unit: f32,
    accumulated: f32,
    previous: Option<(Instant, Modifiers, bool)>,
}
impl Default for Wheel {
    fn default() -> Self {
        Self::new(100.)
    }
}
impl Wheel {
    pub fn new(pixels_per_step: f32) -> Self {
        assert!(pixels_per_step.is_finite() && pixels_per_step > 0.);
        Self {
            unit: pixels_per_step,
            accumulated: 0.,
            previous: None,
        }
    }
    fn reset(&mut self) {
        self.accumulated = 0.;
        self.previous = None;
    }
    /// Slint supplies logical pixels, positive upwards. None passes to normal scrolling;
    /// Some(0) still consumes a partial or cleared Ctrl gesture before mouse encoding.
    pub fn step(
        &mut self,
        settings: &ShortcutSettings,
        delta: f32,
        modifiers: Modifiers,
        enabled: bool,
        now: Instant,
    ) -> Option<i32> {
        if !enabled || !delta.is_finite() || delta == 0. || modifiers.meta {
            self.reset();
            return None;
        }
        let up = delta > 0.;
        let code = if up { "WheelUp" } else { "WheelDown" };
        let direction = key_step(settings, code, modifiers, true, false);
        let Some(direction) = direction else {
            self.reset();
            return modifiers.ctrl.then_some(0);
        };
        if self.previous.is_none_or(|(time, m, old_up)| {
            now.saturating_duration_since(time) > Duration::from_millis(300)
                || m != modifiers
                || old_up != up
        }) {
            self.accumulated = 0.;
        }
        self.previous = Some((now, modifiers, up));
        // Only a bounded number of useful steps exists in the global 8..32 size range.
        self.accumulated += delta.abs().min(32. * self.unit);
        let steps = (self.accumulated / self.unit).trunc() as i32;
        self.accumulated %= self.unit;
        Some(steps * direction)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn ctrl() -> Modifiers {
        Modifiers {
            ctrl: true,
            ..Default::default()
        }
    }
    #[test]
    fn keyboard_rebinding_clearing_focus_and_ime_follow_saved_settings() {
        let mut settings = ShortcutSettings {
            terminal_font_increase: Some(ShortcutBinding {
                code: "Equal".into(),
                ctrl: true,
                alt: false,
                shift: true,
            }),
            ..Default::default()
        };
        let m = Modifiers {
            shift: true,
            ..ctrl()
        };
        assert_eq!(key_step(&settings, "Equal", m, true, false), Some(1));
        assert_eq!(key_step(&settings, "Equal", m, false, false), None);
        assert_eq!(key_step(&settings, "Equal", m, true, true), None);
        assert_eq!(
            key_step(
                &settings,
                "Equal",
                Modifiers { meta: true, ..m },
                true,
                false
            ),
            None
        );
        settings.terminal_font_increase = None;
        assert_eq!(key_step(&settings, "Equal", m, true, false), None);
    }
    #[test]
    fn wheel_accumulates_resets_direction_modifiers_and_gesture_timeout() {
        let settings = ShortcutSettings::default();
        let mut wheel = Wheel::default();
        let now = Instant::now();
        assert_eq!(wheel.step(&settings, 70., ctrl(), true, now), Some(0));
        assert_eq!(wheel.step(&settings, -40., ctrl(), true, now), Some(0));
        assert_eq!(wheel.step(&settings, -60., ctrl(), true, now), Some(-1));
        assert_eq!(wheel.step(&settings, 80., ctrl(), true, now), Some(0));
        assert_eq!(
            wheel.step(
                &settings,
                20.,
                ctrl(),
                true,
                now + Duration::from_millis(301)
            ),
            Some(0)
        );
        assert_eq!(
            wheel.step(
                &settings,
                80.,
                ctrl(),
                true,
                now + Duration::from_millis(302)
            ),
            Some(1)
        );
        assert_eq!(
            wheel.step(
                &settings,
                90.,
                ctrl(),
                true,
                now + Duration::from_millis(303)
            ),
            Some(0)
        );
        assert_eq!(
            wheel.step(
                &settings,
                10.,
                Modifiers {
                    shift: true,
                    ..ctrl()
                },
                true,
                now + Duration::from_millis(304)
            ),
            Some(0)
        );
        assert_eq!(
            wheel.step(
                &settings,
                10.,
                ctrl(),
                true,
                now + Duration::from_millis(305)
            ),
            Some(0)
        );
    }
    #[test]
    fn cleared_ctrl_is_consumed_but_ordinary_wheel_and_nonterminal_input_pass() {
        let settings = ShortcutSettings {
            terminal_font_increase: None,
            ..Default::default()
        };
        let mut wheel = Wheel::default();
        let now = Instant::now();
        assert_eq!(wheel.step(&settings, 100., ctrl(), true, now), Some(0));
        assert_eq!(wheel.step(&settings, -100., ctrl(), true, now), Some(-1));
        assert_eq!(
            wheel.step(&settings, 100., Modifiers::default(), true, now),
            None
        );
        assert_eq!(wheel.step(&settings, 100., ctrl(), false, now), None);
        assert_eq!(
            wheel.step(&settings, f32::INFINITY, ctrl(), true, now),
            None
        );
    }
    #[test]
    fn directions_can_have_independent_bindings_and_extreme_deltas_are_bounded() {
        let settings = ShortcutSettings {
            terminal_font_decrease: Some(ShortcutBinding {
                code: "WheelUp".into(),
                ctrl: false,
                alt: true,
                shift: false,
            }),
            ..Default::default()
        };
        let mut wheel = Wheel::default();
        let now = Instant::now();
        assert_eq!(
            wheel.step(
                &settings,
                100.,
                Modifiers {
                    alt: true,
                    ..Default::default()
                },
                true,
                now
            ),
            Some(-1)
        );
        assert_eq!(wheel.step(&settings, f32::MAX, ctrl(), true, now), Some(32));
    }
    #[test]
    fn native_line_units_keep_one_notch_and_fractional_wheel_input() {
        let mut wheel = Wheel::new(60.);
        let settings = ShortcutSettings::default();
        let now = Instant::now();
        assert_eq!(wheel.step(&settings, 60., ctrl(), true, now), Some(1));
        assert_eq!(wheel.step(&settings, 30., ctrl(), true, now), Some(0));
        assert_eq!(wheel.step(&settings, 30., ctrl(), true, now), Some(1));
        // Ordinary input resets the gesture without losing the adapter's unit.
        assert_eq!(
            wheel.step(&settings, 60., Modifiers::default(), true, now),
            None
        );
        assert_eq!(wheel.step(&settings, -60., ctrl(), true, now), Some(-1));
    }
}
