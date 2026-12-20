use super::*;
use tokio::sync::{mpsc, oneshot};
struct Fixture(mpsc::UnboundedSender<oneshot::Sender<Result<Outcome, AppError>>>);
impl Store for Fixture {
    fn run(&self, _: Action) -> ResultFuture<'_> {
        let (tx, rx) = oneshot::channel();
        self.0.send(tx).unwrap();
        Box::pin(async {
            rx.await
                .map_err(|_| AppError::Internal("fixture gone".into()))?
        })
    }
}
#[tokio::test]
async fn independent_completion_survives_view_drop_and_shutdown_waits() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let c = Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current());
    let p = c.start(Action::Import("a.json".into())).unwrap();
    let reply = rx.recv().await.unwrap();
    assert!(c.busy());
    assert!(c.start(Action::Import("b.json".into())).is_err());
    drop(p);
    let close = c.clone();
    let task = tokio::spawn(async move { close.shutdown().await });
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    reply
        .send(Ok(Outcome::Imported(Default::default())))
        .unwrap();
    task.await.unwrap();
    assert!(!c.busy());
    assert!(c.start(Action::Import("x".into())).is_err());
}
#[tokio::test]
async fn errors_are_observed_by_only_their_pending_request_and_retry_succeeds() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let c = Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current());
    let first = c.start(Action::Import("a".into())).unwrap();
    rx.recv()
        .await
        .unwrap()
        .send(Err(AppError::Validation("invalid json".into())))
        .unwrap();
    c.wait().await;
    assert!(first.result().unwrap().is_err());
    let second = c
        .start(Action::Export("b".into(), Default::default()))
        .unwrap();
    assert!(second.result().is_none());
    rx.recv()
        .await
        .unwrap()
        .send(Ok(Outcome::Exported))
        .unwrap();
    c.wait().await;
    assert!(matches!(second.result(), Some(Ok(Outcome::Exported))));
    assert!(first.result().unwrap().is_err());
}
