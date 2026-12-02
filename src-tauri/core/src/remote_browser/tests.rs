use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{mpsc, oneshot};
type Reply = oneshot::Sender<Result<Directory, AppError>>;
#[derive(Debug)]
struct Query {
    target: Target,
    path: String,
    reply: Reply,
}
struct Fixture {
    queries: mpsc::UnboundedSender<Query>,
    finished: Arc<AtomicUsize>,
}
impl Store for Fixture {
    fn list(&self, target: Target, path: String) -> DirectoryFuture<'_> {
        Box::pin(async move {
            let (reply, response) = oneshot::channel();
            self.queries
                .send(Query {
                    target,
                    path,
                    reply,
                })
                .unwrap();
            let result = response.await.unwrap();
            self.finished.fetch_add(1, Ordering::SeqCst);
            result
        })
    }
}
fn fixture() -> (Controller, mpsc::UnboundedReceiver<Query>, Arc<AtomicUsize>) {
    let (queries, rx) = mpsc::unbounded_channel();
    let finished = Arc::new(AtomicUsize::new(0));
    let c = Controller::new(
        Arc::new(Fixture {
            queries,
            finished: finished.clone(),
        }),
        tokio::runtime::Handle::current(),
    );
    (c, rx, finished)
}
fn target() -> Target {
    Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: "existing-ssh-connection".into(),
    }
}
fn directory(path: &str, name: &str) -> Directory {
    Directory {
        path: path.into(),
        entries: if name.is_empty() {
            vec![]
        } else {
            vec![FileEntry {
                name: name.into(),
                path: format!("{path}/{name}"),
                kind: crate::models::FileKind::Folder,
                size: None,
                modified_at: None,
                owner: "fixture".into(),
                group: "fixture".into(),
                permissions: "drwxr-xr-x (755)".into(),
            }]
        },
    }
}
async fn until(mut check: impl FnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !check() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn next(rx: &mut mpsc::UnboundedReceiver<Query>) -> Query {
    tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap()
}
#[tokio::test]
async fn rapid_navigation_drains_old_read_coalesces_queue_and_ignores_late_error() {
    let (c, mut rx, finished) = fixture();
    let t = target();
    c.bind(t.clone(), "/home".into());
    let old = next(&mut rx).await;
    assert_eq!(old.target, t);
    assert_eq!(old.path, "/home");
    for n in 0..100 {
        assert!(c.navigate(&t, format!("/queued-{n}")));
    }
    assert!(rx.try_recv().is_err());
    assert!(!old.reply.is_closed());
    old.reply
        .send(Err(AppError::Sftp("late access denied".into())))
        .unwrap();
    let latest = next(&mut rx).await;
    assert_eq!(latest.path, "/queued-99");
    assert!(c.status().error.is_none());
    assert!(c.status().busy());
    latest
        .reply
        .send(Ok(directory("/queued-99", "中文目录")))
        .unwrap();
    until(|| !c.status().busy()).await;
    assert_eq!(finished.load(Ordering::SeqCst), 2);
    assert!(rx.try_recv().is_err());
    assert_eq!(c.status().directory.unwrap().entries[0].name, "中文目录");
}
#[tokio::test]
async fn tab_switch_and_same_tab_reconnect_invalidate_old_row_actions() {
    let (c, mut rx, _) = fixture();
    let mut current = target();
    for step in 0..3 {
        let next_target = match step {
            0 => Target {
                tab: Uuid::new_v4(),
                ..current.clone()
            },
            1 => Target {
                generation: current.generation + 1,
                ..current.clone()
            },
            _ => Target {
                connection: "replacement-ssh".into(),
                ..current.clone()
            },
        };
        c.bind(current.clone(), "/old".into());
        let old = next(&mut rx).await;
        assert!(c.bind(next_target.clone(), "/new".into()));
        assert!(c.status().directory.is_none());
        assert!(!c.navigate(&current, "/stale-row".into()));
        assert!(!c.refresh(&current));
        old.reply.send(Ok(directory("/old", "obsolete"))).unwrap();
        let new = next(&mut rx).await;
        assert_eq!(new.target, next_target);
        assert!(c.status().directory.is_none());
        new.reply.send(Ok(directory("/new", "current"))).unwrap();
        until(|| !c.status().busy()).await;
        assert_eq!(c.status().target, Some(next_target.clone()));
        assert_eq!(c.status().directory.unwrap().path, "/new");
        current = next_target;
        c.clear();
    }
}
#[tokio::test]
async fn failed_navigation_keeps_committed_path_and_rows_and_can_retry_empty_directory() {
    let (c, mut rx, _) = fixture();
    let t = target();
    c.bind(t.clone(), "/home".into());
    next(&mut rx)
        .await
        .reply
        .send(Ok(directory("/home", "kept")))
        .unwrap();
    until(|| !c.status().busy()).await;
    assert!(!c.bind(t.clone(), "/different-shell-cwd".into()));
    assert!(rx.try_recv().is_err());
    c.navigate(&t, "/denied".into());
    let denied = next(&mut rx).await;
    assert_eq!(c.status().pending_path.as_deref(), Some("/denied"));
    assert_eq!(c.status().directory.unwrap().path, "/home");
    denied
        .reply
        .send(Err(AppError::Sftp("permission denied".into())))
        .unwrap();
    until(|| !c.status().busy()).await;
    let s = c.status();
    assert_eq!(s.directory.unwrap().entries[0].name, "kept");
    assert!(matches!(s.error, Some(AppError::Sftp(_))));
    c.navigate(&t, "/empty".into());
    next(&mut rx)
        .await
        .reply
        .send(Ok(directory("/empty", "")))
        .unwrap();
    until(|| !c.status().busy()).await;
    assert!(c.status().error.is_none());
    assert!(c.status().directory.unwrap().entries.is_empty());
    assert!(c.refresh(&t));
    let refresh = next(&mut rx).await;
    assert_eq!(refresh.path, "/empty");
    refresh.reply.send(Ok(directory("/empty", ""))).unwrap();
    until(|| !c.status().busy()).await;
}
#[tokio::test]
async fn clear_discards_queued_reads_but_drains_current_read_without_reopening_browser() {
    let (c, mut rx, finished) = fixture();
    let t = target();
    c.bind(t.clone(), "/pending".into());
    let old = next(&mut rx).await;
    c.navigate(&t, "/must-not-start".into());
    c.clear();
    assert!(!c.status().busy());
    assert!(c.status().target.is_none());
    assert!(c.status().directory.is_none());
    assert!(!c.navigate(&t, "/late".into()));
    assert!(!c.refresh(&t));
    assert!(!old.reply.is_closed());
    old.reply.send(Ok(directory("/pending", "late"))).unwrap();
    until(|| finished.load(Ordering::SeqCst) == 1).await;
    tokio::task::yield_now().await;
    assert!(c.status().target.is_none());
    assert!(c.status().directory.is_none());
    assert!(rx.try_recv().is_err());
}
#[tokio::test]
async fn last_owner_drop_allows_current_cleanup_without_retaining_state_or_queued_work() {
    let (c, mut rx, finished) = fixture();
    let t = target();
    c.bind(t.clone(), "/pending".into());
    let old = next(&mut rx).await;
    c.navigate(&t, "/must-not-start".into());
    let weak = Arc::downgrade(&c.state);
    let other = c.clone();
    drop(c);
    assert!(weak.upgrade().is_some());
    drop(other);
    assert!(weak.upgrade().is_none());
    assert!(!old.reply.is_closed());
    old.reply.send(Ok(directory("/pending", ""))).unwrap();
    until(|| finished.load(Ordering::SeqCst) == 1).await;
    tokio::task::yield_now().await;
    assert!(rx.try_recv().is_err());
}
#[tokio::test]
async fn first_read_failure_remains_retryable_without_committed_rows() {
    let (c, mut rx, _) = fixture();
    let t = target();
    c.bind(t.clone(), "/temporarily-unavailable".into());
    let revision = c.revision();
    next(&mut rx)
        .await
        .reply
        .send(Err(AppError::Sftp("unavailable".into())))
        .unwrap();
    until(|| !c.status().busy()).await;
    assert!(c.revision() > revision);
    assert!(c.status().directory.is_none());
    assert!(c.refresh(&t));
    let retry = next(&mut rx).await;
    assert_eq!(retry.path, "/temporarily-unavailable");
    retry
        .reply
        .send(Ok(directory("/temporarily-unavailable", "")))
        .unwrap();
    until(|| !c.status().busy()).await;
    assert!(c.status().error.is_none());
    assert_eq!(
        c.status().directory.unwrap().path,
        "/temporarily-unavailable"
    );
}
