use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::Notify;
#[derive(Default)]
struct Memory {
    apply_fail: AtomicBool,
    load_fail: AtomicBool,
    saves: AtomicUsize,
    loads: AtomicUsize,
    gate: Notify,
    pause: AtomicBool,
}
impl Store for Memory {
    fn apply(&self, _: Action) -> FutureResult<'_, Change> {
        Box::pin(async move {
            self.saves.fetch_add(1, Ordering::SeqCst);
            if self.pause.load(Ordering::SeqCst) {
                self.gate.notified().await;
            }
            if self.apply_fail.load(Ordering::SeqCst) {
                return Err(AppError::Persistence("save denied".into()));
            }
            Ok(Change {
                key: "local:00000000-0000-0000-0000-000000000001".into(),
                created: true,
                deleted: false,
                invalidated: false,
                saved: None,
                removed_keys: vec![],
                renamed_group: None,
            })
        })
    }
    fn load(&self) -> FutureResult<'_, Vec<WorkspaceSessionGroup>> {
        Box::pin(async move {
            self.loads.fetch_add(1, Ordering::SeqCst);
            if self.load_fail.load(Ordering::SeqCst) {
                Err(AppError::Persistence("reload denied".into()))
            } else {
                Ok(vec![])
            }
        })
    }
}
#[test]
fn drafts_validate_port_and_keep_local_snapshot() {
    let mut d = Draft::new(Kind::Ssh);
    d.host = " host ".into();
    d.username = "user".into();
    for port in ["0", "65536", "22.0", "+22", ""] {
        d.port = port.into();
        assert!(d.validate().is_err());
    }
    d.port = "22".into();
    assert!(d.validate().is_ok());
    let p = WorkspaceSession::Local(crate::models::LocalSession {
        id: uuid::Uuid::new_v4().to_string(),
        name: "PS".into(),
        group: "group".into(),
        tags: vec!["keep".into()],
        shell: LocalShell::Powershell,
        starting_directory: "C:\\work".into(),
        run_as_admin: true,
    });
    let d = Draft::from_profile(&p);
    let p = d.local_payload().unwrap();
    assert_eq!(p.shell, LocalShell::Powershell);
    assert!(p.run_as_admin);
    assert_eq!(d.tags, ["keep"]);
}
#[tokio::test]
async fn committed_create_reload_failure_only_retries_refresh() {
    let store = Arc::new(Memory::default());
    store.load_fail.store(true, Ordering::SeqCst);
    let c = Controller::new(vec![], store.clone(), tokio::runtime::Handle::current());
    c.submit(Action::Save(Draft::new(Kind::Cmd))).unwrap();
    assert!(c.wait().await.is_err());
    let s = c.status();
    assert!(s.stale);
    assert!(s.completed.unwrap().change.unwrap().created);
    assert!(c.submit(Action::Save(Draft::new(Kind::Cmd))).is_err());
    store.load_fail.store(false, Ordering::SeqCst);
    c.submit(Action::Refresh).unwrap();
    c.wait().await.unwrap();
    assert_eq!(store.saves.load(Ordering::SeqCst), 1);
    assert_eq!(store.loads.load(Ordering::SeqCst), 2);
    assert!(!c.status().stale);
}
#[tokio::test]
async fn failure_keeps_draft_uncommitted_and_can_retry() {
    let store = Arc::new(Memory::default());
    store.apply_fail.store(true, Ordering::SeqCst);
    let c = Controller::new(vec![], store.clone(), tokio::runtime::Handle::current());
    c.submit(Action::Save(Draft::new(Kind::Cmd))).unwrap();
    assert!(c.wait().await.is_err());
    assert!(c.status().completed.unwrap().change.is_none());
    store.apply_fail.store(false, Ordering::SeqCst);
    c.submit(Action::Save(Draft::new(Kind::Cmd))).unwrap();
    c.wait().await.unwrap();
    assert_eq!(store.saves.load(Ordering::SeqCst), 2);
}
#[tokio::test]
async fn busy_cancellation_and_shutdown_wait_for_one_mutation() {
    let store = Arc::new(Memory::default());
    store.pause.store(true, Ordering::SeqCst);
    let c = Controller::new(vec![], store.clone(), tokio::runtime::Handle::current());
    c.submit(Action::Save(Draft::new(Kind::Cmd))).unwrap();
    assert!(c.submit(Action::Refresh).is_err());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), c.shutdown())
            .await
            .is_err()
    );
    store.gate.notify_one();
    c.shutdown().await.unwrap();
    assert_eq!(store.saves.load(Ordering::SeqCst), 1);
    assert!(c.submit(Action::Refresh).is_err());
}
#[test]
fn interrupted_executor_marks_list_stale_without_claiming_save_failure() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let c = Controller::new(vec![], Arc::new(Memory::default()), rt.handle().clone());
    c.submit(Action::Save(Draft::new(Kind::Cmd))).unwrap();
    drop(rt);
    assert!(!c.status().busy);
    assert!(c.status().stale);
    assert!(c.status().error.is_some());
}
#[tokio::test]
async fn invalid_targets_never_reach_store() {
    let store = Arc::new(Memory::default());
    let c = Controller::new(vec![], store.clone(), tokio::runtime::Handle::current());
    for a in [
        Action::Delete("quick:cmd".into()),
        Action::Credentials("local:00000000-0000-0000-0000-000000000001".into()),
        Action::Verify("ssh:bad".into()),
    ] {
        assert!(c.submit(a).is_err());
    }
    assert_eq!(store.saves.load(Ordering::SeqCst), 0);
}
