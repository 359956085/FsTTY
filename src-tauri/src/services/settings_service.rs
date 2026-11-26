//! Desktop adapter. Persistence and validation live in the UI-independent core.
use crate::models::{AppError, ThemePreference};
use fstty_core::settings_service::{SettingsService as CoreSettingsService, ThemeObserver};
use std::{
    ops::{Deref, DerefMut},
    path::Path,
    sync::Arc,
};

struct DesktopThemeObserver;
impl ThemeObserver for DesktopThemeObserver {
    fn theme_changed(&self, theme: ThemePreference) {
        #[cfg(all(windows, not(test)))]
        super::broker_service::set_approval_theme(theme);
        #[cfg(not(all(windows, not(test))))]
        let _ = theme;
    }
}
pub struct SettingsService(CoreSettingsService);
impl SettingsService {
    pub fn load(directory: &Path) -> Self {
        Self(CoreSettingsService::load_with_theme_observer(
            directory,
            Arc::new(DesktopThemeObserver),
        ))
    }
    pub(crate) fn load_for_stdio(directory: &Path) -> Result<Self, AppError> {
        CoreSettingsService::load_for_stdio(directory).map(Self)
    }
}
impl Deref for SettingsService {
    type Target = CoreSettingsService;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl DerefMut for SettingsService {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
