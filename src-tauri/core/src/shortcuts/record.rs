use super::Action;
#[cfg(test)]
use super::FontAction;
use crate::{
    font_input::{Modifiers, Wheel},
    models::{AppError, ShortcutBinding, ShortcutSettings},
};
use std::time::Instant;
#[derive(Debug, PartialEq, Eq)]
pub enum Recorded {
    Pending,
    Cancelled,
    Binding(ShortcutBinding),
}
pub struct Recorder {
    action: Option<Action>,
    wheel: Wheel,
    unit: f32,
}
impl Recorder {
    pub fn new(unit: f32) -> Self {
        Self {
            action: None,
            wheel: Wheel::new(unit),
            unit,
        }
    }
    pub fn action(&self) -> Option<Action> {
        self.action
    }
    pub fn start(&mut self, action: impl Into<Action>) {
        self.action = Some(action.into());
        self.wheel = Wheel::new(self.unit);
    }
    pub fn cancel(&mut self) {
        self.action = None;
        self.wheel = Wheel::new(self.unit);
    }
    pub fn key(
        &mut self,
        code: &str,
        m: Modifiers,
        repeat: bool,
        composing: bool,
    ) -> Result<Recorded, AppError> {
        if self.action.is_none() || repeat || composing {
            return Ok(Recorded::Pending);
        }
        if code == "Escape" {
            self.cancel();
            return Ok(Recorded::Cancelled);
        }
        if matches!(
            code,
            "ControlLeft"
                | "ControlRight"
                | "AltLeft"
                | "AltRight"
                | "ShiftLeft"
                | "ShiftRight"
                | "MetaLeft"
                | "MetaRight"
        ) {
            return Ok(Recorded::Pending);
        }
        binding(code, m).map(Recorded::Binding)
    }
    pub fn wheel(&mut self, delta: f32, m: Modifiers, now: Instant) -> Result<Recorded, AppError> {
        if self.action.is_none() || !delta.is_finite() || delta == 0. {
            return Ok(Recorded::Pending);
        }
        if self.action.is_some_and(|a| !a.font()) {
            return Err(AppError::Validation("滚轮仅可用于终端字号快捷键".into()));
        }
        let binding = match binding(if delta > 0. { "WheelUp" } else { "WheelDown" }, m) {
            Ok(binding) => binding,
            Err(error) => {
                self.wheel = Wheel::new(self.unit);
                return Err(error);
            }
        };
        let settings = ShortcutSettings {
            terminal_font_increase: Some(binding.clone()),
            terminal_font_decrease: None,
            ..Default::default()
        };
        if self
            .wheel
            .step(&settings, delta, m, true, now)
            .is_some_and(|n| n != 0)
        {
            Ok(Recorded::Binding(binding))
        } else {
            Ok(Recorded::Pending)
        }
    }
}
fn binding(code: &str, m: Modifiers) -> Result<ShortcutBinding, AppError> {
    if m.meta || (!m.ctrl && !m.alt) {
        return Err(AppError::Validation(
            "快捷键必须包含 Ctrl 或 Alt，且不能包含 Windows 键".into(),
        ));
    }
    Ok(ShortcutBinding {
        code: code.into(),
        ctrl: m.ctrl,
        alt: m.alt,
        shift: m.shift,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recording_ignores_composition_repeat_and_modifiers_and_escape_cancels() {
        let mut r = Recorder::new(60.);
        r.start(FontAction::Increase);
        let m = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(r.key("Equal", m, false, true).unwrap(), Recorded::Pending);
        assert_eq!(r.key("Equal", m, true, false).unwrap(), Recorded::Pending);
        assert_eq!(
            r.key("ControlLeft", m, false, false).unwrap(),
            Recorded::Pending
        );
        assert!(matches!(
            r.key("Equal", m, false, false).unwrap(),
            Recorded::Binding(_)
        ));
        assert_eq!(
            r.key("Escape", Modifiers::default(), false, false).unwrap(),
            Recorded::Cancelled
        );
        assert!(r.action().is_none());
    }
    #[test]
    fn wheel_recording_uses_fractional_steps_and_resets_on_cancel() {
        let mut r = Recorder::new(60.);
        r.start(FontAction::Decrease);
        let m = Modifiers {
            alt: true,
            ..Default::default()
        };
        let now = Instant::now();
        assert_eq!(r.wheel(30., m, now).unwrap(), Recorded::Pending);
        assert!(matches!(r.wheel(30.,m,now).unwrap(),Recorded::Binding(b) if b.code=="WheelUp"));
        r.cancel();
        r.start(FontAction::Increase);
        assert_eq!(r.wheel(30., m, now).unwrap(), Recorded::Pending);
        assert!(r.wheel(30., Modifiers::default(), now).is_err());
    }
}

#[cfg(test)]
mod application_record_tests {
    use super::*;
    #[test]
    fn non_font_actions_reject_wheel_but_record_keyboard() {
        let mut r = Recorder::new(60.);
        r.start(Action::Copy);
        let m = Modifiers {
            ctrl: true,
            alt: true,
            ..Default::default()
        };
        assert!(r.wheel(60., m, Instant::now()).is_err());
        assert_eq!(r.action(), Some(Action::Copy));
        assert!(matches!(
            r.key("KeyJ", m, false, false).unwrap(),
            Recorded::Binding(_)
        ));
    }
}
