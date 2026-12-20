//! Shared file-job presentation.
use super::*;
use fstty_core::models::{TransferJobDirection, TransferJobState};
impl Ui {
    // Download and drop submit directly, without a retained picker. The task
    // controller owns admission and progress; keep failed starts until the
    // corresponding live tab has a visible window again.
    pub(super) fn sync_task_starts(&self, ui: &NativeWindow) {
        let mut pending = self.runtime.task_starts.borrow_mut();
        if pending.is_empty() {
            return;
        }
        let live = self.workspace.terminals();
        let current = self.current(ui).filter(|_| !Self::blocked(ui));
        let mut notice = None;
        pending.retain(|(target, start)| {
            if !live.iter().any(|t| {
                t.id() == target.tab && t.file_connection().is_some_and(|c| c.target == *target)
            }) {
                return false;
            }
            match start.result() {
                None => true,
                Some(Ok(_)) => false,
                Some(Err(e)) if current.as_ref().is_some_and(|c| c.target == *target) => {
                    notice = Some(e.to_string());
                    false
                }
                Some(Err(_)) => true,
            }
        });
        drop(pending);
        if let Some(text) = notice {
            ui.invoke_app_notice(text.into());
        }
    }
    pub(super) fn can_upload(&self, target: &Target) -> bool {
        self.runtime.tasks.available(target)
            && !self.desktop.status().busy
            && self.download.borrow().idle()
    }
    pub(super) fn sync_tasks(&self, ui: &NativeWindow, current: Option<&FileConnection>) {
        let english = ui.get_settings_english();
        let job = current.and_then(|c| self.runtime.tasks.view(&c.target));
        ui.set_files_upload_enabled(current.is_some_and(|c| self.can_upload(&c.target)));
        if job.is_none() && ui.get_files_job_visible() {
            ui.set_files_job_enabled(false);
            ui.set_files_job_waiting(false);
            ui.set_files_job_id(Default::default());
            ui.set_files_job_conflict(Default::default());
            ui.set_files_job_name(Default::default());
            ui.set_files_job_error(Default::default());
            ui.set_files_job_state(Default::default());
            ui.set_files_job_totals(Default::default());
            ui.set_files_job_counts(Default::default());
            ui.set_files_job_progress(0.);
            ui.set_files_job_readout(Default::default());
        }
        ui.set_files_job_visible(job.is_some());
        if let Some(view) = job {
            let j = view.summary;
            let single = view.single_download;
            let total_files = if single {
                Some(1)
            } else {
                j.details.total_files
            };
            let total_directories = if single {
                Some(0)
            } else {
                j.details.total_directories
            };
            let succeeded = if j.direction == TransferJobDirection::Download {
                j.downloaded
            } else {
                j.uploaded
            };
            ui.set_files_job_id(j.job_id.into());
            ui.set_files_job_conflict(j.conflict_id.unwrap_or_default().into());
            ui.set_files_job_waiting(j.state == TransferJobState::WaitingForConflict);
            ui.set_files_job_enabled(!view.busy && !j.state.is_terminal());
            ui.set_files_job_name(j.file_name.into());
            let permissions = j.direction == TransferJobDirection::Permissions;
            let state = match j.state {
                TransferJobState::Running
                    if permissions && j.details.phase.as_deref() != Some("scanning") =>
                {
                    if english {
                        "Applying permissions"
                    } else {
                        "正在修改权限"
                    }
                }
                TransferJobState::Running => {
                    if j.details.phase.as_deref() == Some("scanning") {
                        if english {
                            "Scanning"
                        } else {
                            "正在扫描"
                        }
                    } else {
                        if english {
                            if j.direction == TransferJobDirection::Download {
                                "Downloading"
                            } else {
                                "Uploading"
                            }
                        } else {
                            if j.direction == TransferJobDirection::Download {
                                "正在下载"
                            } else {
                                "正在上传"
                            }
                        }
                    }
                }
                TransferJobState::WaitingForConflict => {
                    if english {
                        "File exists: overwrite, skip or cancel"
                    } else {
                        "文件已存在：覆盖、跳过或取消"
                    }
                }
                TransferJobState::Completed => {
                    if english {
                        "Completed"
                    } else {
                        "已完成"
                    }
                }
                TransferJobState::Cancelled if permissions => {
                    if english {
                        "Cancelled (completed permission changes retained)"
                    } else {
                        "已取消（保留已完成权限修改）"
                    }
                }
                TransferJobState::Cancelled => {
                    if english {
                        "Cancelled (completed items retained)"
                    } else {
                        "已取消（保留已完成项目）"
                    }
                }
                TransferJobState::Failed => {
                    if english {
                        "Failed"
                    } else {
                        "失败"
                    }
                }
            };
            let show_batch = j.state == TransferJobState::Running
                && j.details.phase.as_deref() == Some("transferring")
                && !permissions
                && !single
                && j.batch_total > 1
                && (j.direction == TransferJobDirection::Download || j.active_count != 0);
            ui.set_files_job_state(if show_batch {
                format!("{state} {} / {}", j.batch_index, j.batch_total).into()
            } else {
                state.into()
            });
            ui.set_files_job_progress(view.fraction);
            ui.set_files_job_readout(readout(view.fraction, view.bytes_per_second).into());
            let totals = if english {
                format!(
                    "Files {} · Folders {}",
                    count(total_files),
                    count(total_directories)
                )
            } else {
                format!(
                    "总文件 {} · 总目录 {}",
                    count(total_files),
                    count(total_directories)
                )
            };
            let mut counts = if english {
                format!(
                    "{} {} · Folders done {} · Skipped {} · Failed {}",
                    if j.direction == TransferJobDirection::Download {
                        "Downloaded"
                    } else {
                        "Uploaded"
                    },
                    succeeded,
                    j.details.completed_directories,
                    j.skipped,
                    j.failed
                )
            } else {
                format!(
                    "文件成功 {} · 目录完成 {} · 跳过 {} · 失败 {}",
                    succeeded, j.details.completed_directories, j.skipped, j.failed
                )
            };
            if permissions {
                counts = if english {
                    format!(
                        "Processed {} / {} · Changed {} · Skipped {} · Failed {}",
                        j.details.processed_items,
                        j.details.item_total,
                        j.details.changed_permissions,
                        j.skipped,
                        j.failed
                    )
                } else {
                    format!(
                        "已处理 {} / {} · 已修改 {} · 跳过 {} · 失败 {}",
                        j.details.processed_items,
                        j.details.item_total,
                        j.details.changed_permissions,
                        j.skipped,
                        j.failed
                    )
                };
            }
            if j.direction == TransferJobDirection::Download && !single {
                // Keep both queue counters together when the summary wraps.
                counts.push_str(if ui.get_files_panel_width() <= 360. {
                    "\n"
                } else {
                    " · "
                });
                counts.push_str(&if english {
                    format!("Active {} · Queued {}", j.active_count, j.queued_count)
                } else {
                    format!("进行中 {} · 排队 {}", j.active_count, j.queued_count)
                });
            }
            ui.set_files_job_totals(totals.into());
            ui.set_files_job_counts(counts.into());
            ui.set_files_job_error(view.error.or(j.message).unwrap_or_default().into());
        }
    }
}
fn readout(fraction: f32, bytes_per_second: Option<u64>) -> String {
    let percent = (fraction * 100.).round() as u32;
    match bytes_per_second {
        Some(speed) => format!("{percent}% · {}/s", size(Some(speed))),
        None => format!("{percent}%"),
    }
}
fn count(n: Option<u32>) -> String {
    n.map_or_else(|| "…".into(), |n| n.to_string())
}

#[cfg(test)]
mod tests {
    use super::readout;

    #[test]
    fn status_uses_rounded_percent_and_file_size_units_only_for_live_data() {
        assert_eq!(readout(1., None), "100%");
        assert_eq!(readout(0.125, None), "13%");
        assert_eq!(readout(0., Some(0)), "0% · 0 B/s");
        assert_eq!(readout(0.5, Some(1536)), "50% · 1.5 KB/s");
        assert_eq!(readout(0.75, Some(1024 * 1024)), "75% · 1.0 MB/s");
    }
}
