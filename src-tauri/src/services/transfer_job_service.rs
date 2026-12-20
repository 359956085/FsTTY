mod download_batch;
mod tree;

use super::connection_manager::{
    DownloadGuard, TransferOutcome, TransferReporter, MAX_CONCURRENT_DOWNLOADS,
};
use super::connection_paths::normalize_remote_path;
use super::ConnectionManager;
use crate::event_sink::EventSink as Channel;
use crate::models::{
    AppError, StartTransferJobRequest, TransferConflictDecision, TransferEvent,
    TransferJobDirection, TransferJobEvent, TransferJobState, TransferJobSummary,
};
use fstty_core::file_tasks::MAX_UPLOAD_ROOTS;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Mutex, Notify, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MAX_JOBS: usize = 256;

struct TransferJob {
    english: bool,
    summary: Mutex<TransferJobSummary>,
    channel: Mutex<Option<Channel<TransferJobEvent>>>,
    active_transfer_id: Mutex<Option<String>>,
    decision: Mutex<Option<TransferConflictDecision>>,
    decision_notify: Notify,
    cancellation: CancellationToken,
    worker_done: CancellationToken,
    drain_deadline: std::sync::OnceLock<tokio::time::Instant>,
    batch_transfers: Mutex<HashMap<String, usize>>,
    batch_progress: Mutex<download_batch::BatchProgress>,
    batch_conflict: Mutex<()>,
}

impl TransferJob {
    fn new(summary: TransferJobSummary) -> Self {
        Self {
            english: false,
            summary: Mutex::new(summary),
            channel: Mutex::new(None),
            active_transfer_id: Mutex::new(None),
            decision: Mutex::new(None),
            decision_notify: Notify::new(),
            cancellation: CancellationToken::new(),
            worker_done: CancellationToken::new(),
            drain_deadline: Default::default(),
            batch_transfers: Mutex::new(HashMap::new()),
            batch_progress: Mutex::default(),
            batch_conflict: Mutex::new(()),
        }
    }

    async fn snapshot(&self) -> TransferJobSummary {
        self.summary.lock().await.clone()
    }

    // Only consult this after all file workers have settled. A late request
    // cannot cancel work that is already fully accounted for.
    async fn interrupted_batch(&self) -> bool {
        if !self.cancellation.is_cancelled() {
            return false;
        }
        let s = self.summary.lock().await;
        s.details.item_total == 0 || s.details.processed_items < s.details.item_total
    }

    async fn begin_conflict(&self) {
        self.update(|s| {
            s.state = TransferJobState::WaitingForConflict;
            s.conflict_id = Some(Uuid::new_v4().to_string());
        })
        .await;
    }

    async fn update(&self, update: impl FnOnce(&mut TransferJobSummary)) {
        // 摘要更新与事件发送持同一顺序锁，防止旧状态晚于完成状态到达新窗口。
        let mut summary = self.summary.lock().await;
        update(&mut summary);
        let snapshot = summary.clone();
        let mut channel = self.channel.lock().await;
        if channel.as_ref().is_some_and(|channel| {
            channel
                .send(TransferJobEvent::Updated {
                    job: snapshot.clone(),
                })
                .is_err()
        }) {
            *channel = None;
        }
    }

    async fn attach(
        &self,
        channel: Channel<TransferJobEvent>,
    ) -> Result<TransferJobSummary, AppError> {
        // 与 update 保持“摘要 → 通道”的加锁顺序，避免安装通道时漏掉最终状态。
        let summary = self.summary.lock().await;
        let mut current_channel = self.channel.lock().await;
        let snapshot = summary.clone();
        channel
            .send(TransferJobEvent::Updated {
                job: snapshot.clone(),
            })
            .map_err(|_| AppError::Connection("后台传输通道已关闭".to_owned()))?;
        *current_channel = Some(channel);
        Ok(snapshot)
    }

    async fn set_active_transfer(&self, transfer_id: Option<String>) {
        *self.active_transfer_id.lock().await = transfer_id;
    }

    async fn apply_progress(&self, transfer_id: &str, event: TransferEvent) {
        let active_transfer = self.active_transfer_id.lock().await;
        if active_transfer.as_deref() != Some(transfer_id) {
            return;
        }
        let (transferred_bytes, total_bytes) = progress_bytes(event);
        self.update(|summary| {
            if summary.state.is_terminal() {
                return;
            }
            summary.transferred_bytes = summary.transferred_bytes.max(transferred_bytes);
            summary.total_bytes = total_bytes;
        })
        .await;
    }
}

// Progress can be coalesced. Only the worker publishes the terminal job state
// once it has reconciled the counters and cleaned up outstanding transfers.
fn progress_bytes(event: TransferEvent) -> (u64, u64) {
    match event {
        TransferEvent::Progress {
            transferred_bytes,
            total_bytes,
            ..
        }
        | TransferEvent::Completed {
            transferred_bytes,
            total_bytes,
            ..
        }
        | TransferEvent::Cancelled {
            transferred_bytes,
            total_bytes,
            ..
        } => (transferred_bytes, total_bytes),
    }
}

#[derive(Clone)]
pub struct TransferJobService {
    jobs: Arc<Mutex<HashMap<String, Arc<TransferJob>>>>,
    download_slots: Arc<Semaphore>,
    stopping: Arc<AtomicBool>,
}

impl Default for TransferJobService {
    fn default() -> Self {
        Self {
            jobs: Arc::new(Mutex::new(HashMap::new())),
            download_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS)),
            stopping: Default::default(),
        }
    }
}

impl TransferJobService {
    #[cfg(test)]
    pub async fn start(
        &self,
        connection_manager: ConnectionManager,
        request: StartTransferJobRequest,
    ) -> Result<TransferJobSummary, AppError> {
        self.start_localized(connection_manager, request, crate::models::Language::ZhCn)
            .await
    }

    pub(crate) async fn start_localized(
        &self,
        connection_manager: ConnectionManager,
        request: StartTransferJobRequest,
        language: crate::models::Language,
    ) -> Result<TransferJobSummary, AppError> {
        let (runtime_id, connection_id, direction, file_name, batch_total) =
            validate_request(&connection_manager, &request).await?;
        let job_id = Uuid::new_v4().to_string();
        let summary = TransferJobSummary {
            details: Default::default(),
            job_id: job_id.clone(),
            runtime_id,
            connection_id,
            direction,
            file_name,
            // Serial uploads show the current file (one-based). Parallel
            // downloads count settled files, starting before the first result.
            batch_index: if matches!(&request, StartTransferJobRequest::DownloadBatch { .. }) {
                0
            } else {
                1
            },
            batch_total,
            transferred_bytes: 0,
            total_bytes: 0,
            state: TransferJobState::Running,
            message: None,
            uploaded: 0,
            downloaded: 0,
            active_count: 0,
            queued_count: if direction == TransferJobDirection::Download {
                batch_total
            } else {
                0
            },
            conflict_id: None,
            skipped: 0,
            failed: 0,
        };
        let job = Arc::new(TransferJob {
            english: language == crate::models::Language::EnUs,
            ..TransferJob::new(summary.clone())
        });
        {
            let mut jobs = self.jobs.lock().await;
            if self.stopping.load(Ordering::Acquire)
                || !connection_manager
                    .accepts_jobs(&summary.connection_id)
                    .await
            {
                return Err(AppError::Busy("连接正在关闭".into()));
            }
            if jobs.len() >= MAX_JOBS {
                return Err(AppError::Busy("后台传输任务过多".to_owned()));
            }
            for existing in jobs.values() {
                let existing = existing.snapshot().await;
                if !existing.state.is_terminal()
                    && (existing.runtime_id == summary.runtime_id
                        || existing.connection_id == summary.connection_id)
                {
                    return Err(AppError::Busy("当前会话已有文件传输".to_owned()));
                }
            }
            jobs.insert(job_id, job.clone());
        }

        let download_slots = self.download_slots.clone();
        let done = job.worker_done.clone().drop_guard();
        tokio::spawn(async move {
            let _done = done;
            match request {
                StartTransferJobRequest::Permissions {
                    connection_id,
                    paths,
                    recursive,
                    file_patch,
                    directory_patch,
                    ..
                } => {
                    tree::run_permissions(
                        connection_manager,
                        job,
                        connection_id,
                        paths,
                        recursive,
                        file_patch,
                        directory_patch,
                    )
                    .await;
                }
                StartTransferJobRequest::UploadBatch {
                    connection_id,
                    local_paths,
                    remote_directory,
                    ..
                } => {
                    tree::run_upload_tree(
                        connection_manager,
                        job,
                        connection_id,
                        local_paths,
                        remote_directory,
                    )
                    .await;
                }
                StartTransferJobRequest::Download {
                    connection_id,
                    remote_path,
                    local_path,
                    ..
                } => {
                    run_download(
                        connection_manager,
                        job,
                        connection_id,
                        remote_path,
                        local_path,
                        download_slots,
                    )
                    .await;
                }
                StartTransferJobRequest::DownloadBatch {
                    connection_id,
                    remote_paths,
                    local_directory,
                    ..
                } => {
                    tree::run_download_tree(
                        connection_manager,
                        job,
                        connection_id,
                        remote_paths,
                        local_directory,
                        download_slots,
                    )
                    .await;
                }
            }
        });
        Ok(summary)
    }

    pub async fn attach(
        &self,
        job_id: &str,
        channel: Channel<TransferJobEvent>,
    ) -> Result<TransferJobSummary, AppError> {
        let job = self
            .jobs
            .lock()
            .await
            .get(job_id)
            .cloned()
            .ok_or_else(|| AppError::NotFound("后台传输任务不存在".to_owned()))?;
        job.attach(channel).await
    }

    pub async fn resolve_conflict(
        &self,
        job_id: &str,
        decision: TransferConflictDecision,
    ) -> Result<(), AppError> {
        self.resolve_observed_conflict(job_id, None, decision).await
    }

    // A restored window may still display the preceding conflict. Recheck at
    // the worker's decision lock, after the native controller's snapshot check.
    pub(crate) async fn resolve_observed_conflict(
        &self,
        job_id: &str,
        expected: Option<&str>,
        decision: TransferConflictDecision,
    ) -> Result<(), AppError> {
        let job = self
            .jobs
            .lock()
            .await
            .get(job_id)
            .cloned()
            .ok_or_else(|| AppError::NotFound("后台传输任务不存在".to_owned()))?;
        let mut pending = job.decision.lock().await;
        let summary = job.summary.lock().await;
        if summary.state != TransferJobState::WaitingForConflict
            || pending.is_some()
            || expected.is_some_and(|id| summary.conflict_id.as_deref() != Some(id))
        {
            return Err(AppError::Conflict("后台传输任务未等待冲突处理".to_owned()));
        }
        drop(summary);
        *pending = Some(decision);
        drop(pending);
        job.decision_notify.notify_one();
        Ok(())
    }

    pub async fn acknowledge(&self, job_id: &str) -> Result<(), AppError> {
        let job = self
            .jobs
            .lock()
            .await
            .get(job_id)
            .cloned()
            .ok_or_else(|| AppError::NotFound("后台传输任务不存在".to_owned()))?;
        if !job.snapshot().await.state.is_terminal() {
            return Err(AppError::Busy("后台传输任务尚未结束".to_owned()));
        }
        job.worker_done.cancelled().await;
        self.jobs.lock().await.remove(job_id);
        Ok(())
    }

    pub async fn cancel(&self, connection_manager: &ConnectionManager, id: &str) -> bool {
        let jobs = self.jobs.lock().await.values().cloned().collect::<Vec<_>>();
        for job in jobs {
            let summary = job.snapshot().await;
            let active_transfer_id = job.active_transfer_id.lock().await.clone();
            let batch_transfers = job
                .batch_transfers
                .lock()
                .await
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            if summary.job_id == id
                || active_transfer_id.as_deref() == Some(id)
                || batch_transfers.iter().any(|transfer_id| transfer_id == id)
            {
                job.cancellation.cancel();
                if let Some(transfer_id) = active_transfer_id {
                    let _ = connection_manager.cancel_transfer(&transfer_id).await;
                }
                for transfer_id in batch_transfers {
                    let _ = connection_manager.cancel_transfer(&transfer_id).await;
                }
                return true;
            }
        }
        false
    }

    async fn drain(&self, matches: impl Fn(&TransferJobSummary) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let mut selected = Vec::new();
        {
            let jobs = self.jobs.lock().await;
            for (id, job) in jobs.iter() {
                if matches(&*job.summary.lock().await) {
                    let deadline = *job.drain_deadline.get_or_init(|| deadline);
                    job.cancellation.cancel();
                    selected.push((id.clone(), job.clone(), deadline));
                }
            }
        }
        for (id, job, deadline) in selected {
            if tokio::time::timeout_at(deadline, job.worker_done.cancelled())
                .await
                .is_err()
            {
                log::warn!("等待文件任务 {id} 清理超时");
            }
            self.jobs.lock().await.remove(&id);
        }
    }

    pub(super) async fn drain_connections(&self, ids: &HashSet<String>) {
        self.drain(|summary| ids.contains(&summary.connection_id))
            .await;
    }

    pub async fn cleanup_orphans(&self, valid_runtime_ids: &[String]) {
        self.drain(|summary| !valid_runtime_ids.contains(&summary.runtime_id))
            .await;
    }

    pub async fn summaries(&self) -> Vec<TransferJobSummary> {
        let jobs = self.jobs.lock().await.values().cloned().collect::<Vec<_>>();
        let mut summaries = Vec::with_capacity(jobs.len());
        for job in jobs {
            summaries.push(job.snapshot().await);
        }
        summaries.sort_by(|left, right| left.job_id.cmp(&right.job_id));
        summaries
    }

    pub async fn shutdown(&self) {
        self.stopping.store(true, Ordering::Release);
        self.drain(|_| true).await;
    }
}

async fn validate_request(
    connection_manager: &ConnectionManager,
    request: &StartTransferJobRequest,
) -> Result<(String, String, TransferJobDirection, String, u32), AppError> {
    let (runtime_id, connection_id, direction, file_name, batch_total) = match request {
        StartTransferJobRequest::Permissions {
            runtime_id,
            connection_id,
            paths,
            file_patch,
            directory_patch,
            ..
        } => {
            if paths.is_empty()
                || paths.len() > 256
                || (file_patch.mask | directory_patch.mask) == 0
            {
                return Err(AppError::Validation("权限修改参数无效".into()));
            }
            file_patch.validate()?;
            directory_patch.validate()?;
            for path in paths {
                normalize_remote_path(path)?;
            }
            (
                runtime_id,
                connection_id,
                TransferJobDirection::Permissions,
                remote_file_name(&paths[0]),
                paths.len() as u32,
            )
        }
        StartTransferJobRequest::UploadBatch {
            runtime_id,
            connection_id,
            local_paths,
            remote_directory,
        } => {
            if local_paths.is_empty()
                || local_paths.len() > MAX_UPLOAD_ROOTS
                || local_paths.iter().any(|path| !valid_local_path(path))
            {
                return Err(AppError::Validation("上传批次参数无效".to_owned()));
            }
            normalize_remote_path(remote_directory)?;
            (
                runtime_id,
                connection_id,
                TransferJobDirection::Upload,
                local_file_name(&local_paths[0]),
                local_paths.len() as u32,
            )
        }
        StartTransferJobRequest::Download {
            runtime_id,
            connection_id,
            remote_path,
            local_path,
        } => {
            if !valid_local_path(local_path) {
                return Err(AppError::Validation("下载任务参数无效".to_owned()));
            }
            normalize_remote_path(remote_path)?;
            (
                runtime_id,
                connection_id,
                TransferJobDirection::Download,
                remote_file_name(remote_path),
                1,
            )
        }
        StartTransferJobRequest::DownloadBatch {
            runtime_id,
            connection_id,
            remote_paths,
            local_directory,
        } => {
            if remote_paths.len() > 10_000 {
                return Err(AppError::Validation("批量下载参数无效".into()));
            }
            let roots = tree::remote_roots(remote_paths.clone())?;
            let files = download_batch::download_targets(&roots, local_directory)?;
            (
                runtime_id,
                connection_id,
                TransferJobDirection::Download,
                remote_file_name(&files[0].0),
                files.len() as u32,
            )
        }
    };
    if Uuid::parse_str(runtime_id).is_err() || Uuid::parse_str(connection_id).is_err() {
        return Err(AppError::Validation("后台传输任务标识无效".to_owned()));
    }
    connection_manager.session_id(connection_id).await?;
    Ok((
        runtime_id.clone(),
        connection_id.clone(),
        direction,
        file_name,
        batch_total,
    ))
}

fn valid_local_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 32 * 1024
        && Path::new(path).is_absolute()
        && !path.chars().any(char::is_control)
}

async fn run_download(
    connection_manager: ConnectionManager,
    job: Arc<TransferJob>,
    connection_id: String,
    remote_path: String,
    local_path: String,
    download_slots: Arc<Semaphore>,
) {
    let Some(mut permit) =
        download_batch::acquire_download_slot(&job, download_slots.clone()).await
    else {
        finish_cancelled(&job).await;
        return;
    };
    job.update(|summary| {
        summary.active_count = 1;
        summary.queued_count = 0;
    })
    .await;
    let mut guard = DownloadGuard::default();
    loop {
        if job.cancellation.is_cancelled() {
            finish_cancelled(&job).await;
            return;
        }
        let transfer_id = Uuid::new_v4().to_string();
        job.set_active_transfer(Some(transfer_id.clone())).await;
        let (reporter, progress_task) = job_reporter(job.clone(), transfer_id.clone());
        let result = connection_manager
            .download_file_reported(
                &connection_id,
                &transfer_id,
                &remote_path,
                1,
                &local_path,
                &mut guard,
                reporter,
            )
            .await;
        let _ = progress_task.await;
        job.set_active_transfer(None).await;
        match result {
            Ok(TransferOutcome::Committed) => {
                job.update(|summary| {
                    summary.state = TransferJobState::Completed;
                    summary.downloaded = 1;
                    summary.active_count = 0;
                })
                .await;
                return;
            }
            Ok(TransferOutcome::CleanupRequired(notice)) => {
                let cancelled = notice.cancelled();
                let message = notice.message(job.english);
                job.update(|summary| {
                    summary.state = if cancelled {
                        TransferJobState::Cancelled
                    } else {
                        summary.failed = 1;
                        TransferJobState::Failed
                    };
                    summary.active_count = 0;
                    summary.message = Some(message);
                })
                .await;
                return;
            }
            Ok(TransferOutcome::Cancelled) => {
                finish_cancelled(&job).await;
                return;
            }
            Err(_) if job.cancellation.is_cancelled() => {
                finish_cancelled(&job).await;
                return;
            }
            Err(AppError::Conflict(_)) if !guard.overwrite => {
                drop(permit);
                job.begin_conflict().await;
                match wait_for_conflict_decision(&connection_manager, &job, &connection_id).await {
                    TransferConflictDecision::Overwrite => {
                        let Some(next) =
                            download_batch::reserve_overwrite(&job, download_slots.clone()).await
                        else {
                            finish_cancelled(&job).await;
                            return;
                        };
                        permit = next;
                        guard.overwrite = true;
                        job.update(|summary| summary.state = TransferJobState::Running)
                            .await;
                    }
                    TransferConflictDecision::Skip | TransferConflictDecision::Cancel => {
                        finish_cancelled(&job).await;
                        return;
                    }
                }
            }
            Err(error) => {
                job.update(|summary| {
                    summary.state = TransferJobState::Failed;
                    summary.active_count = 0;
                    summary.failed = 1;
                    summary.message = Some(error.to_string());
                })
                .await;
                return;
            }
        }
    }
}

fn job_reporter(
    job: Arc<TransferJob>,
    transfer_id: String,
) -> (TransferReporter, tokio::task::JoinHandle<()>) {
    // 进度只保留最新值，单一消费者按序更新；任务结束前等待最终进度入账。
    let cancellation = job.cancellation.clone();
    let (sender, mut receiver) = watch::channel(None);
    let task = tokio::spawn(async move {
        while receiver.changed().await.is_ok() {
            let event = receiver.borrow_and_update().clone();
            if let Some(event) = event {
                job.apply_progress(&transfer_id, event).await;
            }
        }
    });
    let reporter = TransferReporter::new(move |event| {
        sender.send_replace(Some(event));
    })
    .with_cancellation(cancellation);
    (reporter, task)
}

async fn wait_for_conflict_decision(
    connection_manager: &ConnectionManager,
    job: &TransferJob,
    connection_id: &str,
) -> TransferConflictDecision {
    loop {
        if job.cancellation.is_cancelled() {
            return TransferConflictDecision::Cancel;
        }
        let mut pending = job.decision.lock().await;
        if let Some(decision) = pending.take() {
            // 与决策提交使用同一加锁顺序，原子离开等待态，防止迟到决策污染下一批次。
            let mut summary = job.summary.lock().await;
            summary.state = TransferJobState::Running;
            summary.conflict_id = None;
            return decision;
        }
        drop(pending);
        tokio::select! {
            _ = job.cancellation.cancelled() => return TransferConflictDecision::Cancel,
            _ = job.decision_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                if connection_manager.session_id(connection_id).await.is_err() {
                    return TransferConflictDecision::Cancel;
                }
            }
        }
    }
}

fn record_recovery_notice(summary: &mut TransferJobSummary, notice: String) {
    // Keep the latest recovery path visible without growing every progress
    // snapshot without bound when cleanup keeps failing.
    summary.message = Some(match summary.message.take() {
        Some(previous) if previous.len() + notice.len() <= 8192 => format!("{notice}\n{previous}"),
        Some(_) => format!("{notice}\n另有较早的任务提示未显示"),
        None => notice,
    });
}

async fn finish_cancelled(job: &TransferJob) {
    job.update(|summary| {
        summary.state = TransferJobState::Cancelled;
        summary.active_count = 0;
        summary.queued_count = 0;
        summary.conflict_id = None;
    })
    .await;
}

fn local_file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("文件")
        .to_owned()
}

fn remote_file_name(path: &str) -> String {
    path.rsplit('/')
        .find(|name| !name.is_empty())
        .unwrap_or("文件")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(state: TransferJobState) -> TransferJobSummary {
        TransferJobSummary {
            details: Default::default(),
            job_id: Uuid::new_v4().to_string(),
            runtime_id: Uuid::new_v4().to_string(),
            connection_id: Uuid::new_v4().to_string(),
            direction: TransferJobDirection::Upload,
            file_name: "report.txt".to_owned(),
            batch_index: 1,
            batch_total: 1,
            transferred_bytes: 0,
            total_bytes: 10,
            state,
            message: None,
            uploaded: 0,
            downloaded: 0,
            active_count: 0,
            queued_count: 0,
            conflict_id: None,
            skipped: 0,
            failed: 0,
        }
    }

    #[tokio::test]
    async fn 扫描总数区分文件目录并在取消后保留() {
        let root = std::env::temp_dir().join(format!("fstty-counts-{}", Uuid::new_v4()));
        tokio::fs::create_dir_all(root.join("empty")).await.unwrap();
        tokio::fs::write(root.join("file.txt"), b"data")
            .await
            .unwrap();
        let manifest = tree::scan_local(vec![
            root.to_string_lossy().into_owned(),
            root.join("file.txt").to_string_lossy().into_owned(),
        ])
        .await
        .unwrap();
        for direction in [TransferJobDirection::Upload, TransferJobDirection::Download] {
            let mut initial = summary(TransferJobState::Running);
            initial.direction = direction;
            let job = TransferJob::new(initial);
            assert!(job.snapshot().await.details.total_files.is_none());
            tree::start_manifest(&job, &manifest, "transferring").await;
            let scanned = job.snapshot().await;
            assert_eq!(scanned.details.total_files, Some(1));
            assert_eq!(scanned.details.total_directories, Some(2));
            assert_eq!(scanned.details.item_total, 3);
            let json = serde_json::to_value(&scanned).unwrap();
            assert_eq!(json["totalFiles"], 1);
            assert_eq!(json["totalDirectories"], 2);
            job.update(|s| s.state = TransferJobState::Cancelled).await;
            assert_eq!(job.snapshot().await.details.total_directories, Some(2));
        }
        tokio::fs::remove_file(root.join("file.txt")).await.unwrap();
        let empty = tree::scan_local(vec![root.to_string_lossy().into_owned()])
            .await
            .unwrap();
        let job = TransferJob::new(summary(TransferJobState::Running));
        tree::start_manifest(&job, &empty, "transferring").await;
        assert_eq!(job.snapshot().await.details.total_files, Some(0));
        assert_eq!(job.snapshot().await.details.total_directories, Some(2));
        tokio::fs::remove_dir_all(root).await.unwrap();
    }

    #[test]
    fn 文件名只保留末段且不暴露完整路径() {
        assert_eq!(local_file_name(r"C:\secret\report.txt"), "report.txt");
        assert_eq!(remote_file_name("/home/private/data.bin"), "data.bin");
    }

    #[tokio::test(start_paused = true)]
    async fn simultaneous_closes_share_one_batch_deadline_even_after_terminal_summary() {
        let service = TransferJobService::default();
        for id in ["first", "second"] {
            let mut state = summary(TransferJobState::Cancelled);
            state.job_id = id.into();
            service
                .jobs
                .lock()
                .await
                .insert(id.into(), Arc::new(TransferJob::new(state)));
        }
        let start = tokio::time::Instant::now();
        let first = service.clone();
        let close = tokio::spawn(async move { first.shutdown().await });
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!close.is_finished());
        service.cleanup_orphans(&[]).await;
        close.await.unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(3));
        assert!(service.summaries().await.is_empty());
    }

    #[tokio::test]
    async fn 完成任务确认前保留且确认后删除() {
        let service = TransferJobService::default();
        let summary = summary(TransferJobState::Completed);
        let job = Arc::new(TransferJob::new(summary.clone()));
        job.worker_done.cancel();
        service
            .jobs
            .lock()
            .await
            .insert(summary.job_id.clone(), job);

        assert_eq!(service.summaries().await.len(), 1);
        service
            .acknowledge(&summary.job_id)
            .await
            .expect("完成任务应允许确认");
        assert!(service.summaries().await.is_empty());
    }

    #[tokio::test]
    async fn 运行任务不能提前确认() {
        let service = TransferJobService::default();
        let summary = summary(TransferJobState::Running);
        service.jobs.lock().await.insert(
            summary.job_id.clone(),
            Arc::new(TransferJob::new(summary.clone())),
        );

        assert!(service.acknowledge(&summary.job_id).await.is_err());
        assert_eq!(service.summaries().await.len(), 1);
    }

    #[tokio::test]
    async fn 同一冲突只接受一次决定() {
        let service = TransferJobService::default();
        let summary = summary(TransferJobState::WaitingForConflict);
        service.jobs.lock().await.insert(
            summary.job_id.clone(),
            Arc::new(TransferJob::new(summary.clone())),
        );

        service
            .resolve_conflict(&summary.job_id, TransferConflictDecision::Overwrite)
            .await
            .expect("首次决定应成功");
        assert!(service
            .resolve_conflict(&summary.job_id, TransferConflictDecision::Skip)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn 恢复结束时移除孤立传输并发出取消() {
        let service = TransferJobService::default();
        let summary = summary(TransferJobState::WaitingForConflict);
        let job = Arc::new(TransferJob::new(summary.clone()));
        service
            .jobs
            .lock()
            .await
            .insert(summary.job_id.clone(), job.clone());
        job.worker_done.cancel();
        service.cleanup_orphans(&[]).await;

        assert!(job.cancellation.is_cancelled());
        assert!(service.summaries().await.is_empty());
    }

    #[tokio::test]
    async fn 取消进度先更新字节且仅在清空队列后发布终态() {
        let mut initial = summary(TransferJobState::Running);
        initial.active_count = 1;
        initial.queued_count = 1;
        initial.batch_total = 2;
        let job = Arc::new(TransferJob::new(initial));
        job.set_active_transfer(Some("first".into())).await;
        let (reporter, task) = job_reporter(job.clone(), "first".into());
        job.cancellation.cancel();
        reporter.emit(TransferEvent::Cancelled {
            transfer_id: "first".into(),
            transferred_bytes: 7,
            total_bytes: 10,
        });
        drop(reporter);
        task.await.unwrap();
        let pending = job.snapshot().await;
        assert_eq!(pending.transferred_bytes, 7);
        assert!(!pending.state.is_terminal());
        job.set_active_transfer(None).await;
        finish_cancelled(&job).await;
        let done = job.attach(Channel::new(|_| Ok(()))).await.unwrap();
        assert_eq!(done.state, TransferJobState::Cancelled);
        assert_eq!(
            (done.active_count, done.queued_count, done.uploaded),
            (0, 0, 0)
        );
        assert_eq!((done.transferred_bytes, done.total_bytes), (7, 10));
    }

    #[tokio::test]
    async fn 无窗口时进度继续更新且恢复取得最终结果() {
        let job = Arc::new(TransferJob::new(summary(TransferJobState::Running)));
        job.set_active_transfer(Some("transfer".to_owned())).await;
        let (reporter, task) = job_reporter(job.clone(), "transfer".to_owned());
        for transferred_bytes in 0..100 {
            reporter.emit(TransferEvent::Progress {
                transfer_id: "transfer".to_owned(),
                transferred_bytes,
                total_bytes: 100,
            });
        }
        reporter.emit(TransferEvent::Completed {
            transfer_id: "transfer".to_owned(),
            transferred_bytes: 100,
            total_bytes: 100,
        });
        drop(reporter);
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("进度消费者应排空")
            .expect("进度任务应完成");
        job.update(|summary| summary.state = TransferJobState::Completed)
            .await;
        let restored = job
            .attach(Channel::new(|_| Ok(())))
            .await
            .expect("应恢复通道");
        assert_eq!(restored.transferred_bytes, 100);
        assert_eq!(restored.state, TransferJobState::Completed);
    }

    #[tokio::test]
    async fn 已关闭的窗口通道不影响后台状态() {
        let job = TransferJob::new(summary(TransferJobState::Running));
        *job.channel.lock().await = Some(Channel::new(|_| Err("closed".into())));
        job.update(|summary| summary.transferred_bytes = 5).await;
        assert!(job.channel.lock().await.is_none());
        job.update(|summary| summary.state = TransferJobState::Completed)
            .await;
        assert_eq!(job.snapshot().await.state, TransferJobState::Completed);
    }

    #[tokio::test]
    async fn 迟到进度不能回退字节或覆盖其他传输和终态() {
        let job = TransferJob::new(summary(TransferJobState::Running));
        job.set_active_transfer(Some("new".to_owned())).await;
        let progress = |id: &str, transferred_bytes| TransferEvent::Progress {
            transfer_id: id.to_owned(),
            transferred_bytes,
            total_bytes: 10,
        };
        job.apply_progress("new", progress("new", 8)).await;
        job.apply_progress("new", progress("new", 2)).await;
        job.apply_progress("old", progress("old", 10)).await;
        assert_eq!(job.snapshot().await.transferred_bytes, 8);
        job.update(|summary| summary.state = TransferJobState::Completed)
            .await;
        job.apply_progress("new", progress("new", 9)).await;
        assert_eq!(job.snapshot().await.transferred_bytes, 8);
        assert_eq!(job.snapshot().await.state, TransferJobState::Completed);
    }

    #[tokio::test]
    async fn 冲突可跨窗口等待且每批决定只消费一次() {
        let directory = std::env::temp_dir().join(format!("fstty-job-{}", Uuid::new_v4()));
        let manager = ConnectionManager::new(&directory);
        let service = TransferJobService::default();
        let summary = summary(TransferJobState::WaitingForConflict);
        let job = Arc::new(TransferJob::new(summary.clone()));
        service
            .jobs
            .lock()
            .await
            .insert(summary.job_id.clone(), job.clone());
        for decision in [
            TransferConflictDecision::Overwrite,
            TransferConflictDecision::Skip,
        ] {
            job.update(|summary| summary.state = TransferJobState::WaitingForConflict)
                .await;
            service
                .resolve_conflict(&summary.job_id, decision)
                .await
                .expect("应提交决定");
            assert_eq!(
                wait_for_conflict_decision(&manager, &job, &summary.connection_id).await,
                decision
            );
            assert!(job.decision.lock().await.is_none());
            assert_eq!(job.snapshot().await.state, TransferJobState::Running);
        }
        job.update(|summary| summary.state = TransferJobState::WaitingForConflict)
            .await;
        assert!(service.cancel(&manager, &summary.job_id).await);
        assert_eq!(
            wait_for_conflict_decision(&manager, &job, &summary.connection_id).await,
            TransferConflictDecision::Cancel
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test]
    async fn 冲突等待期间连接消失会结束等待() {
        let directory = std::env::temp_dir().join(format!("fstty-job-{}", Uuid::new_v4()));
        let manager = ConnectionManager::new(&directory);
        let job = TransferJob::new(summary(TransferJobState::WaitingForConflict));
        let decision = tokio::time::timeout(
            Duration::from_secs(2),
            wait_for_conflict_decision(&manager, &job, "missing"),
        )
        .await
        .expect("失效连接不能无限等待冲突");
        assert_eq!(decision, TransferConflictDecision::Cancel);
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test]
    async fn 开始前取消不会接触文件且上传下载都保留取消结果() {
        let directory = std::env::temp_dir().join(format!("fstty-job-{}", Uuid::new_v4()));
        let manager = ConnectionManager::new(&directory);
        for direction in [TransferJobDirection::Upload, TransferJobDirection::Download] {
            let job = Arc::new(TransferJob::new(summary(TransferJobState::Running)));
            job.cancellation.cancel();
            match direction {
                TransferJobDirection::Permissions => unreachable!("test covers transfers"),
                TransferJobDirection::Upload => {
                    tree::run_upload_tree(
                        manager.clone(),
                        job.clone(),
                        "missing".to_owned(),
                        vec!["unused".to_owned()],
                        "/".to_owned(),
                    )
                    .await
                }
                TransferJobDirection::Download => {
                    run_download(
                        manager.clone(),
                        job.clone(),
                        "missing".to_owned(),
                        "/unused".to_owned(),
                        "unused".to_owned(),
                        Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS)),
                    )
                    .await
                }
            }
            assert_eq!(job.snapshot().await.state, TransferJobState::Cancelled);
            assert_eq!(job.snapshot().await.failed, 0);
        }
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn 任务入口拒绝相对路径控制字符和超长路径() {
        assert!(!valid_local_path("relative.txt"));
        assert!(!valid_local_path(""));
        assert!(!valid_local_path("/tmp/file\n"));
        assert!(!valid_local_path(&format!("/{}", "a".repeat(32 * 1024))));
    }
}
