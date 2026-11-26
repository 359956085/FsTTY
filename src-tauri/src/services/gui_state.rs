//! Legacy GUI-owned services wrap the same business graph.
use super::{AppUpdateService, RuntimeServices, SettingsService};
use std::path::PathBuf;
#[cfg(feature = "tauri-ui")]
#[derive(Clone)]
pub struct AppState {
    runtime: RuntimeServices,
    pub app_update_service: AppUpdateService,
}
#[cfg(feature = "tauri-ui")]
impl std::ops::Deref for AppState {
    type Target = RuntimeServices;
    fn deref(&self) -> &RuntimeServices {
        &self.runtime
    }
}
#[cfg(feature = "tauri-ui")]
impl std::ops::DerefMut for AppState {
    fn deref_mut(&mut self) -> &mut RuntimeServices {
        &mut self.runtime
    }
}
#[cfg(feature = "tauri-ui")]
impl AppState {
    pub fn from_runtime(runtime: RuntimeServices) -> Self {
        Self {
            runtime,
            app_update_service: AppUpdateService::default(),
        }
    }
    pub fn new(directory: PathBuf) -> Self {
        Self::from_runtime(RuntimeServices::new(directory))
    }
    pub(crate) fn for_stdio(directory: PathBuf, settings: SettingsService) -> Self {
        Self::from_runtime(RuntimeServices::for_stdio(directory, settings))
    }
}
