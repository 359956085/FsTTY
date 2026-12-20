//! M3 observes existing Windows registration; switching the launch entry belongs to M4.
use super::NativeHost;
use fstty_core::{
    models::AppError,
    startup::{Platform, Registration, ResultFuture},
};
impl Platform for NativeHost {
    fn read(&self) -> ResultFuture<'_> {
        let service = self.state.autostart_service.clone();
        Box::pin(async move {
            let enabled = tokio::task::spawn_blocking(move || service.get())
                .await
                .map_err(|_| {
                    AppError::Internal(
                        "Startup read task interrupted / 启动状态读取任务中断".into(),
                    )
                })??;
            Ok(Registration {
                enabled,
                can_change: false,
            })
        })
    }
    fn set(&self, _enabled: bool) -> ResultFuture<'_> {
        // Current preview lacks production startup/single-instance restoration. Never register it.
        Box::pin(async {
            Err(AppError::Validation(
                "Native preview cannot change startup registration / 原生预览暂不支持修改启动登记"
                    .into(),
            ))
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn preview_rejects_registration_before_accessing_system_or_settings() {
        let root =
            std::env::temp_dir().join(format!("fstty-native-startup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let host = NativeHost::from_services(crate::services::RuntimeServices::new(root.clone()));
        let original = host.settings().unwrap();
        for enabled in [false, true] {
            assert!(Platform::set(&host, enabled).await.is_err());
        }
        assert_eq!(host.settings().unwrap().auto_update, original.auto_update);
        assert_eq!(
            host.settings().unwrap().terminal_font_size,
            original.terminal_font_size
        );
        assert!(!root.join("settings.v1.json").exists());
        drop(host);
        std::fs::remove_dir_all(root).unwrap();
    }
}
