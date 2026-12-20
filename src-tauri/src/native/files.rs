//! Native GUI-only adapters. Existing SFTP workers retain scan, conflict and cleanup ownership.
use super::NativeHost;
use crate::models::{
    AppError, LocalUploadDirectory, LocalUploadLocation, LocalUploadLocations,
    StartTransferJobRequest, TransferConflictDecision, TransferJobEvent, TransferJobSummary,
};
use fstty_core::{
    remote_browser::Target,
    upload_picker::{FutureResult, Store},
};
use tokio::sync::watch;
fn locations() -> LocalUploadLocations {
    let mut locations = Vec::new();
    #[cfg(windows)]
    unsafe {
        use windows::Win32::{System::Com::CoTaskMemFree, UI::Shell::*};
        for (label, id) in [
            ("home", FOLDERID_Profile),
            ("desktop", FOLDERID_Desktop),
            ("downloads", FOLDERID_Downloads),
            ("documents", FOLDERID_Documents),
        ] {
            if let Ok(value) = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None) {
                let path = value.to_string();
                CoTaskMemFree(Some(value.0.cast()));
                if let Ok(path) = path {
                    locations.push(LocalUploadLocation {
                        label: label.into(),
                        path,
                    });
                }
            }
        }
        let mask = windows_sys::Win32::Storage::FileSystem::GetLogicalDrives();
        for i in 0..26 {
            if mask & (1 << i) != 0 {
                let path = format!("{}:\\", (b'A' + i) as char);
                locations.push(LocalUploadLocation {
                    label: path.clone(),
                    path,
                });
            }
        }
    }
    #[cfg(not(windows))]
    if let Ok(path) = std::env::var("HOME") {
        locations.push(LocalUploadLocation {
            label: "home".into(),
            path,
        });
    }
    let initial_path = crate::services::local_files::last_directory()
        .or_else(|| locations.first().map(|p| p.path.clone()));
    LocalUploadLocations {
        locations,
        initial_path,
    }
}
impl Store for NativeHost {
    fn locations(&self) -> FutureResult<'_, LocalUploadLocations> {
        Box::pin(async {
            tokio::task::spawn_blocking(locations)
                .await
                .map_err(|e| AppError::Internal(e.to_string()))
        })
    }
    fn list(&self, path: String) -> FutureResult<'_, LocalUploadDirectory> {
        Box::pin(async move { crate::services::local_files::list_directory(&path).await })
    }
}
impl fstty_core::file_tasks::Store for NativeHost {
    fn start(
        &self,
        target: Target,
        operation: fstty_core::file_tasks::Operation,
    ) -> FutureResult<'_, watch::Receiver<TransferJobSummary>> {
        Box::pin(async move {
            let request = match operation {
                fstty_core::file_tasks::Operation::Permissions {
                    paths,
                    recursive,
                    file_patch,
                    directory_patch,
                } => StartTransferJobRequest::Permissions {
                    runtime_id: target.tab.to_string(),
                    connection_id: target.connection,
                    paths,
                    recursive,
                    file_patch,
                    directory_patch,
                },
                fstty_core::file_tasks::Operation::Upload { directory, paths } => {
                    StartTransferJobRequest::UploadBatch {
                        runtime_id: target.tab.to_string(),
                        connection_id: target.connection,
                        local_paths: paths,
                        remote_directory: directory,
                    }
                }
                fstty_core::file_tasks::Operation::Download {
                    remote_path,
                    local_path,
                } => StartTransferJobRequest::Download {
                    runtime_id: target.tab.to_string(),
                    connection_id: target.connection,
                    remote_path,
                    local_path,
                },
                fstty_core::file_tasks::Operation::DownloadBatch {
                    remote_paths,
                    local_directory,
                } => StartTransferJobRequest::DownloadBatch {
                    runtime_id: target.tab.to_string(),
                    connection_id: target.connection,
                    remote_paths,
                    local_directory,
                },
            };

            let manager = self.state.connection_manager.clone();
            let service = manager.transfer_jobs();
            let initial = service
                .start_localized(manager.clone(), request, self.settings()?.language)
                .await?;
            let id = initial.job_id.clone();
            let (tx, rx) = watch::channel(initial);
            let sink = crate::event_sink::EventSink::new(move |event| {
                let TransferJobEvent::Updated { job } = event;
                tx.send(job)
                    .map_err(|_| "native file job observer closed".into())
            });
            if let Err(e) = service.attach(&id, sink).await {
                service.cancel(&manager, &id).await;
                return Err(e);
            }
            Ok(rx)
        })
    }
    fn acknowledge(&self, job: String) -> FutureResult<'_, ()> {
        Box::pin(async move {
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                self.state
                    .connection_manager
                    .transfer_jobs()
                    .acknowledge(&job),
            )
            .await
            .map_err(|_| {
                AppError::Busy("File job cleanup not yet confirmed / 文件任务清理尚未完成".into())
            })
            .and_then(|v| v);
            if let Err(e) = &result {
                log::warn!("native file job {job} cleanup unconfirmed: {e}");
            }
            result
        })
    }
    fn control(
        &self,
        job: String,
        decision: Option<(String, TransferConflictDecision)>,
    ) -> FutureResult<'_, ()> {
        Box::pin(async move {
            let manager = &self.state.connection_manager;
            let service = manager.transfer_jobs();
            if let Some((conflict, d)) = decision {
                service
                    .resolve_observed_conflict(&job, Some(&conflict), d)
                    .await
            } else if service.cancel(manager, &job).await {
                Ok(())
            } else {
                Err(AppError::NotFound(
                    "Transfer job no longer exists / 传输任务已不存在".into(),
                ))
            }
        })
    }
}

impl fstty_core::permission_editor::Store for NativeHost {
    fn read(
        &self,
        target: Target,
        paths: Vec<String>,
    ) -> FutureResult<'_, Vec<crate::models::RemotePermissionEntry>> {
        Box::pin(async move {
            if paths.is_empty() || paths.len() > 256 {
                return Err(AppError::Validation(
                    "Invalid permission query / 权限查询无效".into(),
                ));
            }
            let mut entries = Vec::with_capacity(paths.len());
            for path in paths {
                entries.push(
                    self.state
                        .connection_manager
                        .file_details(&target.connection, &path)
                        .await?,
                );
            }
            Ok(entries)
        })
    }
}

impl fstty_core::file_edit::Store for NativeHost {
    fn delete(
        &self,
        target: Target,
        path: String,
        cancel: watch::Receiver<bool>,
    ) -> FutureResult<'_, fstty_core::file_edit::DeleteOutcome> {
        Box::pin(async move {
            fstty_core::file_edit::Operation::Delete { path: path.clone() }.validate()?;
            let manager = &self.state.connection_manager;
            if !manager.accepts_jobs(&target.connection).await {
                return Err(AppError::NotFound(
                    "File connection is closing or disconnected / 文件连接正在关闭或已断开".into(),
                ));
            }
            let (complete, modified) = manager
                .delete_remote_entry_cancellable(&target.connection, &path, Some(cancel))
                .await?;
            Ok(if complete {
                fstty_core::file_edit::DeleteOutcome::Deleted
            } else {
                fstty_core::file_edit::DeleteOutcome::Stopped { modified }
            })
        })
    }

    fn apply(
        &self,
        target: Target,
        operation: fstty_core::file_edit::Operation,
    ) -> FutureResult<'_, ()> {
        Box::pin(async move {
            operation.validate()?;
            let manager = &self.state.connection_manager;
            if !manager.accepts_jobs(&target.connection).await {
                return Err(AppError::NotFound(
                    "File connection is closing or disconnected / 文件连接正在关闭或已断开".into(),
                ));
            }
            match operation {
                fstty_core::file_edit::Operation::Move { path, destination } => {
                    manager
                        .move_remote_entry(&target.connection, &path, &destination)
                        .await
                }
                fstty_core::file_edit::Operation::Delete { path } => {
                    manager.delete_remote_entry(&target.connection, &path).await
                }
                fstty_core::file_edit::Operation::Create { parent, name } => {
                    manager
                        .create_remote_directory(&target.connection, &parent, &name)
                        .await
                }
                fstty_core::file_edit::Operation::Rename { path, name } => {
                    manager
                        .rename_remote_entry(&target.connection, &path, &name)
                        .await
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_local_locations_resolve_the_actual_profile_and_absolute_drive_paths_without_writes() {
        let locations = super::locations();
        assert!(locations
            .locations
            .iter()
            .any(|l| l.label == "home" && std::path::Path::new(&l.path).is_dir()));
        assert!(locations
            .locations
            .iter()
            .all(|l| std::path::Path::new(&l.path).is_absolute()));
    }
}
