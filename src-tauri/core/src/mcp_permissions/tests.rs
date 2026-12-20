use super::*;
use tokio::sync::{mpsc, oneshot};
type Reply = oneshot::Sender<Result<Snapshot, AppError>>;
type Pending = (Option<(Snapshot, Vec<McpGroupPermission>)>, Reply);
struct Fixture(mpsc::UnboundedSender<Pending>);
impl Fixture {
    fn call(&self, v: Option<(Snapshot, Vec<McpGroupPermission>)>) -> ResultFuture<'_> {
        let (tx, rx) = oneshot::channel();
        self.0.send((v, tx)).unwrap();
        Box::pin(async {
            rx.await
                .map_err(|_| AppError::Internal("fixture closed".into()))?
        })
    }
}
impl Store for Fixture {
    fn read(&self) -> ResultFuture<'_> {
        self.call(None)
    }
    fn save(&self, e: Snapshot, n: Vec<McpGroupPermission>) -> ResultFuture<'_> {
        self.call(Some((e, n)))
    }
}
fn snapshot() -> Snapshot {
    Snapshot {
        groups: vec!["prod".into()],
        permissions: vec![],
        catalog: vec![],
    }
}
#[tokio::test]
async fn defaults_explicit_save_and_failure_preserve_draft_without_granting() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let c = Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current());
    assert!(c.edit("prod", Field::Access, true).is_err());
    c.refresh().unwrap();
    rx.recv().await.unwrap().1.send(Ok(snapshot())).unwrap();
    c.wait().await;
    assert!(!permission(&c.status().draft, "prod").enabled);
    assert!(permission(&c.status().draft, "prod").file_read);
    c.edit("prod", Field::Access, true).unwrap();
    assert!(c.status().dirty);
    assert!(rx.try_recv().is_err());
    assert!(c.refresh().is_err());
    c.save().unwrap();
    let (req, reply) = rx.recv().await.unwrap();
    let (old, new) = req.unwrap();
    assert!(old.permissions.is_empty());
    assert!(new[0].enabled);
    assert!(!c
        .status()
        .snapshot
        .unwrap()
        .permissions
        .iter()
        .any(|p| p.enabled));
    assert!(c.edit("prod", Field::Delete, true).is_err());
    reply
        .send(Err(AppError::Persistence("disk full".into())))
        .unwrap();
    c.wait().await;
    assert!(c.status().dirty && !c.status().stale);
    assert!(permission(&c.status().draft, "prod").enabled);
    c.save().unwrap();
    let (req, reply) = rx.recv().await.unwrap();
    let (_, next) = req.unwrap();
    reply
        .send(Ok(Snapshot {
            permissions: next,
            ..snapshot()
        }))
        .unwrap();
    c.wait().await;
    assert!(c.status().saved && !c.status().dirty);
}
#[tokio::test]
async fn conflicts_require_explicit_discard_and_reload_and_survive_view_clones() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let c = Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current());
    c.refresh().unwrap();
    rx.recv().await.unwrap().1.send(Ok(snapshot())).unwrap();
    c.wait().await;
    let view = c.clone();
    c.edit("prod", Field::Command, true).unwrap();
    c.save().unwrap();
    rx.recv()
        .await
        .unwrap()
        .1
        .send(Err(AppError::Busy("external policy".into())))
        .unwrap();
    view.wait().await;
    assert!(view.status().dirty && view.status().stale);
    assert!(view.save().is_err());
    assert!(view.refresh().is_err());
    view.discard_and_refresh().unwrap();
    rx.recv()
        .await
        .unwrap()
        .1
        .send(Ok(Snapshot {
            groups: vec!["new".into()],
            ..snapshot()
        }))
        .unwrap();
    c.wait().await;
    assert!(!c.status().dirty && !c.status().stale);
    assert!(c.edit("prod", Field::Access, true).is_err());
}
#[tokio::test]
async fn resets_are_clean_and_legacy_bits_policies_and_orphans_are_preserved() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let c = Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current());
    let mut snap = snapshot();
    let mut p = permission(&[], "prod");
    p.session_read = false;
    p.command_policy.enabled = true;
    snap.permissions = vec![p.clone(), permission(&[], "orphan")];
    c.refresh().unwrap();
    rx.recv().await.unwrap().1.send(Ok(snap.clone())).unwrap();
    c.wait().await;
    c.edit("prod", Field::Transfer, true).unwrap();
    c.edit("prod", Field::Transfer, false).unwrap();
    assert!(!c.status().dirty);
    c.save().unwrap();
    assert!(rx.try_recv().is_err());
    c.edit("prod", Field::Write, true).unwrap();
    let values = c.status().draft;
    validate_draft(&snap, &values).unwrap();
    assert_eq!(values[0].command_policy, p.command_policy);
    assert!(!values[0].session_read);
    assert_eq!(values[1].group_name, "orphan");
    let mut invalid = (*values).clone();
    invalid[0].session_read = true;
    assert!(validate_draft(&snap, &invalid).is_err());
    invalid = (*values).clone();
    invalid.pop();
    assert!(validate_draft(&snap, &invalid).is_err());
}
#[tokio::test]
async fn failed_read_is_not_an_empty_success_and_shutdown_waits_inflight() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let c = Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current());
    c.refresh().unwrap();
    rx.recv()
        .await
        .unwrap()
        .1
        .send(Err(AppError::Persistence("unreadable".into())))
        .unwrap();
    c.wait().await;
    assert!(c.status().snapshot.is_none() && c.status().stale);
    c.refresh().unwrap();
    let (_, reply) = rx.recv().await.unwrap();
    let close = c.clone();
    let task = tokio::spawn(async move { close.shutdown().await });
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    assert!(c.refresh().is_err());
    reply.send(Ok(snapshot())).unwrap();
    task.await.unwrap();
    assert!(c.edit("prod", Field::Access, true).is_err());
}

#[tokio::test]
async fn policy_confirmation_is_local_versioned_and_preserves_legacy_bits_until_explicit_save() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let c = Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current());
    let mut snap = snapshot();
    let mut old = permission(&[], "prod");
    old.session_read = false;
    snap.permissions = vec![old, permission(&[], "orphan")];
    c.refresh().unwrap();
    rx.recv().await.unwrap().1.send(Ok(snap.clone())).unwrap();
    c.wait().await;
    let mut modal = crate::policy_editor::Draft::open(&c.status(), "prod").unwrap();
    modal.value.enabled = true;
    modal.add().unwrap();
    modal.edit(0, None, Some(" pwd ".into())).unwrap();
    c.edit("prod", Field::Access, true).unwrap();
    assert!(c
        .edit_policy(&modal.group, modal.revision, modal.normalized().unwrap())
        .is_err());
    let mut modal = crate::policy_editor::Draft::open(&c.status(), "prod").unwrap();
    modal.value.enabled = true;
    c.edit_policy(&modal.group, modal.revision, modal.normalized().unwrap())
        .unwrap();
    assert!(rx.try_recv().is_err());
    assert!(
        !c.status().snapshot.as_ref().unwrap().permissions[0]
            .command_policy
            .enabled
    );
    assert!(!c.status().draft[0].session_read);
    assert_eq!(c.status().draft[1].group_name, "orphan");
    c.save().unwrap();
    let (req, reply) = rx.recv().await.unwrap();
    let (_, next) = req.unwrap();
    assert!(next[0].command_policy.enabled);
    reply
        .send(Ok(Snapshot {
            permissions: next,
            ..snap
        }))
        .unwrap();
    c.wait().await;
    assert!(c.status().saved);
}
