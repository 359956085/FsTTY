use super::*;
use crate::{
    file_tasks::Operation as Job,
    models::{FileKind, TransferConflictDecision, TransferJobSummary},
};
use tokio::sync::{mpsc, oneshot};
type Reply = oneshot::Sender<Result<(), AppError>>;
struct Fixture(mpsc::UnboundedSender<(Target, Operation, Reply)>);
impl Store for Fixture {
    fn apply(&self, t: Target, o: Operation) -> FutureResult<'_, ()> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.0.send((t, o, tx)).unwrap();
            rx.await.unwrap()
        })
    }
}
struct Jobs;
impl file_tasks::Store for Jobs {
    fn start(&self, _: Target, _: Job) -> FutureResult<'_, watch::Receiver<TransferJobSummary>> {
        Box::pin(async { Err(AppError::Internal("not started".into())) })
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
fn fixture() -> (
    Controller,
    file_tasks::Controller,
    mpsc::UnboundedReceiver<(Target, Operation, Reply)>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let tasks = file_tasks::Controller::new(Arc::new(Jobs), tokio::runtime::Handle::current());
    (
        Controller::new(
            Arc::new(Fixture(tx)),
            tasks.clone(),
            tokio::runtime::Handle::current(),
        ),
        tasks,
        rx,
    )
}
fn target() -> Target {
    Target {
        tab: uuid::Uuid::new_v4(),
        generation: 1,
        connection: "immutable-live-connection".into(),
    }
}
fn entry() -> FileEntry {
    FileEntry {
        name: " old 中文 ".into(),
        path: "/tree/ old 中文 ".into(),
        kind: FileKind::File,
        size: Some(3),
        modified_at: None,
        owner: "a".into(),
        group: "g".into(),
        permissions: "-rw-------".into(),
    }
}
#[tokio::test]
async fn editing_is_explicit_and_failure_keeps_draft_and_reservation_until_actual_completion() {
    let (c, tasks, mut rx) = fixture();
    let t = target();
    c.open(t.clone(), "/tree".into(), None).unwrap();
    for invalid in ["", "  ", ".", "..", "a/b", "bad\nname"] {
        c.edit(invalid.into());
        assert!(!c.status().can_submit());
        assert!(c.submit(&t).is_err());
    }
    assert!(rx.try_recv().is_err());
    c.edit("  新建 中文  ".into());
    c.submit(&t).unwrap();
    assert!(!c.close());
    assert!(c.submit(&t).is_err());
    assert!(!tasks.available(&t));
    assert!(tasks.reserve(&t).is_err());
    assert!(tasks
        .begin(
            t.clone(),
            Job::Upload {
                directory: "/tree".into(),
                paths: vec!["x".into()]
            }
        )
        .is_err());
    let (q, o, reply) = rx.recv().await.unwrap();
    assert_eq!(q, t);
    assert_eq!(
        o,
        Operation::Create {
            parent: "/tree".into(),
            name: "新建 中文".into()
        }
    );
    c.edit("wrong".into());
    assert_eq!(c.status().draft, "  新建 中文  ");
    reply
        .send(Err(AppError::Conflict("already exists".into())))
        .unwrap();
    c.wait().await;
    assert!(c.status().open);
    assert!(c.status().error.is_some());
    assert_eq!(c.status().draft, "  新建 中文  ");
    assert!(tasks.available(&t));
    c.edit("retry".into());
    c.submit(&t).unwrap();
    let (_, _, reply) = rx.recv().await.unwrap();
    reply.send(Ok(())).unwrap();
    c.wait().await;
    assert!(!c.status().open);
    assert!(c.status().completed.unwrap().error.is_none());
}
#[tokio::test]
async fn rename_preserves_source_and_rejects_stale_target_without_starting_io() {
    let (c, _, mut rx) = fixture();
    let t = target();
    let source = entry();
    c.open(t.clone(), "/tree".into(), Some(source.clone()))
        .unwrap();
    c.edit("new 中文".into());
    let mut other = t.clone();
    other.generation += 1;
    assert!(c.submit(&other).is_err());
    assert!(rx.try_recv().is_err());
    c.submit(&t).unwrap();
    let (q, o, reply) = rx.recv().await.unwrap();
    assert_eq!(q, t);
    assert_eq!(
        o,
        Operation::Rename {
            path: source.path,
            name: "new 中文".into()
        }
    );
    c.bind(Some(&other));
    assert!(c.status().busy);
    reply.send(Ok(())).unwrap();
    c.wait().await;
    assert_eq!(c.status().completed.unwrap().target, t);
    let mut wrong = entry();
    wrong.path = "/outside/file".into();
    assert!(c.open(t.clone(), "/tree".into(), Some(wrong)).is_err());
    c.open(t, "/tree".into(), None).unwrap();
    c.bind(None);
    assert!(!c.status().open);
}
#[tokio::test]
async fn shutdown_joins_accepted_write_and_shared_gate_releases_on_observer_loss() {
    let (c, tasks, mut rx) = fixture();
    let t = target();
    let reservation = tasks.reserve(&t).unwrap();
    assert!(c.open(t.clone(), "/".into(), None).is_err());
    drop(reservation);
    c.open(t.clone(), "/".into(), None).unwrap();
    c.edit("dir".into());
    c.submit(&t).unwrap();
    let (_, _, reply) = rx.recv().await.unwrap();
    let done = tokio::spawn({
        let c = c.clone();
        async move {
            c.shutdown().await;
        }
    });
    tokio::task::yield_now().await;
    assert!(!done.is_finished());
    assert!(!tasks.available(&t));
    assert!(c.open(t.clone(), "/other".into(), None).is_err());
    reply.send(Ok(())).unwrap();
    done.await.unwrap();
    assert!(tasks.available(&t));
    assert!(c.open(t, "/".into(), None).is_err());
}
#[test]
fn operation_validates_names_without_windows_rules_or_root_rename() {
    for name in ["中文 long", "a:b", "back\\slash"] {
        assert_eq!(name_checked(name).unwrap(), name);
    }
    assert!(Operation::Rename {
        path: "/".into(),
        name: "x".into()
    }
    .validate()
    .is_err());
    assert!(Operation::Create {
        parent: "relative".into(),
        name: "x".into()
    }
    .validate()
    .is_err());
    assert!(Operation::Create {
        parent: "/".into(),
        name: " padded ".into()
    }
    .validate()
    .is_err());
}

fn delete_entry(name: &str) -> FileEntry {
    let mut e = entry();
    e.name = name.into();
    e.path = format!("/tree/{name}");
    e
}
#[tokio::test]
async fn batch_delete_is_explicit_deduplicated_and_retries_only_failed_roots() {
    let (c, tasks, mut rx) = fixture();
    let t = target();
    let a = delete_entry("one");
    let b = delete_entry("two");
    c.open_delete(t.clone(), "/tree".into(), vec![a.clone(), a, b])
        .unwrap();
    assert_eq!(c.status().items.len(), 2);
    assert!(rx.try_recv().is_err());
    c.submit(&t).unwrap();
    let (q, op, reply) = rx.recv().await.unwrap();
    assert_eq!(q, t);
    assert_eq!(
        op,
        Operation::Delete {
            path: "/tree/one".into()
        }
    );
    assert!(!tasks.available(&t));
    reply.send(Ok(())).unwrap();
    let (_, op, reply) = rx.recv().await.unwrap();
    assert_eq!(
        op,
        Operation::Delete {
            path: "/tree/two".into()
        }
    );
    reply
        .send(Err(AppError::Sftp("denied / partial deletion".into())))
        .unwrap();
    c.wait().await;
    assert!(matches!(c.status().items[0].state, DeleteState::Deleted));
    assert!(matches!(c.status().items[1].state, DeleteState::Failed(_)));
    assert!(c.status().open && c.status().can_submit());
    assert!(tasks.available(&t));
    c.submit(&t).unwrap();
    let (_, op, reply) = rx.recv().await.unwrap();
    assert_eq!(
        op,
        Operation::Delete {
            path: "/tree/two".into()
        }
    );
    reply.send(Ok(())).unwrap();
    c.wait().await;
    assert!(c
        .status()
        .items
        .iter()
        .all(|i| matches!(i.state, DeleteState::Deleted)));
    assert!(!c.status().can_submit());
    assert!(c.close());
}
#[tokio::test]
async fn delete_stop_drains_current_operation_and_never_starts_later_roots() {
    let (c, tasks, mut rx) = fixture();
    let t = target();
    c.open_delete(
        t.clone(),
        "/tree".into(),
        vec![delete_entry("one"), delete_entry("two")],
    )
    .unwrap();
    c.submit(&t).unwrap();
    let (_, _, reply) = rx.recv().await.unwrap();
    assert!(!c.close());
    assert!(c.status().cancel_requested && c.status().busy);
    assert!(!tasks.available(&t));
    reply.send(Ok(())).unwrap();
    c.wait().await;
    assert!(rx.try_recv().is_err());
    assert!(matches!(c.status().items[0].state, DeleteState::Deleted));
    assert!(matches!(c.status().items[1].state, DeleteState::Pending));
    assert!(tasks.available(&t));
    c.submit(&t).unwrap();
    let (_, op, reply) = rx.recv().await.unwrap();
    assert_eq!(
        op,
        Operation::Delete {
            path: "/tree/two".into()
        }
    );
    reply.send(Ok(())).unwrap();
    c.wait().await;
}
#[tokio::test]
async fn delete_rejects_stale_targets_and_invalid_roots_before_any_io() {
    let (c, _, mut rx) = fixture();
    let t = target();
    assert!(c.open_delete(t.clone(), "/tree".into(), vec![]).is_err());
    assert!(c
        .open_delete(t.clone(), "/tree".into(), vec![delete_entry("..")])
        .is_err());
    assert!(c
        .open_delete(t.clone(), "/wrong".into(), vec![delete_entry("one")])
        .is_err());
    assert!(c
        .open_delete(t.clone(), "/tree".into(), vec![delete_entry("one"); 257])
        .is_err());
    c.open_delete(t.clone(), "/tree".into(), vec![delete_entry("one")])
        .unwrap();
    let mut newer = t;
    newer.generation += 1;
    assert!(c.submit(&newer).is_err());
    assert!(rx.try_recv().is_err());
    assert!(Operation::Delete { path: "/".into() }.validate().is_err());
}

#[tokio::test]
async fn delete_shutdown_stops_remaining_roots_and_waits_for_actual_inflight_result() {
    let (c, tasks, mut rx) = fixture();
    let t = target();
    c.open_delete(
        t.clone(),
        "/tree".into(),
        vec![delete_entry("one"), delete_entry("two")],
    )
    .unwrap();
    c.submit(&t).unwrap();
    let (_, _, reply) = rx.recv().await.unwrap();
    let quit = tokio::spawn({
        let c = c.clone();
        async move {
            c.shutdown().await;
        }
    });
    tokio::task::yield_now().await;
    assert!(c.status().cancel_requested);
    assert!(!quit.is_finished());
    assert!(!tasks.available(&t));
    reply.send(Ok(())).unwrap();
    quit.await.unwrap();
    assert!(rx.try_recv().is_err());
    assert!(tasks.available(&t));
    assert!(matches!(c.status().items[0].state, DeleteState::Deleted));
    assert!(matches!(c.status().items[1].state, DeleteState::Pending));
    assert!(c.submit(&t).is_err());
}

#[tokio::test]
async fn partial_directory_stop_is_retained_as_unfinished_and_keeps_later_roots_pending() {
    struct Stops(watch::Sender<bool>);
    impl Store for Stops {
        fn apply(&self, _: Target, _: Operation) -> FutureResult<'_, ()> {
            Box::pin(async { unreachable!() })
        }
        fn delete(
            &self,
            _: Target,
            _: String,
            mut cancel: watch::Receiver<bool>,
        ) -> FutureResult<'_, DeleteOutcome> {
            Box::pin(async move {
                self.0.send_replace(true);
                loop {
                    if *cancel.borrow_and_update() {
                        return Ok(DeleteOutcome::Stopped { modified: true });
                    }
                    cancel.changed().await.unwrap();
                }
            })
        }
    }
    let (tx, mut started) = watch::channel(false);
    let (_, tasks, _) = fixture();
    let c = Controller::new(
        Arc::new(Stops(tx)),
        tasks.clone(),
        tokio::runtime::Handle::current(),
    );
    let t = target();
    c.open_delete(
        t.clone(),
        "/tree".into(),
        vec![delete_entry("folder"), delete_entry("later")],
    )
    .unwrap();
    c.submit(&t).unwrap();
    while !*started.borrow_and_update() {
        started.changed().await.unwrap();
    }
    assert!(!c.close());
    c.wait().await;
    assert!(matches!(
        c.status().items[0].state,
        DeleteState::Stopped { modified: true }
    ));
    assert!(matches!(c.status().items[1].state, DeleteState::Pending));
    assert!(c.status().can_submit());
    assert!(tasks.available(&t));
}

#[tokio::test]
async fn completed_delete_results_survive_view_rebinding_until_explicit_acknowledgement() {
    let (c, _, mut rx) = fixture();
    let t = target();
    c.open_delete(t.clone(), "/tree".into(), vec![delete_entry("one")])
        .unwrap();
    c.submit(&t).unwrap();
    let (_, _, reply) = rx.recv().await.unwrap();
    reply.send(Ok(())).unwrap();
    c.wait().await;
    let mut other = t;
    other.generation += 1;
    c.bind(Some(&other));
    assert!(c.status().open);
    assert!(matches!(c.status().items[0].state, DeleteState::Deleted));
    assert!(!c.status().can_submit());
    assert!(c.close());
    assert!(!c.status().open);
}

#[test]
fn move_planning_preserves_literal_names_and_rejects_root_same_parent_and_subtree() {
    assert_eq!(
        move_target("/tree/ old 中文 ", "/archive//./inside/../ ").unwrap(),
        ("/archive/ ".into(), "/archive/ / old 中文 ".into())
    );
    assert_eq!(
        move_target("/tree/file", "/").unwrap(),
        ("/".into(), "/file".into())
    );
    for (source, dest) in [
        ("/", "/archive"),
        ("/tree/..", "/archive"),
        ("/tree/file", "relative"),
        ("/tree/file", "/tree/./"),
        ("/tree", "/tree"),
        ("/tree", "/tree/sub/"),
        ("/tree/file", "/bad\npath"),
    ] {
        assert!(move_target(source, dest).is_err(), "{source} -> {dest}");
    }
    assert!(move_target("/file", &format!("/{}", "x".repeat(4093))).is_err());
}
#[tokio::test]
async fn moving_rejects_links_and_stale_targets_without_writing() {
    let (c, _, mut rx) = fixture();
    let t = target();
    for kind in [FileKind::Symlink, FileKind::Other] {
        let mut e = entry();
        e.kind = kind;
        assert!(c.open_move(t.clone(), "/tree".into(), e).is_err());
    }
    c.open_move(t.clone(), "/tree".into(), entry()).unwrap();
    assert!(!c.status().can_submit());
    c.edit("/archive".into());
    let mut newer = t.clone();
    newer.generation += 1;
    assert!(c.submit(&newer).is_err());
    assert!(rx.try_recv().is_err());
    c.bind(Some(&newer));
    assert!(!c.status().open);
}
#[tokio::test]
async fn move_is_explicit_single_flight_and_preserves_failed_destination_for_retry() {
    let (c, tasks, mut rx) = fixture();
    let t = target();
    c.open_move(t.clone(), "/tree".into(), entry()).unwrap();
    c.edit("/archive".into());
    assert!(rx.try_recv().is_err());
    c.submit(&t).unwrap();
    assert!(!c.close());
    assert!(c.submit(&t).is_err());
    assert!(!tasks.available(&t));
    c.edit("/other".into());
    assert_eq!(c.status().draft, "/archive");
    let (q, op, reply) = rx.recv().await.unwrap();
    assert_eq!(q, t);
    assert_eq!(
        op,
        Operation::Move {
            path: entry().path,
            destination: "/archive".into()
        }
    );
    reply
        .send(Err(AppError::Conflict("existing target".into())))
        .unwrap();
    c.wait().await;
    assert!(c.status().open && c.status().can_submit());
    assert_eq!(c.status().draft, "/archive");
    assert!(tasks.available(&t));
    c.edit("/backup/../archive/中文".into());
    c.submit(&t).unwrap();
    let (_, op, reply) = rx.recv().await.unwrap();
    assert_eq!(
        op,
        Operation::Move {
            path: entry().path,
            destination: "/archive/中文".into()
        }
    );
    reply.send(Ok(())).unwrap();
    c.wait().await;
    let result = c.status().completed.unwrap();
    assert_eq!(result.parent, "/tree");
    assert_eq!(result.path, "/archive/中文/ old 中文 ");
    assert!(!c.status().open);
}
#[tokio::test]
async fn accepted_move_keeps_original_connection_across_rebinding_and_shutdown() {
    let (c, tasks, mut rx) = fixture();
    let t = target();
    c.open_move(t.clone(), "/tree".into(), entry()).unwrap();
    c.edit("/archive".into());
    c.submit(&t).unwrap();
    let (q, _, reply) = rx.recv().await.unwrap();
    assert_eq!(q, t);
    let mut other = t.clone();
    other.connection = "other".into();
    other.generation += 1;
    c.bind(Some(&other));
    assert!(c.submit(&other).is_err());
    assert!(!tasks.available(&t));
    let quit = tokio::spawn({
        let c = c.clone();
        async move {
            c.shutdown().await;
        }
    });
    tokio::task::yield_now().await;
    assert!(!quit.is_finished());
    reply.send(Ok(())).unwrap();
    quit.await.unwrap();
    assert_eq!(c.status().completed.unwrap().target, t);
    assert!(tasks.available(&t));
    assert!(rx.try_recv().is_err());
    assert!(c.submit(&t).is_err());
}

#[tokio::test]
async fn pointer_move_is_one_nonmodal_write_and_a_failure_retains_manual_retry() {
    let (c, tasks, mut rx) = fixture();
    let t = target();
    c.move_from_drop(t.clone(), "/tree".into(), entry(), "/out".into())
        .unwrap();
    assert!(c.status().background && c.status().busy);
    assert!(!tasks.available(&t));
    assert!(c
        .move_from_drop(t.clone(), "/tree".into(), entry(), "/other".into())
        .is_err());
    let (q, op, reply) = rx.recv().await.unwrap();
    assert_eq!(q, t);
    assert_eq!(
        op,
        Operation::Move {
            path: entry().path,
            destination: "/out".into()
        }
    );
    reply
        .send(Err(AppError::Conflict("exists".into())))
        .unwrap();
    c.wait().await;
    assert!(!c.status().background && c.status().open && c.status().can_submit());
    assert_eq!(c.status().draft, "/out");
    assert!(c.status().error.is_some());
    assert!(rx.try_recv().is_err());
    c.submit(&t).unwrap();
    let (_, _, reply) = rx.recv().await.unwrap();
    reply.send(Ok(())).unwrap();
    c.wait().await;
    assert!(!c.status().open);
    assert!(tasks.available(&t));
}
#[tokio::test]
async fn invalid_pointer_moves_never_replace_the_current_dialog_or_start_io() {
    let (c, _, mut rx) = fixture();
    let t = target();
    c.open(t.clone(), "/tree".into(), None).unwrap();
    c.edit("draft".into());
    assert!(c
        .move_from_drop(t.clone(), "/wrong".into(), entry(), "/out".into())
        .is_err());
    let mut link = entry();
    link.kind = FileKind::Symlink;
    assert!(c
        .move_from_drop(t.clone(), "/tree".into(), link, "/out".into())
        .is_err());
    assert!(c
        .move_from_drop(t, "/tree".into(), entry(), "/tree".into())
        .is_err());
    assert_eq!(c.status().draft, "draft");
    assert!(rx.try_recv().is_err());
}
