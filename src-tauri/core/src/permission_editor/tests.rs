use super::*;
use crate::models::*;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{oneshot, watch};
type ReadReply = oneshot::Sender<Result<Vec<RemotePermissionEntry>, AppError>>;
#[derive(Default)]
struct Fake {
    reads: Mutex<Vec<ReadReply>>,
    calls: Mutex<Vec<file_tasks::Operation>>,
    fail: AtomicBool,
    tx: Mutex<Option<watch::Sender<TransferJobSummary>>>,
}
impl Store for Fake {
    fn read(&self, _: Target, _: Vec<String>) -> FutureResult<'_, Vec<RemotePermissionEntry>> {
        let (tx, rx) = oneshot::channel();
        self.reads.lock().unwrap().push(tx);
        Box::pin(async { rx.await.unwrap() })
    }
}
impl file_tasks::Store for Fake {
    fn start(
        &self,
        t: Target,
        op: file_tasks::Operation,
    ) -> FutureResult<'_, watch::Receiver<TransferJobSummary>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(op);
            if self.fail.load(Ordering::Acquire) {
                return Err(AppError::Sftp("permission denied".into()));
            }
            let (tx, rx) = watch::channel(TransferJobSummary {
                details: Default::default(),
                job_id: "permission-job".into(),
                runtime_id: t.tab.to_string(),
                connection_id: t.connection,
                direction: TransferJobDirection::Permissions,
                file_name: "/a".into(),
                batch_index: 0,
                batch_total: 0,
                transferred_bytes: 0,
                total_bytes: 0,
                state: TransferJobState::Running,
                message: None,
                uploaded: 0,
                downloaded: 0,
                active_count: 0,
                queued_count: 0,
                conflict_id: None,
                skipped: 0,
                failed: 0,
            });
            *self.tx.lock().unwrap() = Some(tx);
            Ok(rx)
        })
    }
    fn acknowledge(&self, _: String) -> FutureResult<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn control(
        &self,
        _: String,
        _: Option<(String, TransferConflictDecision)>,
    ) -> FutureResult<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}
fn target() -> Target {
    Target {
        tab: uuid::Uuid::new_v4(),
        connection: "live".into(),
        generation: 1,
    }
}
fn entry(path: &str, kind: FileKind, mode: Option<u32>) -> RemotePermissionEntry {
    RemotePermissionEntry {
        path: path.into(),
        name: path.into(),
        kind,
        mode,
        size: 0,
        owner: "1000".into(),
        group: "100".into(),
    }
}
fn setup() -> (Controller, Arc<Fake>, file_tasks::Controller, Target) {
    let f = Arc::new(Fake::default());
    let tasks = file_tasks::Controller::new(f.clone(), tokio::runtime::Handle::current());
    (
        Controller::new(f.clone(), tasks.clone(), tokio::runtime::Handle::current()),
        f,
        tasks,
        target(),
    )
}
async fn until(mut f: impl FnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !f() {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap()
}
async fn load(c: &Controller, f: &Fake, t: &Target, entries: Vec<RemotePermissionEntry>) {
    let paths = entries.iter().map(|e| e.path.clone()).collect();
    c.open(t.clone(), paths).unwrap();
    until(|| !f.reads.lock().unwrap().is_empty()).await;
    f.reads.lock().unwrap().remove(0).send(Ok(entries)).unwrap();
    until(|| !c.status().loading).await;
}
#[tokio::test]
async fn mixed_bits_preserve_untouched_and_special_modes_and_require_real_changes() {
    let (c, f, _, t) = setup();
    load(
        &c,
        &f,
        &t,
        vec![
            entry("/a", FileKind::File, Some(0o100644)),
            entry("/b", FileKind::File, Some(0o104600)),
        ],
    )
    .await;
    let s = c.status();
    assert!(!s.can_apply());
    assert_eq!(s.files.bit(&s.entries, FileKind::File, 0o040), None);
    c.bit(false, 0o040, true);
    let s = c.status();
    assert!(s.can_apply());
    assert_eq!(s.files.patch.mask, 0o040);
    assert_eq!(s.files.patch.apply(0o4600).unwrap(), 0o4640);
    c.reset(false);
    c.octal(false, "600".into());
    assert!(c.status().can_apply());
    assert_eq!(c.status().files.patch.apply(0o4644).unwrap(), 0o4600);
    c.octal(false, "888".into());
    assert!(!c.status().can_apply());
    c.octal(false, "64".into());
    assert!(!c.status().can_apply());
    c.octal(false, "".into());
    assert_eq!(c.status().files.patch.mask, 0);
    c.bit(false, 0o400, true);
    assert!(!c.status().can_apply());
}
#[tokio::test]
async fn recursion_resets_both_classes_and_can_patch_unseen_descendants() {
    let (c, f, _, t) = setup();
    load(
        &c,
        &f,
        &t,
        vec![entry("/dir", FileKind::Folder, Some(0o40755))],
    )
    .await;
    c.octal(true, "700".into());
    assert!(c.status().can_apply());
    c.recursive(true);
    let s = c.status();
    assert!(s.recursive);
    assert_eq!(s.files.patch.mask, 0);
    assert_eq!(s.directories.patch.mask, 0);
    assert!(!s.can_apply());
    c.octal(false, "640".into());
    assert!(c.status().can_apply());
    assert!(c.submit(&t));
    until(|| !c.status().open).await;
    let calls = f.calls.lock().unwrap();
    match &calls[0] {
        file_tasks::Operation::Permissions {
            paths,
            recursive,
            file_patch,
            directory_patch,
        } => {
            assert_eq!(paths, &["/dir"]);
            assert!(*recursive);
            assert_eq!(file_patch.value, 0o640);
            assert_eq!(directory_patch.mask, 0)
        }
        _ => panic!(),
    }
}
#[tokio::test]
async fn read_failure_retry_and_mismatched_response_never_enable_apply() {
    let (c, f, _, t) = setup();
    assert!(c.open(t.clone(), vec![]).is_err());
    c.open(t.clone(), vec!["/a".into()]).unwrap();
    until(|| !f.reads.lock().unwrap().is_empty()).await;
    f.reads
        .lock()
        .unwrap()
        .remove(0)
        .send(Err(AppError::Sftp("denied".into())))
        .unwrap();
    until(|| !c.status().loading).await;
    assert!(c.status().error.is_some());
    assert!(!c.status().can_apply());
    assert!(c.reload());
    until(|| !f.reads.lock().unwrap().is_empty()).await;
    f.reads
        .lock()
        .unwrap()
        .remove(0)
        .send(Ok(vec![entry("/other", FileKind::File, Some(0o644))]))
        .unwrap();
    until(|| !c.status().loading).await;
    assert!(c.status().entries.is_empty());
    assert!(!c.status().can_apply());
}
#[tokio::test]
async fn late_reads_do_not_reopen_closed_or_replaced_target() {
    let (c, f, _, t) = setup();
    c.open(t.clone(), vec!["/old".into()]).unwrap();
    until(|| !f.reads.lock().unwrap().is_empty()).await;
    let old = f.reads.lock().unwrap().remove(0);
    assert!(c.close());
    load(&c, &f, &t, vec![entry("/new", FileKind::File, Some(0o644))]).await;
    old.send(Ok(vec![entry("/old", FileKind::File, Some(0o777))]))
        .unwrap();
    tokio::task::yield_now().await;
    assert_eq!(c.status().entries[0].path, "/new");
    let mut other = t.clone();
    other.generation += 1;
    assert!(!c.bind(Some(&other)));
    assert!(!c.status().open);
    assert!(!c.submit(&t));
}
#[tokio::test]
async fn links_unknown_modes_and_invalid_bits_are_not_silently_edited() {
    let (c, f, _, t) = setup();
    load(
        &c,
        &f,
        &t,
        vec![entry("/link", FileKind::Symlink, Some(0o777))],
    )
    .await;
    c.octal(false, "000".into());
    assert!(!c.status().can_apply());
    c.close();
    load(&c, &f, &t, vec![entry("/unknown", FileKind::File, None)]).await;
    assert_eq!(
        c.status().files.common(&c.status().entries, FileKind::File),
        None
    );
    c.bit(false, 0o4000, true);
    assert_eq!(c.status().files.patch.mask, 0);
    c.bit(false, 0o040, false);
    assert!(c.status().can_apply());
}
#[tokio::test]
async fn submit_failure_keeps_draft_retry_and_shared_transfer_exclusion() {
    let (c, f, tasks, t) = setup();
    load(&c, &f, &t, vec![entry("/a", FileKind::File, Some(0o644))]).await;
    c.octal(false, "600".into());
    let mut other = t.clone();
    other.connection = "new".into();
    assert!(!c.submit(&other));
    f.fail.store(true, Ordering::Release);
    assert!(c.submit(&t));
    assert!(!c.submit(&t));
    until(|| !c.status().submitting).await;
    assert!(c.status().open);
    assert!(c.status().error.is_some());
    assert_eq!(c.status().files.octal, "600");
    f.fail.store(false, Ordering::Release);
    assert!(c.submit(&t));
    until(|| !c.status().open).await;
    assert!(!tasks.available(&t));
    assert!(tasks
        .begin(
            t.clone(),
            file_tasks::Operation::Upload {
                directory: "/".into(),
                paths: vec!["local".into()]
            }
        )
        .is_err());
    assert!(tasks.control(&t, "permission-job", None, None));
}
