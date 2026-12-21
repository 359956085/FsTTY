//! Only the installed desktop may change Windows logon registration.
use super::NativeHost;
use fstty_core::{
    models::AppError,
    startup::{Platform, Registration, ResultFuture},
};
use std::path::{Path, PathBuf};

/// Issued only for an executable authorized by the protected installation record.
/// An explicit acceptance directory never confers this capability.
#[derive(Clone)]
pub struct InstalledDesktop {
    data: PathBuf,
    #[cfg(windows)]
    record: std::sync::Arc<fstty_broker::installation::Installation>,
}

impl InstalledDesktop {
    #[cfg(windows)]
    pub(super) fn directory(&self) -> &Path {
        &self.record.directory
    }

    #[cfg(windows)]
    pub fn current() -> Result<Option<Self>, String> {
        let exe = std::env::current_exe().map_err(|_| "无法定位当前程序")?;
        if !exe
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("fstty.exe"))
        {
            return Ok(None);
        }
        let Some(record) = fstty_broker::installation::check_desktop(&exe)? else {
            return Ok(None);
        };
        verify_image(&exe, &record.sha256)?;
        Ok(Some(Self {
            data: crate::app_paths::desktop_data_directory()?,
            record: std::sync::Arc::new(record),
        }))
    }

    #[cfg(not(windows))]
    pub fn current() -> Result<Option<Self>, String> {
        Ok(None)
    }

    pub fn data_directory(&self) -> &Path {
        &self.data
    }

    /// Called only after obtaining the single-instance handle.
    pub fn open_host(self) -> Result<NativeHost, String> {
        #[cfg(windows)]
        self.recheck(false)?;
        if crate::app_paths::desktop_data_directory()? != self.data {
            return Err("FsTTY 数据目录已改变，请重新启动".into());
        }
        let paths = crate::app_paths::prepare_app_paths()?;
        let mut host = NativeHost::new(paths.app_data_dir).map_err(|e| e.to_string())?;
        for warning in paths.migration_warnings {
            log::warn!("{warning}");
        }
        host.installed = Some(self);
        Ok(host)
    }

    #[cfg(windows)]
    pub(crate) fn recheck(
        &self,
        writing: bool,
    ) -> Result<&fstty_broker::installation::Installation, String> {
        let exe = std::env::current_exe().map_err(|_| "无法定位当前程序")?;
        let current = fstty_broker::installation::check_desktop(&exe)?;
        if current.as_ref() != Some(self.record.as_ref()) {
            return Err(
                "Installation changed. Restart FsTTY / 安装记录已改变，请重启 FsTTY".into(),
            );
        }
        if writing {
            verify_image(&exe, &self.record.sha256)?;
        }
        Ok(&self.record)
    }
}

#[cfg(any(windows, test))]
fn verify_image(path: &Path, expected: &str) -> Result<(), String> {
    if !crate::mcp_runtime::sha256_file(path)
        .map_err(|_| "Cannot verify FsTTY / 无法校验 FsTTY 程序")?
        .eq_ignore_ascii_case(expected)
    {
        return Err("Installed executable mismatch / 程序与安装记录不符，请重新安装修复".into());
    }
    Ok(())
}

impl NativeHost {
    fn startup_registration(&self, change: Option<bool>) -> ResultFuture<'_> {
        let service = self.state.autostart_service.clone();
        let installed = self.installed.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                #[cfg(windows)]
                if let Some(desktop) = installed {
                    return service.installed_registration(&desktop, change);
                }
                #[cfg(not(windows))]
                let _ = installed;
                if change.is_some() {
                    return Err(AppError::Validation(
                        "Startup registration is read-only / 当前启动登记只读".into(),
                    ));
                }
                Ok(Registration {
                    enabled: service.get()?,
                    can_change: false,
                })
            })
            .await
            .map_err(|_| AppError::Internal("Startup task interrupted / 启动设置任务中断".into()))?
        })
    }
}

impl Platform for NativeHost {
    fn read(&self) -> ResultFuture<'_> {
        self.startup_registration(None)
    }

    fn set(&self, enabled: bool) -> ResultFuture<'_> {
        self.startup_registration(Some(enabled))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_image_must_match_the_protected_record() {
        let image = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::write(&image, b"fixture").unwrap();
        let digest = crate::mcp_runtime::sha256_file(&image).unwrap();
        verify_image(&image, &digest).unwrap();
        std::fs::write(&image, b"replaced").unwrap();
        assert!(verify_image(&image, &digest).is_err());
        std::fs::remove_file(&image).unwrap();
        assert!(verify_image(&image, &digest).is_err());
    }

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
