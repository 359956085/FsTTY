use super::*;
use std::{collections::VecDeque, future::Future, path::Component};
use tokio::{sync::OwnedSemaphorePermit, task::JoinSet};

const MAX_DOWNLOAD_FILES: usize = 10_000;
type DownloadTarget = (String, String);
type PlannedDownload = (String, String, u64);

/// Indexed by queue position, which stays stable across overwrite retries.
/// Keep the exact sums even when they exceed the public u64 byte counters.
#[derive(Default)]
pub(super) struct BatchProgress {
    files: Vec<(u64, u64)>,
    transferred: u128,
    total: u128,
}

impl BatchProgress {
    fn new(sizes: impl Iterator<Item = u64>) -> Self {
        let files: Vec<_> = sizes.map(|size| (0, size)).collect();
        Self {
            total: files.iter().map(|&(_, size)| u128::from(size)).sum(),
            files,
            transferred: 0,
        }
    }

    fn record(&mut self, index: usize, bytes: u64, size: u64) {
        let (previous, planned) = &mut self.files[index];
        if bytes < *previous {
            return;
        }
        // Open-time attributes supersede the scan. Unknown or growing files
        // must still account for every byte received.
        let size = size.max(bytes);
        self.transferred += u128::from(bytes - *previous);
        self.total = self.total - u128::from(*planned) + u128::from(size);
        (*previous, *planned) = (bytes, size);
    }

    fn skip(&mut self, index: usize) {
        let (bytes, _) = self.files[index];
        self.record(index, bytes, bytes);
    }

    fn publish(&self, summary: &mut TransferJobSummary) {
        summary.transferred_bytes = u64::try_from(self.transferred).unwrap_or(u64::MAX);
        summary.total_bytes = u64::try_from(self.total).unwrap_or(u64::MAX);
    }
}

pub(super) fn download_targets(
    remote_paths: &[String],
    local_directory: &str,
) -> Result<Vec<DownloadTarget>, AppError> {
    if remote_paths.is_empty()
        || remote_paths.len() > MAX_DOWNLOAD_FILES
        || !valid_local_path(local_directory)
    {
        return Err(AppError::Validation("批量下载参数无效".to_owned()));
    }
    let mut names = HashSet::new();
    remote_paths
        .iter()
        .map(|remote_path| {
            let remote_path = normalize_remote_path(remote_path)?;
            let name = remote_path.rsplit('/').next().unwrap_or_default();
            if !valid_download_name(name) {
                return Err(AppError::Validation(format!(
                    "文件名无法保存到本地：{name}"
                )));
            }
            #[cfg(windows)]
            let name_key = name.to_lowercase();
            #[cfg(not(windows))]
            let name_key = name.to_owned();
            if !names.insert(name_key) {
                return Err(AppError::Validation("下载文件的本地名称重复".to_owned()));
            }
            let local_path = Path::new(local_directory).join(name);
            let local_path = local_path
                .to_str()
                .ok_or_else(|| AppError::Validation("本地保存路径无效".to_owned()))?;
            if !valid_local_path(local_path) {
                return Err(AppError::Validation("本地保存路径无效".to_owned()));
            }
            Ok((remote_path, local_path.to_owned()))
        })
        .collect()
}

pub(super) fn valid_download_name(name: &str) -> bool {
    if name.is_empty() || name.contains(['\\', '/', ':']) || name.chars().any(char::is_control) {
        return false;
    }
    let mut components = Path::new(name).components();
    if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
        return false;
    }
    #[cfg(windows)]
    {
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if name.ends_with(['.', ' '])
            || name.contains(['<', '>', '"', '|', '?', '*'])
            || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && matches!(stem.as_bytes()[3], b'1'..=b'9'))
        {
            return false;
        }
    }
    true
}

pub(super) async fn acquire_download_slot(
    job: &TransferJob,
    slots: Arc<Semaphore>,
) -> Option<OwnedSemaphorePermit> {
    if job.cancellation.is_cancelled() {
        return None;
    }
    let permit = tokio::select! {
        _ = job.cancellation.cancelled() => return None,
        permit = slots.acquire_owned() => permit.ok()?,
    };
    if job.cancellation.is_cancelled() {
        return None;
    }
    Some(permit)
}

// The file stays assigned to its worker while the prompt is open. Once the
// user accepts, show it as queued if another connection took the free slot.
pub(super) async fn reserve_overwrite(
    job: &TransferJob,
    slots: Arc<Semaphore>,
) -> Option<OwnedSemaphorePermit> {
    if job.cancellation.is_cancelled() {
        return None;
    }
    if let Ok(permit) = slots.clone().try_acquire_owned() {
        return Some(permit);
    }
    job.update(|s| {
        s.active_count -= 1;
        s.queued_count += 1;
    })
    .await;
    let permit = acquire_download_slot(job, slots).await?;
    job.update(|s| {
        s.queued_count -= 1;
        s.active_count += 1;
    })
    .await;
    Some(permit)
}

pub(super) enum DownloadOutcome {
    Downloaded,
    Skipped,
    Failed(String),
    CleanupRequired { cancelled: bool, message: String },
    Cancelled,
}

pub(super) async fn run_download_queue<F, Fut>(
    job: Arc<TransferJob>,
    slots: Arc<Semaphore>,
    targets: Vec<PlannedDownload>,
    download: F,
) where
    F: Fn(usize, DownloadTarget, OwnedSemaphorePermit) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = DownloadOutcome> + Send,
{
    let progress = BatchProgress::new(targets.iter().map(|t| t.2));
    job.update(|s| progress.publish(s)).await;
    *job.batch_progress.lock().await = progress;
    let queue = Arc::new(Mutex::new(
        targets.into_iter().enumerate().collect::<VecDeque<_>>(),
    ));
    let download = Arc::new(download);
    let mut workers = JoinSet::new();
    for _ in 0..MAX_CONCURRENT_DOWNLOADS {
        let job = job.clone();
        let slots = slots.clone();
        let queue = queue.clone();
        let download = download.clone();
        workers.spawn(async move {
            loop {
                let Some((index, (remote_path, local_path, _))) = queue.lock().await.pop_front()
                else {
                    return;
                };
                let Some(permit) = acquire_download_slot(&job, slots.clone()).await else {
                    return;
                };
                let name = remote_file_name(&remote_path);
                job.update(|summary| {
                    summary.queued_count = summary.queued_count.saturating_sub(1);
                    summary.active_count += 1;
                    if summary.conflict_id.is_none() {
                        summary.file_name = name.clone();
                    }
                })
                .await;
                let outcome = if job.cancellation.is_cancelled() {
                    DownloadOutcome::Cancelled
                } else {
                    download(index, (remote_path, local_path), permit).await
                };
                let mut progress = job.batch_progress.lock().await;
                job.update(|summary| {
                    match outcome {
                        DownloadOutcome::Downloaded => summary.downloaded += 1,
                        DownloadOutcome::Skipped => {
                            progress.skip(index);
                            progress.publish(summary);
                            summary.skipped += 1;
                        }
                        DownloadOutcome::CleanupRequired { cancelled, message } => {
                            record_recovery_notice(summary, format!("{name}: {message}"));
                            if cancelled {
                                return;
                            }
                            summary.failed += 1;
                        }
                        DownloadOutcome::Failed(error) => {
                            summary.failed += 1;
                            summary
                                .message
                                .get_or_insert_with(|| format!("{name}: {error}"));
                        }
                        // A cancelled file may still be queued for retry.
                        // finish_cancelled resets both counters after all workers exit.
                        DownloadOutcome::Cancelled => return,
                    }
                    summary.active_count -= 1;
                    summary.details.processed_items += 1;
                    summary.batch_index += 1;
                })
                .await;
            }
        });
    }
    let mut worker_failed = false;
    while let Some(result) = workers.join_next().await {
        if let Err(error) = result {
            worker_failed = true;
            job.cancellation.cancel();
            job.update(|summary| {
                summary.failed += 1;
                summary.message = Some(format!("下载任务异常：{error}"));
            })
            .await;
        }
    }
    if !worker_failed && job.interrupted_batch().await {
        finish_cancelled(&job).await;
    } else {
        job.update(|summary| {
            summary.active_count = 0;
            summary.queued_count = 0;
            summary.conflict_id = None;
            summary.state = if worker_failed
                || (summary.failed > 0
                    && summary.downloaded == 0
                    && summary.details.completed_directories == 0)
            {
                TransferJobState::Failed
            } else {
                TransferJobState::Completed
            };
            if summary.skipped > 0 || summary.failed > 0 {
                let counts = if job.english {
                    format!(
                        "Downloaded {} · Skipped {} · Failed {}",
                        summary.downloaded, summary.skipped, summary.failed
                    )
                } else {
                    format!(
                        "下载结束：成功 {}，跳过 {}，失败 {}",
                        summary.downloaded, summary.skipped, summary.failed
                    )
                };
                summary.message = Some(match summary.message.take() {
                    Some(message) if job.english => format!("{counts}\n{message}"),
                    Some(message) => format!("{counts}；{message}"),
                    None => counts,
                });
            }
        })
        .await;
    }
}

pub(super) async fn download_one(
    manager: ConnectionManager,
    job: Arc<TransferJob>,
    connection_id: String,
    index: usize,
    (remote_path, local_path): DownloadTarget,
    root: std::path::PathBuf,
    mut permit: OwnedSemaphorePermit,
) -> DownloadOutcome {
    let mut guard = DownloadGuard::default();
    let Some(relative) = Path::new(&local_path)
        .parent()
        .and_then(|p| p.strip_prefix(&root).ok())
    else {
        return DownloadOutcome::Failed("本地目标越界".into());
    };
    loop {
        if job.cancellation.is_cancelled() {
            return DownloadOutcome::Cancelled;
        }
        // A directory can change while the user decides or a retry is queued.
        if let Err(e) =
            crate::services::local_files::resolve_download_directory(&root, relative, false).await
        {
            return DownloadOutcome::Failed(e.to_string());
        }
        let transfer_id = Uuid::new_v4().to_string();
        job.batch_transfers
            .lock()
            .await
            .insert(transfer_id.clone(), index);
        let (reporter, task) = batch_reporter(job.clone(), transfer_id.clone());
        let result = manager
            .download_file_reported(
                &connection_id,
                &transfer_id,
                &remote_path,
                relative.components().count().max(1),
                &local_path,
                &mut guard,
                reporter,
            )
            .await;
        let _ = task.await;
        job.batch_transfers.lock().await.remove(&transfer_id);
        match result {
            Ok(TransferOutcome::Committed) => return DownloadOutcome::Downloaded,
            Ok(TransferOutcome::CleanupRequired(notice)) => {
                return DownloadOutcome::CleanupRequired {
                    cancelled: notice.cancelled(),
                    message: notice.message(job.english),
                };
            }
            Ok(TransferOutcome::Cancelled) => return DownloadOutcome::Cancelled,
            Err(_) if job.cancellation.is_cancelled() => return DownloadOutcome::Cancelled,
            Err(AppError::Conflict(_)) if !guard.overwrite => {
                let slots = permit.semaphore().clone();
                drop(permit);
                let decision = resolve_batch_conflict(
                    &manager,
                    &job,
                    &connection_id,
                    &remote_path,
                    &transfer_id,
                )
                .await;
                match decision {
                    TransferConflictDecision::Overwrite => {
                        let Some(next) = reserve_overwrite(&job, slots).await else {
                            return DownloadOutcome::Cancelled;
                        };
                        permit = next;
                        guard.overwrite = true;
                    }
                    TransferConflictDecision::Skip => return DownloadOutcome::Skipped,
                    TransferConflictDecision::Cancel => return DownloadOutcome::Cancelled,
                }
            }
            Err(error) => return DownloadOutcome::Failed(error.to_string()),
        }
    }
}

async fn resolve_batch_conflict(
    manager: &ConnectionManager,
    job: &TransferJob,
    connection_id: &str,
    remote_path: &str,
    conflict_id: &str,
) -> TransferConflictDecision {
    // 同一批次一次只展示一个覆盖确认；其他文件仍可继续下载。
    let _conflict = job.batch_conflict.lock().await;
    if job.cancellation.is_cancelled() {
        return TransferConflictDecision::Cancel;
    }
    job.update(|summary| {
        summary.state = TransferJobState::WaitingForConflict;
        summary.file_name = remote_file_name(remote_path);
        summary.conflict_id = Some(conflict_id.to_owned());
    })
    .await;
    let decision = wait_for_conflict_decision(manager, job, connection_id).await;
    if matches!(decision, TransferConflictDecision::Cancel) {
        // Wake queued retries before permitting another worker to show a prompt.
        job.cancellation.cancel();
    }
    job.update(|summary| {
        summary.conflict_id = None;
    })
    .await;
    decision
}

fn batch_reporter(
    job: Arc<TransferJob>,
    transfer_id: String,
) -> (TransferReporter, tokio::task::JoinHandle<()>) {
    let cancellation = job.cancellation.clone();
    let (sender, mut receiver) = watch::channel(None);
    let task = tokio::spawn(async move {
        while receiver.changed().await.is_ok() {
            let event = receiver.borrow_and_update().clone();
            if let Some(event) = event {
                apply_batch_progress(&job, &transfer_id, event).await;
            }
        }
    });
    (
        TransferReporter::new(move |event| {
            sender.send_replace(Some(event));
        })
        .with_cancellation(cancellation),
        task,
    )
}

async fn apply_batch_progress(job: &TransferJob, transfer_id: &str, event: TransferEvent) {
    let Some(index) = job.batch_transfers.lock().await.get(transfer_id).copied() else {
        return;
    };
    let (bytes, total) = progress_bytes(event);
    let mut progress = job.batch_progress.lock().await;
    progress.record(index, bytes, total);
    job.update(|summary| {
        if !summary.state.is_terminal() {
            progress.publish(summary);
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::mpsc;

    fn download_job(total: u32) -> Arc<TransferJob> {
        Arc::new(TransferJob::new(TransferJobSummary {
            details: Default::default(),
            job_id: Uuid::new_v4().to_string(),
            runtime_id: Uuid::new_v4().to_string(),
            connection_id: Uuid::new_v4().to_string(),
            direction: TransferJobDirection::Download,
            file_name: "0.txt".to_owned(),
            batch_index: 0,
            batch_total: total,
            transferred_bytes: 0,
            total_bytes: 0,
            state: TransferJobState::Running,
            message: None,
            uploaded: 0,
            downloaded: 0,
            skipped: 0,
            failed: 0,
            active_count: 0,
            queued_count: total,
            conflict_id: None,
        }))
    }

    fn targets(total: usize) -> Vec<PlannedDownload> {
        (0..total)
            .map(|index| (format!("/test/{index}.txt"), format!("unused-{index}"), 0))
            .collect()
    }

    #[tokio::test]
    async fn 七个文件仅启动五个并在空位出现时按顺序补位且失败不阻断队列() {
        let job = download_job(7);
        let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS));
        let gate = Arc::new(Semaphore::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (started, mut starts) = mpsc::unbounded_channel();
        let worker_gate = gate.clone();
        let worker_peak = peak.clone();
        let runner = tokio::spawn(run_download_queue(
            job.clone(),
            slots,
            targets(7),
            move |index, _, permit| {
                let gate = worker_gate.clone();
                let active = active.clone();
                let peak = worker_peak.clone();
                let started = started.clone();
                async move {
                    let _permit = permit;
                    let count = active.fetch_add(1, Ordering::AcqRel) + 1;
                    peak.fetch_max(count, Ordering::AcqRel);
                    started.send(index).unwrap();
                    gate.acquire().await.unwrap().forget();
                    active.fetch_sub(1, Ordering::AcqRel);
                    if index == 1 {
                        DownloadOutcome::Failed("permission denied".to_owned())
                    } else {
                        DownloadOutcome::Downloaded
                    }
                }
            },
        ));
        let mut first = Vec::new();
        for _ in 0..5 {
            first.push(
                tokio::time::timeout(Duration::from_secs(2), starts.recv())
                    .await
                    .unwrap()
                    .unwrap(),
            );
        }
        first.sort_unstable();
        assert_eq!(first, vec![0, 1, 2, 3, 4]);
        assert!(
            tokio::time::timeout(Duration::from_millis(80), starts.recv())
                .await
                .is_err()
        );
        let snapshot = job.snapshot().await;
        assert_eq!((snapshot.active_count, snapshot.queued_count), (5, 2));
        assert_eq!(snapshot.batch_index, 0);
        gate.add_permits(1);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), starts.recv())
                .await
                .unwrap(),
            Some(5)
        );
        assert_eq!(job.snapshot().await.queued_count, 1);
        gate.add_permits(6);
        tokio::time::timeout(Duration::from_secs(2), runner)
            .await
            .unwrap()
            .unwrap();
        let snapshot = job.snapshot().await;
        assert_eq!(
            (
                snapshot.downloaded,
                snapshot.failed,
                snapshot.queued_count,
                snapshot.active_count
            ),
            (6, 1, 0, 0)
        );
        assert_eq!(snapshot.state, TransferJobState::Completed);
        assert_eq!(snapshot.batch_index, 7);
        assert_eq!(peak.load(Ordering::Acquire), 5);
    }

    #[tokio::test]
    async fn 多个会话共享五个下载名额() {
        let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS));
        let gate = Arc::new(Semaphore::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (started, mut starts) = mpsc::unbounded_channel();
        let mut runners = Vec::new();
        for _ in 0..2 {
            let gate = gate.clone();
            let active = active.clone();
            let peak = peak.clone();
            let started = started.clone();
            runners.push(tokio::spawn(run_download_queue(
                download_job(6),
                slots.clone(),
                targets(6),
                move |_, _, permit| {
                    let gate = gate.clone();
                    let active = active.clone();
                    let peak = peak.clone();
                    let started = started.clone();
                    async move {
                        let _permit = permit;
                        peak.fetch_max(active.fetch_add(1, Ordering::AcqRel) + 1, Ordering::AcqRel);
                        started.send(()).unwrap();
                        gate.acquire().await.unwrap().forget();
                        active.fetch_sub(1, Ordering::AcqRel);
                        DownloadOutcome::Downloaded
                    }
                },
            )));
        }
        for _ in 0..5 {
            tokio::time::timeout(Duration::from_secs(2), starts.recv())
                .await
                .unwrap()
                .unwrap();
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(80), starts.recv())
                .await
                .is_err()
        );
        gate.add_permits(12);
        for runner in runners {
            tokio::time::timeout(Duration::from_secs(2), runner)
                .await
                .unwrap()
                .unwrap();
        }
        assert_eq!(peak.load(Ordering::Acquire), 5);
    }

    #[tokio::test]
    async fn 取消批次会停止活动文件且不会启动排队文件() {
        let job = download_job(7);
        let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS));
        let (started, mut starts) = mpsc::unbounded_channel();
        let worker_job = job.clone();
        let runner = tokio::spawn(run_download_queue(
            job.clone(),
            slots.clone(),
            targets(7),
            move |index, _, permit| {
                let started = started.clone();
                let job = worker_job.clone();
                async move {
                    let _permit = permit;
                    started.send(index).unwrap();
                    job.cancellation.cancelled().await;
                    DownloadOutcome::Cancelled
                }
            },
        ));
        for _ in 0..5 {
            tokio::time::timeout(Duration::from_secs(2), starts.recv())
                .await
                .unwrap()
                .unwrap();
        }
        job.cancellation.cancel();
        tokio::time::timeout(Duration::from_secs(2), runner)
            .await
            .unwrap()
            .unwrap();
        assert!(starts.recv().await.is_none());
        let snapshot = job.snapshot().await;
        assert_eq!(snapshot.state, TransferJobState::Cancelled);
        assert_eq!(snapshot.details.processed_items, 0);
        assert_eq!(
            (
                snapshot.active_count,
                snapshot.queued_count,
                snapshot.failed
            ),
            (0, 0, 0)
        );
        assert_eq!(slots.available_permits(), 5);
    }

    #[tokio::test]
    async fn 取消等待其他批次的任务能立即退出且不占用下载名额() {
        let job = download_job(7);
        let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS));
        let held = slots.clone().acquire_many_owned(5).await.unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let worker_calls = calls.clone();
        let runner = tokio::spawn(run_download_queue(
            job.clone(),
            slots.clone(),
            targets(7),
            move |_, _, _| {
                worker_calls.fetch_add(1, Ordering::AcqRel);
                async { DownloadOutcome::Downloaded }
            },
        ));
        job.cancellation.cancel();
        tokio::time::timeout(Duration::from_secs(2), runner)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(calls.load(Ordering::Acquire), 0);
        assert_eq!(job.snapshot().await.state, TransferJobState::Cancelled);
        drop(held);
        assert_eq!(slots.available_permits(), 5);
    }

    #[tokio::test]
    async fn 进度汇总所有文件且迟到进度和终态不会回退() {
        let job = download_job(2);
        *job.batch_progress.lock().await = BatchProgress::new([100, 50].into_iter());
        job.batch_transfers
            .lock()
            .await
            .extend([("one".to_owned(), 0), ("two".to_owned(), 1)]);
        let event = |id: &str, bytes, total| TransferEvent::Progress {
            transfer_id: id.to_owned(),
            transferred_bytes: bytes,
            total_bytes: total,
        };
        apply_batch_progress(&job, "one", event("one", 50, 100)).await;
        apply_batch_progress(&job, "two", event("two", 30, 50)).await;
        apply_batch_progress(&job, "one", event("one", 10, 100)).await;
        let snapshot = job.snapshot().await;
        assert_eq!(
            (snapshot.transferred_bytes, snapshot.total_bytes),
            (80, 150)
        );
        job.batch_transfers.lock().await.remove("one");
        apply_batch_progress(&job, "one", event("one", 100, 100)).await;
        job.update(|summary| summary.state = TransferJobState::Completed)
            .await;
        apply_batch_progress(&job, "two", event("two", 50, 50)).await;
        assert_eq!(job.snapshot().await.transferred_bytes, 80);
    }

    #[test]
    fn batch_bytes_adjust_one_file_without_recounting_other_entries() {
        let mut p = BatchProgress::new([0, 20, 30].into_iter());
        p.record(0, 4, 0);
        p.record(1, 8, 15);
        p.record(1, 3, 20); // delayed sample from the old length
        assert_eq!((p.transferred, p.total), (12, 49));
        p.record(1, 17, 15);
        p.record(1, 17, 15);
        p.skip(2);
        assert_eq!((p.transferred, p.total), (21, 21));
    }

    #[tokio::test]
    async fn saturated_batch_size_recovers_after_skip() {
        let mut p = BatchProgress::new([u64::MAX, 13].into_iter());
        let mut summary = download_job(2).snapshot().await;
        p.publish(&mut summary);
        assert_eq!(summary.total_bytes, u64::MAX);
        p.skip(0);
        p.record(1, 7, 13);
        p.publish(&mut summary);
        assert_eq!((summary.transferred_bytes, summary.total_bytes), (7, 13));
    }

    #[test]
    fn ten_thousand_files_have_a_stable_denominator() {
        let mut p = BatchProgress::new((0..MAX_DOWNLOAD_FILES).map(|_| 1024));
        for i in (0..MAX_DOWNLOAD_FILES).rev() {
            p.record(i, 1, 1024);
            p.record(i, 1024, 1024);
            assert_eq!(p.total, 10_240_000);
        }
        assert_eq!(p.transferred, p.total);
    }

    #[tokio::test]
    async fn 同时出现的覆盖冲突逐个确认且批次进度不改变冲突标识() {
        let job = download_job(7);
        let manager = ConnectionManager::new(&std::env::temp_dir());
        let service = TransferJobService::default();
        service
            .jobs
            .lock()
            .await
            .insert(job.snapshot().await.job_id.clone(), job.clone());
        let (events, mut updates) = mpsc::unbounded_channel();
        job.attach(Channel::new(move |body| {
            events.send(serde_json::to_value(body).unwrap()).unwrap();
            Ok(())
        }))
        .await
        .unwrap();
        let mut tasks = Vec::new();
        for id in ["first", "second"] {
            let job = job.clone();
            let manager = manager.clone();
            tasks.push(tokio::spawn(async move {
                resolve_batch_conflict(&manager, &job, "unused", &format!("/{id}.txt"), id).await
            }));
        }
        let mut seen = HashSet::new();
        for decision in [
            TransferConflictDecision::Skip,
            TransferConflictDecision::Overwrite,
        ] {
            let conflict = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let event = updates.recv().await.unwrap();
                    let job = &event["job"];
                    if job["state"] == "waitingForConflict"
                        && job["conflictId"]
                            .as_str()
                            .is_some_and(|id| !seen.contains(id))
                    {
                        break job.clone();
                    }
                }
            })
            .await
            .unwrap();
            seen.insert(conflict["conflictId"].as_str().unwrap().to_owned());
            job.update(|summary| {
                summary.batch_index = 3;
                summary.downloaded = 3;
            })
            .await;
            assert_eq!(
                job.snapshot().await.conflict_id.as_deref(),
                conflict["conflictId"].as_str()
            );
            service
                .resolve_conflict(conflict["jobId"].as_str().unwrap(), decision)
                .await
                .unwrap();
        }
        for task in tasks {
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap();
        }
        assert_eq!(seen.len(), 2);
        assert_eq!(job.snapshot().await.conflict_id, None);
    }

    #[test]
    fn 本地目标拒绝路径逃逸重复名称和无效批次但保留中文及空格() {
        let directory = std::env::temp_dir().join("fstty downloads");
        let directory = directory.to_str().unwrap();
        let targets = download_targets(&["/srv/测试 文件.txt".to_owned()], directory).unwrap();
        assert_eq!(
            Path::new(&targets[0].1).parent(),
            Some(Path::new(directory))
        );
        for paths in [
            vec![],
            vec!["/".to_owned()],
            vec!["/srv/..\\escape.txt".to_owned()],
            vec!["/srv/C:escape.txt".to_owned()],
            vec!["/one/same.txt".to_owned(), "/two/same.txt".to_owned()],
        ] {
            assert!(download_targets(&paths, directory).is_err());
        }
        assert!(download_targets(&["/srv/file.txt".to_owned()], "relative").is_err());
        #[cfg(windows)]
        for name in [
            "CON",
            "nul.txt",
            "COM1.txt",
            "LPT9",
            "file.",
            "file ",
            "ads:secret",
        ] {
            assert!(download_targets(&[format!("/srv/{name}")], directory).is_err());
        }
    }
}
