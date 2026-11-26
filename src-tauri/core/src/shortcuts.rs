//! Shortcut editing and committed-state publication. Views never own persistence.
use crate::{
    appearance::SaveFuture,
    models::{AppError, ShortcutBinding, ShortcutSettings},
    settings_service::validate_shortcut_settings,
};
use std::sync::Arc;
mod actions;
mod record;
pub use actions::{adjacent, reset_all, route, Action};
pub use record::{Recorded, Recorder};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontAction {
    Increase,
    Decrease,
}
impl FontAction {
    pub fn binding(self, settings: &ShortcutSettings) -> &Option<ShortcutBinding> {
        match self {
            Self::Increase => &settings.terminal_font_increase,
            Self::Decrease => &settings.terminal_font_decrease,
        }
    }
    pub fn edit(
        self,
        settings: &ShortcutSettings,
        binding: Option<ShortcutBinding>,
    ) -> Result<ShortcutSettings, AppError> {
        let mut next = settings.clone();
        match self {
            Self::Increase => next.terminal_font_increase = binding,
            Self::Decrease => next.terminal_font_decrease = binding,
        }
        validate_shortcut_settings(&next)?;
        Ok(next)
    }
    pub fn reset(self, settings: &ShortcutSettings) -> Result<ShortcutSettings, AppError> {
        self.edit(settings, self.binding(&ShortcutSettings::default()).clone())
    }
}
pub fn reset_fonts(settings: &ShortcutSettings) -> Result<ShortcutSettings, AppError> {
    let defaults = ShortcutSettings::default();
    let next = ShortcutSettings {
        terminal_font_increase: defaults.terminal_font_increase,
        terminal_font_decrease: defaults.terminal_font_decrease,
        ..settings.clone()
    };
    validate_shortcut_settings(&next)?;
    Ok(next)
}
pub fn format(binding: &Option<ShortcutBinding>, english: bool) -> String {
    let Some(binding) = binding else {
        return if english { "Not set" } else { "未设置" }.into();
    };
    let mut parts = Vec::new();
    if binding.ctrl {
        parts.push("Ctrl");
    }
    if binding.alt {
        parts.push("Alt");
    }
    if binding.shift {
        parts.push("Shift");
    }
    let key = match binding.code.as_str() {
        "WheelUp" => {
            if english {
                "Wheel Up"
            } else {
                "滚轮向上"
            }
        }
        "WheelDown" => {
            if english {
                "Wheel Down"
            } else {
                "滚轮向下"
            }
        }
        "Equal" => "=",
        "Minus" => "-",
        "BracketLeft" => "[",
        "BracketRight" => "]",
        "Backslash" => "\\",
        "Semicolon" => ";",
        "Quote" => "'",
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        "Backquote" => "`",
        "Space" => {
            if english {
                "Space"
            } else {
                "空格"
            }
        }
        code => code
            .strip_prefix("Key")
            .or_else(|| code.strip_prefix("Digit"))
            .unwrap_or(code),
    };
    parts.push(key);
    parts.join("+")
}
pub trait ShortcutStore: Send + Sync + 'static {
    fn save(&self, value: ShortcutSettings) -> SaveFuture<'_>;
}
pub type Status = crate::committed::Status<ShortcutSettings>;
struct StoreAdapter(Arc<dyn ShortcutStore>);
impl crate::committed::Store<ShortcutSettings> for StoreAdapter {
    fn save(&self, value: ShortcutSettings) -> SaveFuture<'_> {
        self.0.save(value)
    }
}
#[derive(Clone)]
pub struct Controller(crate::committed::Controller<ShortcutSettings>);
impl Controller {
    pub fn new(
        value: ShortcutSettings,
        store: Arc<dyn ShortcutStore>,
        executor: tokio::runtime::Handle,
    ) -> Self {
        Self(crate::committed::Controller::new(
            value,
            Arc::new(StoreAdapter(store)),
            executor,
        ))
    }
    pub fn status(&self) -> Status {
        self.0.status()
    }
    pub fn save(&self, next: ShortcutSettings) -> Result<(), AppError> {
        validate_shortcut_settings(&next)?;
        self.0.save(next)
    }
    pub async fn wait(&self) -> Result<(), AppError> {
        self.0.wait().await
    }
    pub async fn shutdown(&self) -> Result<(), AppError> {
        self.0.shutdown().await
    }
}
#[cfg(test)]
mod tests;
