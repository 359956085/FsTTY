//! Installed desktop only. No profile, client or registry writes from acceptance copies.
use super::NativeHost;
use crate::installation::InstallationStatus;

impl NativeHost {
    pub fn installation_directory(&self) -> Option<String> {
        #[cfg(windows)]
        if let Some(desktop) = &self.installed {
            return Some(desktop.directory().display().to_string());
        }
        None
    }

    pub async fn repair_installation(&self, force: bool) -> Result<InstallationStatus, String> {
        #[cfg(windows)]
        if let Some(desktop) = self.installed.clone() {
            // Serialize with MCP inspection, setup and configuration writes. Move the guard
            // into the worker so even a dropped waiter cannot allow concurrent writes.
            let guard = self.state.mcp_configuration_lock.clone().lock_owned().await;
            let startup = self.state.autostart_service.clone();
            return tokio::task::spawn_blocking(move || {
                let _guard = guard;
                let record = desktop.recheck(false)?;
                if fstty_broker::windows::current_identity()?.elevated {
                    return Err(
                        "Open FsTTY as a standard user / 请以普通权限打开 FsTTY 修复安装入口"
                            .into(),
                    );
                }
                let status = repair(
                    desktop.data_directory(),
                    record,
                    force,
                    || desktop.recheck(false).map(|_| ()),
                    || crate::installation::repair_native_entries(record, &startup),
                    || fstty_broker::installation::cleanup_user_registration(record),
                )?;
                for issue in &status.issues {
                    log::warn!("安装入口修复：{issue}");
                }
                Ok(status)
            })
            .await
            .map_err(|error| error.to_string())?;
        }
        let _ = force;
        Err("Repair requires the installed desktop / 仅已安装的桌面版可以修复入口".into())
    }
}

#[cfg(windows)]
fn repair(
    data: &std::path::Path,
    record: &fstty_broker::installation::Installation,
    force: bool,
    recheck: impl Fn() -> Result<(), String>,
    entries: impl FnOnce() -> Vec<String>,
    cleanup: impl FnOnce() -> Result<(), String>,
) -> Result<InstallationStatus, String> {
    // A completed migration does not imply that the STDIO launcher still exists.
    let changed = crate::mcp_runtime::prepare_installed(
        data,
        &record.directory.join("fstty.exe"),
        &record.sha256,
    )?;
    let mut status = InstallationStatus {
        directory: Some(record.directory.display().to_string()),
        restart_agent: changed,
        ..Default::default()
    };
    recheck()?;
    let marker = data.join("installation-generation");
    if !force && std::fs::read_to_string(&marker).is_ok_and(|value| value == record.generation) {
        return Ok(status);
    }
    status.issues = entries();
    if status.issues.is_empty() {
        recheck()?;
        cleanup()?;
        recheck()?;
        crate::mcp_runtime::atomic_write_if_changed(&marker, record.generation.as_bytes())?;
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn migration_keeps_old_registration_until_success_and_checks_runtime_on_every_start() {
        use crate::mcp_runtime;
        use std::{cell::Cell, fs};
        let data = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let directory = data.join("安装 目录");
        fs::create_dir_all(&directory).unwrap();
        let exe = directory.join("fstty.exe");
        fs::write(&exe, b"desktop fixture").unwrap();
        let mut record = fstty_broker::installation::Installation {
            schema: 1,
            directory,
            version: env!("CARGO_PKG_VERSION").into(),
            sha256: mcp_runtime::sha256_file(&exe).unwrap(),
            generation: uuid::Uuid::new_v4().to_string(),
            files: vec!["fstty.exe".into()],
            previous_directories: vec![],
        };
        let marker = data.join("installation-generation");
        fs::write(&marker, "old").unwrap();
        let ok = || Ok(());
        let skip = || panic!("must not touch user entries");
        let no_cleanup = || panic!("must not clean up registration");
        let failed = repair(
            &data,
            &record,
            false,
            ok,
            || vec!["shortcut busy".into()],
            no_cleanup,
        )
        .unwrap();
        assert!(failed.restart_agent && !failed.issues.is_empty());
        assert_eq!(fs::read_to_string(&marker).unwrap(), "old");
        let checks = Cell::new(0);
        let changed = || {
            checks.set(checks.get() + 1);
            if checks.get() > 1 {
                Err("generation changed".into())
            } else {
                Ok(())
            }
        };
        assert!(repair(&data, &record, false, changed, Vec::new, no_cleanup).is_err());
        assert!(repair(&data, &record, false, ok, Vec::new, || Err(
            "registry busy".into()
        ))
        .is_err());
        assert_eq!(fs::read_to_string(&marker).unwrap(), "old");
        let status = repair(&data, &record, false, ok, Vec::new, ok).unwrap();
        assert!(!status.restart_agent && status.issues.is_empty());
        assert_eq!(fs::read_to_string(&marker).unwrap(), record.generation);
        fs::remove_file(data.join("mcp-runtime/fstty-mcp.cmd")).unwrap();
        repair(&data, &record, false, ok, skip, no_cleanup).unwrap();
        assert!(mcp_runtime::prepared_launch(&data, Some(&record.sha256)).is_ok());
        let forced = repair(
            &data,
            &record,
            true,
            ok,
            || vec!["forced".into()],
            no_cleanup,
        )
        .unwrap();
        assert_eq!(forced.issues, ["forced"]);
        record.generation = uuid::Uuid::new_v4().to_string();
        fs::write(&exe, b"replaced").unwrap();
        assert!(repair(&data, &record, false, ok, skip, no_cleanup).is_err());
        assert_ne!(fs::read_to_string(&marker).unwrap(), record.generation);
        fs::remove_dir_all(data).unwrap();
    }

    #[tokio::test]
    async fn preview_never_prepares_a_runtime_or_repairs_user_entries() {
        let data = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let host = NativeHost::from_services(crate::services::RuntimeServices::new(data.clone()));
        assert!(host.installation_directory().is_none());
        for force in [false, true] {
            assert!(host.repair_installation(force).await.is_err());
        }
        assert!(!data.join("installation-generation").exists());
        assert!(!data.join("mcp-runtime").exists());
        drop(host);
        if data.exists() {
            std::fs::remove_dir_all(data).unwrap();
        }
    }
}
