//! Applies one general-setting field under the shared settings lock; no stale whole snapshot writes.
use super::NativeHost;
use fstty_core::{
    appearance::SaveFuture,
    general_settings::{Change, Store},
    models::AppError,
};
impl Store for NativeHost {
    fn save(&self, change: Change) -> SaveFuture<'_> {
        let settings = self.state.settings_service.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let mut service = settings.lock().map_err(|_| {
                    AppError::Internal("Settings service unavailable / 设置服务不可用".into())
                })?;
                match change {
                    Change::Language(v) => service.set_language(v),
                    Change::LogInputs(v) => service.update_log_settings(v),
                    Change::AutoUpdate(v) => {
                        let current = service.get();
                        service.update(
                            v,
                            current.allow_remote_clipboard_write,
                            current.update_source,
                        )
                    }
                    Change::UpdateSource(v) => {
                        let current = service.get();
                        service.update(current.auto_update, current.allow_remote_clipboard_write, v)
                    }
                    Change::LocalHighlight(v) => service.set_local_terminal_highlight_enabled(v),
                    Change::RemoteClipboard(v) => {
                        let current = service.get();
                        service.update(current.auto_update, v, current.update_source)
                    }
                    Change::Proxy { enabled, address } => {
                        service.set_proxy_settings(enabled, address)
                    }
                }
                .map(|_| ())
            })
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstty_core::{
        appearance::Change as Appearance,
        models::{Language, ThemePreference, UpdateSourcePreference},
        settings_service::SettingsService,
    };
    struct Directory(std::path::PathBuf);
    impl Directory {
        fn new() -> Self {
            let p =
                std::env::temp_dir().join(format!("fstty-native-general-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[tokio::test]
    async fn native_general_field_writes_merge_with_appearance_and_preserve_update_settings() {
        let dir = Directory::new();
        let services = crate::services::RuntimeServices::new(dir.0.clone());
        let host = NativeHost::from_services(services);
        {
            host.state
                .settings_service
                .lock()
                .unwrap()
                .update(false, true, UpdateSourcePreference::Mirror)
                .unwrap();
        }
        let (a, b, c, d) = tokio::join!(
            host.save_appearance(Appearance::Theme(ThemePreference::Mint)),
            host.save_appearance(Appearance::Size(22)),
            Store::save(&host, Change::LogInputs(true)),
            Store::save(
                &host,
                Change::Proxy {
                    enabled: true,
                    address: "http://127.0.0.1:7890".into()
                }
            )
        );
        a.unwrap();
        b.unwrap();
        c.unwrap();
        d.unwrap();
        Store::save(&host, Change::RemoteClipboard(false))
            .await
            .unwrap();
        Store::save(&host, Change::LocalHighlight(false))
            .await
            .unwrap();
        Store::save(&host, Change::Language(Language::EnUs))
            .await
            .unwrap();
        let settings = SettingsService::load(&dir.0).get();
        assert!(settings.record_mcp_tool_inputs);
        assert_eq!(settings.theme, ThemePreference::Mint);
        assert_eq!(settings.terminal_font_size, 22);
        assert!(!settings.auto_update);
        assert_eq!(settings.update_source, UpdateSourcePreference::Mirror);
        assert!(!settings.allow_remote_clipboard_write);
        assert!(!settings.local_terminal_highlight_enabled);
        assert!(settings.proxy_enabled);
        assert_eq!(settings.proxy_address, "http://127.0.0.1:7890");
        assert_eq!(settings.language, Language::EnUs);
    }
    #[tokio::test]
    async fn native_general_save_failure_keeps_memory_and_primary_then_retry_persists() {
        let dir = Directory::new();
        let host = NativeHost::from_services(crate::services::RuntimeServices::new(dir.0.clone()));
        Store::save(&host, Change::Language(Language::ZhCn))
            .await
            .unwrap();
        let before = std::fs::read(dir.0.join("settings.v1.json")).unwrap();
        let blocked = dir.0.join("settings.v1.json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        assert!(Store::save(&host, Change::Language(Language::EnUs))
            .await
            .is_err());
        assert_eq!(host.settings().unwrap().language, Language::ZhCn);
        assert_eq!(
            std::fs::read(dir.0.join("settings.v1.json")).unwrap(),
            before
        );
        std::fs::remove_dir(&blocked).unwrap();
        Store::save(&host, Change::Language(Language::EnUs))
            .await
            .unwrap();
        assert_eq!(SettingsService::load(&dir.0).get().language, Language::EnUs);
    }
    #[tokio::test]
    async fn log_opt_in_failure_preserves_disk_and_memory_and_retry_is_durable() {
        let dir = Directory::new();
        let host = NativeHost::from_services(crate::services::RuntimeServices::new(dir.0.clone()));
        Store::save(&host, Change::LogInputs(false)).await.unwrap();
        let before = std::fs::read(dir.0.join("settings.v1.json")).unwrap();
        let blocked = dir.0.join("settings.v1.json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        assert!(Store::save(&host, Change::LogInputs(true)).await.is_err());
        assert!(!host.settings().unwrap().record_mcp_tool_inputs);
        assert_eq!(
            std::fs::read(dir.0.join("settings.v1.json")).unwrap(),
            before
        );
        std::fs::remove_dir(blocked).unwrap();
        Store::save(&host, Change::LogInputs(true)).await.unwrap();
        assert!(SettingsService::load(&dir.0).get().record_mcp_tool_inputs);
        Store::save(&host, Change::LogInputs(false)).await.unwrap();
        assert!(!SettingsService::load(&dir.0).get().record_mcp_tool_inputs);
    }
    #[tokio::test]
    async fn update_preferences_merge_with_clipboard_appearance_and_ignored_version() {
        let dir = Directory::new();
        let host = NativeHost::from_services(crate::services::RuntimeServices::new(dir.0.clone()));
        host.state
            .settings_service
            .lock()
            .unwrap()
            .set_ignored_update_version("2.2.0".into())
            .unwrap();
        let (a, b, c, d) = tokio::join!(
            Store::save(&host, Change::AutoUpdate(false)),
            Store::save(&host, Change::UpdateSource(UpdateSourcePreference::Mirror)),
            Store::save(&host, Change::RemoteClipboard(false)),
            host.save_appearance(Appearance::Size(24))
        );
        a.unwrap();
        b.unwrap();
        c.unwrap();
        d.unwrap();
        let saved = SettingsService::load(&dir.0).get();
        assert!(!saved.auto_update);
        assert!(!saved.allow_remote_clipboard_write);
        assert_eq!(saved.update_source, UpdateSourcePreference::Mirror);
        assert_eq!(saved.terminal_font_size, 24);
        assert_eq!(saved.ignored_update_version.as_deref(), Some("2.2.0"));
    }
    #[tokio::test]
    async fn update_source_failure_keeps_disk_and_confirmed_choice_then_retries() {
        let dir = Directory::new();
        let host = NativeHost::from_services(crate::services::RuntimeServices::new(dir.0.clone()));
        Store::save(&host, Change::UpdateSource(UpdateSourcePreference::Auto))
            .await
            .unwrap();
        let before = std::fs::read(dir.0.join("settings.v1.json")).unwrap();
        let blocked = dir.0.join("settings.v1.json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        assert!(
            Store::save(&host, Change::UpdateSource(UpdateSourcePreference::GitHub))
                .await
                .is_err()
        );
        assert_eq!(
            host.settings().unwrap().update_source,
            UpdateSourcePreference::Auto
        );
        assert_eq!(
            std::fs::read(dir.0.join("settings.v1.json")).unwrap(),
            before
        );
        std::fs::remove_dir(blocked).unwrap();
        Store::save(&host, Change::UpdateSource(UpdateSourcePreference::GitHub))
            .await
            .unwrap();
        assert_eq!(
            SettingsService::load(&dir.0).get().update_source,
            UpdateSourcePreference::GitHub
        );
    }
}
