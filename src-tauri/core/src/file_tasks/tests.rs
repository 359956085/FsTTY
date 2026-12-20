use super::*;
use crate::models::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<Operation>>,
    order: Mutex<Vec<String>>,
    commands: Mutex<Vec<(String, Option<TransferConflictDecision>)>>,
    start_gate: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    ack_gate: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    ack_fail: AtomicBool,
    start_fail: AtomicBool,
    next: AtomicU32,
    tx: Mutex<Option<watch::Sender<TransferJobSummary>>>,
}
impl Store for Fake {
    fn start(
        &self,
        t: Target,
        op: Operation,
    ) -> FutureResult<'_, watch::Receiver<TransferJobSummary>> {
        Box::pin(async move {
            let direction = if matches!(op, Operation::Upload { .. }) {
                TransferJobDirection::Upload
            } else {
                TransferJobDirection::Download
            };
            self.calls.lock().unwrap().push(op);
            self.order.lock().unwrap().push("start".into());
            let gate = self.start_gate.lock().unwrap().take();
            if let Some(g) = gate {
                g.await.unwrap();
            }
            if self.start_fail.load(Ordering::Acquire) {
                return Err(AppError::Connection("submit failed".into()));
            }
            let id = self.next.fetch_add(1, Ordering::AcqRel) + 1;
            let mut j = summary(&t);
            j.job_id = format!("job-{id}");
            j.direction = direction;
            let (tx, rx) = watch::channel(j);
            *self.tx.lock().unwrap() = Some(tx);
            Ok(rx)
        })
    }
    fn acknowledge(&self, id: String) -> FutureResult<'_, ()> {
        Box::pin(async move {
            self.order.lock().unwrap().push(format!("ack-{id}"));
            let gate = self.ack_gate.lock().unwrap().take();
            if let Some(g) = gate {
                g.await.unwrap()
            }
            if self.ack_fail.load(Ordering::Acquire) {
                Err(AppError::Busy("cleanup unconfirmed".into()))
            } else {
                Ok(())
            }
        })
    }
    fn control(
        &self,
        id: String,
        d: Option<(String, TransferConflictDecision)>,
    ) -> FutureResult<'_, ()> {
        Box::pin(async move {
            self.commands
                .lock()
                .unwrap()
                .push((id, d.map(|(_, action)| action)));
            Ok(())
        })
    }
}
fn target() -> Target {
    Target {
        tab: uuid::Uuid::new_v4(),
        generation: 1,
        connection: "live".into(),
    }
}
fn operation() -> Operation {
    Operation::Upload {
        directory: "/out".into(),
        paths: vec!["local".into()],
    }
}
fn download() -> Operation {
    Operation::Download {
        remote_path: "/file".into(),
        local_path: "local".into(),
    }
}
fn summary(t: &Target) -> TransferJobSummary {
    TransferJobSummary {
        details: Default::default(),
        job_id: String::new(),
        runtime_id: t.tab.to_string(),
        connection_id: t.connection.clone(),
        direction: TransferJobDirection::Upload,
        file_name: "file".into(),
        batch_index: 1,
        batch_total: 1,
        transferred_bytes: 0,
        total_bytes: 5,
        state: TransferJobState::Running,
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
fn controller() -> (Controller, Arc<Fake>, Target) {
    let f = Arc::new(Fake::default());
    (
        Controller::new(f.clone(), tokio::runtime::Handle::current()),
        f,
        target(),
    )
}

#[test]
fn empty_directory_and_permission_progress_uses_items_and_completes_without_bytes() {
    let mut j = summary(&target());
    j.total_bytes = 0;
    assert_eq!(progress::fraction(&j), 0.);
    j.details.item_total = 4;
    j.details.processed_items = 1;
    assert_eq!(progress::fraction(&j), 0.25);
    j.total_bytes = 8;
    j.transferred_bytes = 6;
    assert_eq!(progress::fraction(&j), 0.75);
    j.direction = TransferJobDirection::Permissions;
    j.state = TransferJobState::Cancelled;
    assert_eq!(progress::fraction(&j), 0.25);
    j.details.processed_items = 7;
    assert_eq!(progress::fraction(&j), 1.);
    j.direction = TransferJobDirection::Download;
    j.state = TransferJobState::Completed;
    j.details = Default::default();
    j.total_bytes = 0;
    j.transferred_bytes = 0;
    assert_eq!(progress::fraction(&j), 1.);
}

#[test]
fn download_reserves_the_last_percent_for_completion() {
    let mut j = summary(&target());
    j.direction = TransferJobDirection::Download;
    j.total_bytes = 1000;
    j.transferred_bytes = 999;
    assert_eq!(progress::fraction(&j), 0.99);
    j.transferred_bytes = 1000;
    for state in [
        TransferJobState::WaitingForConflict,
        TransferJobState::Running,
        TransferJobState::Failed,
        TransferJobState::Cancelled,
    ] {
        j.state = state;
        assert_eq!(progress::fraction(&j), 0.99);
    }
    j.state = TransferJobState::Completed;
    assert_eq!(progress::fraction(&j), 1.);
}

#[test]
fn rate_uses_recent_deltas_and_expires_on_idle_or_detached_views() {
    use std::time::{Duration, Instant};
    let mut rate = progress::Rate::default();
    let start = Instant::now();
    let mut j = summary(&target());
    let mut sample = |ms, bytes| {
        j.transferred_bytes = bytes;
        rate.sample(&j, start + Duration::from_millis(ms))
    };
    assert_eq!(sample(0, 0), Some(0));
    assert_eq!(sample(5, 128), Some(0));
    assert_eq!(sample(500, 512), Some(1024));
    assert_eq!(sample(1000, 1024), Some(1024));
    assert_eq!(sample(1500, 2048), Some(1536));
    assert_eq!(sample(2999, 2048), Some(1536));
    assert_eq!(sample(3000, 2048), Some(0));
    assert_eq!(sample(8000, 1_000_000), Some(0));
    assert_eq!(sample(8500, 1_000_512), Some(1024));
    assert_eq!(sample(8600, 8), Some(0));
}

#[test]
fn upload_file_boundaries_conflicts_and_scanning_reset_rate_but_batch_downloads_accumulate() {
    use std::time::{Duration, Instant};
    for direction in [TransferJobDirection::Upload, TransferJobDirection::Download] {
        let mut rate = progress::Rate::default();
        let mut now = Instant::now();
        let mut sample = |j: &TransferJobSummary| {
            now += Duration::from_millis(500);
            rate.sample(j, now)
        };
        let mut j = summary(&target());
        j.direction = direction;
        j.details.phase = Some("scanning".into());
        assert_eq!(sample(&j), None);
        j.details.phase = Some("transferring".into());
        assert_eq!(sample(&j), Some(0));
        j.transferred_bytes = 512;
        assert_eq!(sample(&j), Some(1024));
        j.file_name = "second".into();
        j.batch_index += 1;
        j.transferred_bytes = 1024;
        assert_eq!(
            sample(&j),
            Some(if direction == TransferJobDirection::Download {
                1024
            } else {
                0
            })
        );
        j.state = TransferJobState::WaitingForConflict;
        assert_eq!(sample(&j), None);
        j.state = TransferJobState::Running;
        assert_eq!(sample(&j), Some(0));
        j.state = TransferJobState::Completed;
        assert_eq!(sample(&j), None);
        j.state = TransferJobState::Running;
        j.direction = TransferJobDirection::Permissions;
        assert_eq!(sample(&j), None);
    }
}

#[tokio::test]
async fn presentation_is_bound_to_the_live_target_and_new_job() {
    let (c, f, t) = controller();
    start(&c, &t, operation()).await;
    let first = c.view(&t).unwrap();
    assert!(!first.single_download);
    let mut stale = t.clone();
    stale.generation += 1;
    assert!(c.view(&stale).is_none());
    update(&f, |j| j.state = TransferJobState::Completed);
    assert_eq!(c.view(&t).unwrap().bytes_per_second, None);
    start(&c, &t, download()).await;
    let next = c.view(&t).unwrap();
    assert_ne!(next.summary.job_id, first.summary.job_id);
    assert!(next.single_download);
    assert_eq!(next.bytes_per_second, Some(0));
    assert_eq!(next.fraction, 0.);
}
async fn until(mut f: impl FnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !f() {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
}
async fn start(c: &Controller, t: &Target, op: Operation) {
    let mut s = c.begin(t.clone(), op).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), s.wait())
        .await
        .unwrap()
        .unwrap();
}
fn update(f: &Fake, mut change: impl FnMut(&mut TransferJobSummary)) {
    let tx = f.tx.lock().unwrap();
    let tx = tx.as_ref().unwrap();
    let mut j = tx.borrow().clone();
    change(&mut j);
    tx.send(j).unwrap();
}
#[tokio::test]
async fn remote_changes_refresh_once_across_views_and_only_for_the_original_connection() {
    let (c, f, t) = controller();
    let restored = c.clone();
    let mut other = t.clone();
    other.generation += 1;
    for state in [
        TransferJobState::Cancelled,
        TransferJobState::Failed,
        TransferJobState::Completed,
    ] {
        start(&c, &t, operation()).await;
        assert!(!c.take_remote_refresh(&t));
        update(&f, |j| j.state = TransferJobState::WaitingForConflict);
        assert!(!restored.take_remote_refresh(&t));
        update(&f, |j| j.state = state);
        assert!(!c.take_remote_refresh(&other));
        assert!(restored.take_remote_refresh(&t));
        assert!(!c.take_remote_refresh(&t));
        assert_eq!(c.job(&t).unwrap().0.state, state);
    }
    start(
        &c,
        &t,
        Operation::Permissions {
            paths: vec!["/dir".into()],
            recursive: true,
            file_patch: PermissionPatch { mask: 0, value: 0 },
            directory_patch: PermissionPatch {
                mask: 0o100,
                value: 0o100,
            },
        },
    )
    .await;
    update(&f, |j| j.state = TransferJobState::Cancelled);
    assert!(restored.take_remote_refresh(&t));
    assert!(!c.take_remote_refresh(&t));
    for op in [
        download(),
        Operation::DownloadBatch {
            remote_paths: vec!["/dir".into()],
            local_directory: "out".into(),
        },
    ] {
        start(&c, &t, op).await;
        update(&f, |j| j.state = TransferJobState::Completed);
        assert!(!restored.take_remote_refresh(&t));
    }
}
#[tokio::test]
async fn unclaimed_remote_changes_survive_a_following_download_before_the_next_frame() {
    let (c, f, t) = controller();
    for state in [
        TransferJobState::Completed,
        TransferJobState::Cancelled,
        TransferJobState::Failed,
    ] {
        start(&c, &t, operation()).await;
        update(&f, |j| j.state = state);
        start(&c, &t, download()).await;
        let restored = c.clone();
        assert!(restored.take_remote_refresh(&t));
        assert!(!c.take_remote_refresh(&t));
        update(&f, |j| j.state = TransferJobState::Completed);
        assert!(!c.take_remote_refresh(&t));
    }
}

#[tokio::test]
async fn a_running_mutation_does_not_delay_a_prior_refresh_or_lose_its_own() {
    let (c, f, t) = controller();
    start(&c, &t, operation()).await;
    update(&f, |j| j.state = TransferJobState::Completed);
    start(
        &c,
        &t,
        Operation::Permissions {
            paths: vec!["/out".into()],
            recursive: true,
            file_patch: PermissionPatch {
                mask: 0o200,
                value: 0,
            },
            directory_patch: PermissionPatch { mask: 0, value: 0 },
        },
    )
    .await;
    assert!(c.take_remote_refresh(&t));
    assert!(!c.take_remote_refresh(&t));
    update(&f, |j| j.state = TransferJobState::Cancelled);
    assert!(c.take_remote_refresh(&t));
    assert!(!c.take_remote_refresh(&t));
}

#[tokio::test]
async fn multiple_unseen_terminal_mutations_coalesce_across_replacements() {
    let (c, f, t) = controller();
    for op in [operation(), download(), operation(), download()] {
        start(&c, &t, op).await;
        update(&f, |j| j.state = TransferJobState::Completed);
    }
    assert!(c.take_remote_refresh(&t));
    assert!(!c.take_remote_refresh(&t));
}

#[tokio::test]
async fn startup_is_synchronously_exclusive_and_survives_dropped_ui_observer() {
    let (c, f, t) = controller();
    let (tx, rx) = tokio::sync::oneshot::channel();
    *f.start_gate.lock().unwrap() = Some(rx);
    let observer = c.begin(t.clone(), operation()).unwrap();
    assert!(!c.available(&t));
    assert!(c.begin(t.clone(), download()).is_err());
    drop(observer);
    tx.send(()).unwrap();
    until(|| c.job(&t).is_some()).await;
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    assert!(!c.available(&t));
    let restored = c.clone();
    drop(c);
    assert_eq!(restored.job(&t).unwrap().0.job_id, "job-1");
}
#[tokio::test]
async fn switching_direction_waits_for_previous_worker_acknowledgement() {
    let (c, f, t) = controller();
    start(&c, &t, operation()).await;
    update(&f, |j| j.state = TransferJobState::Cancelled);
    let (tx, rx) = tokio::sync::oneshot::channel();
    *f.ack_gate.lock().unwrap() = Some(rx);
    let mut next = c.begin(t.clone(), download()).unwrap();
    until(|| f.order.lock().unwrap().len() == 2).await;
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    assert!(c.job(&t).unwrap().1);
    assert!(next.result().is_none());
    assert!(c.take_remote_refresh(&t));
    tx.send(()).unwrap();
    next.wait().await.unwrap();
    assert!(!c.take_remote_refresh(&t));
    assert_eq!(*f.order.lock().unwrap(), ["start", "ack-job-1", "start"]);
    assert!(c.single_download(&t));
    assert_eq!(
        c.job(&t).unwrap().0.direction,
        TransferJobDirection::Download
    );
}
#[tokio::test]
async fn failed_download_after_acknowledgement_can_retry_without_acknowledging_twice() {
    let (c, f, t) = controller();
    start(&c, &t, operation()).await;
    update(&f, |j| j.state = TransferJobState::Completed);
    f.start_fail.store(true, Ordering::Release);
    let mut request = c.begin(t.clone(), download()).unwrap();
    assert!(request.wait().await.is_err());
    assert!(c.available(&t));
    assert_eq!(c.job(&t).unwrap().0.job_id, "job-1");
    f.start_fail.store(false, Ordering::Release);
    start(&c, &t, download()).await;
    assert!(c.take_remote_refresh(&t));
    assert!(!c.take_remote_refresh(&t));
    assert_eq!(
        *f.order.lock().unwrap(),
        ["start", "ack-job-1", "start", "start"]
    );
}
#[tokio::test]
async fn cleanup_failure_preserves_previous_result_and_does_not_start_new_io() {
    let (c, f, t) = controller();
    start(&c, &t, operation()).await;
    update(&f, |j| j.state = TransferJobState::Completed);
    f.ack_fail.store(true, Ordering::Release);
    let mut next = c.begin(t.clone(), download()).unwrap();
    assert!(next.wait().await.is_err());
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    assert_eq!(c.job(&t).unwrap().0.job_id, "job-1");
    assert!(c.available(&t));
    f.ack_fail.store(false, Ordering::Release);
    start(&c, &t, download()).await;
    assert_eq!(f.calls.lock().unwrap().len(), 2);
}
#[tokio::test]
async fn job_target_conflict_and_terminal_state_are_rechecked_before_control() {
    let (c, f, t) = controller();
    start(&c, &t, download()).await;
    update(&f, |j| j.state = TransferJobState::WaitingForConflict);
    assert!(!c.control(&t, "job-1", None, Some(TransferConflictDecision::Overwrite)));
    update(&f, |j| {
        j.state = TransferJobState::WaitingForConflict;
        j.conflict_id = Some("fresh".into());
    });
    let stale = Target {
        generation: 2,
        ..t.clone()
    };
    assert!(!c.control(
        &stale,
        "job-1",
        Some("fresh"),
        Some(TransferConflictDecision::Overwrite)
    ));
    assert!(!c.control(
        &t,
        "job-old",
        Some("fresh"),
        Some(TransferConflictDecision::Skip)
    ));
    assert!(!c.control(
        &t,
        "job-1",
        Some("old"),
        Some(TransferConflictDecision::Skip)
    ));
    assert!(f.commands.lock().unwrap().is_empty());
    assert!(c.control(
        &t,
        "job-1",
        Some("fresh"),
        Some(TransferConflictDecision::Overwrite)
    ));
    until(|| !c.job(&t).unwrap().1).await;
    assert_eq!(f.commands.lock().unwrap().len(), 1);
    update(&f, |j| j.state = TransferJobState::Completed);
    assert!(!c.control(&t, "job-1", None, None));
}
#[tokio::test]
async fn pruning_waits_for_terminal_state_and_never_acknowledges_live_tabs() {
    let (c, f, t) = controller();
    start(&c, &t, download()).await;
    c.prune(&[]);
    assert!(c.job(&t).is_some());
    update(&f, |j| j.state = TransferJobState::Completed);
    c.prune(&[t.tab]);
    assert!(c.job(&t).is_some());
    c.prune(&[]);
    until(|| f.order.lock().unwrap().len() == 2).await;
    assert!(c.job(&t).is_none());
    c.prune(&[]);
    assert_eq!(f.order.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn reconnected_target_does_not_acknowledge_a_previous_connection_record_or_accept_old_controls(
) {
    let (c, f, old) = controller();
    start(&c, &old, operation()).await;
    update(&f, |j| j.state = TransferJobState::Completed);
    f.ack_fail.store(true, Ordering::Release);
    let new = Target {
        generation: old.generation + 1,
        connection: "new-actual-connection".into(),
        ..old.clone()
    };
    assert!(c.available(&new));
    start(&c, &new, download()).await;
    assert_eq!(*f.order.lock().unwrap(), ["start", "start"]);
    assert_eq!(
        c.job(&new).unwrap().0.connection_id,
        "new-actual-connection"
    );
    assert!(c.job(&old).is_none());
    assert!(!c.take_remote_refresh(&new));
    assert!(!c.take_remote_refresh(&old));
    assert!(!c.control(&old, "job-1", None, None));
}
