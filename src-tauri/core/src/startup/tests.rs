use super::*;
use tokio::sync::{mpsc, oneshot};
type Reply = oneshot::Sender<Result<Registration, AppError>>;
struct Request {
    enabled: Option<bool>,
    reply: Reply,
}
struct Fixture(mpsc::UnboundedSender<Request>);
impl Fixture {
    fn request(&self, enabled: Option<bool>) -> ResultFuture<'_> {
        let (tx, rx) = oneshot::channel();
        self.0.send(Request { enabled, reply: tx }).unwrap();
        Box::pin(async {
            rx.await
                .map_err(|_| AppError::Internal("fixture closed".into()))?
        })
    }
}
impl Platform for Fixture {
    fn read(&self) -> ResultFuture<'_> {
        self.request(None)
    }
    fn set(&self, v: bool) -> ResultFuture<'_> {
        self.request(Some(v))
    }
}
fn harness() -> (Controller, mpsc::UnboundedReceiver<Request>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
        Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current()),
        rx,
    )
}
fn registration(enabled: bool, can_change: bool) -> Registration {
    Registration {
        enabled,
        can_change,
    }
}
fn error() -> AppError {
    AppError::Internal("system denied".into())
}
async fn confirm(c: &Controller, rx: &mut mpsc::UnboundedReceiver<Request>, v: Registration) {
    c.refresh().unwrap();
    let r = rx.recv().await.unwrap();
    assert_eq!(r.enabled, None);
    r.reply.send(Ok(v)).unwrap();
    c.wait().await;
}
#[tokio::test]
async fn unknown_state_never_defaults_to_confirmed_disabled_and_read_retries() {
    let (c, mut rx) = harness();
    assert!(c.status().registration.is_none());
    assert!(!c.status().confirmed);
    assert!(c.set(true).is_err());
    assert!(rx.try_recv().is_err());
    c.refresh().unwrap();
    rx.recv().await.unwrap().reply.send(Err(error())).unwrap();
    c.wait().await;
    assert!(!c.status().confirmed);
    assert!(c.status().error.is_some());
    assert!(c.status().registration.is_none());
    confirm(&c, &mut rx, registration(true, true)).await;
    assert!(c.status().confirmed);
    assert!(c.status().registration.unwrap().enabled);
    assert!(c.status().error.is_none());
}
#[tokio::test]
async fn cloned_views_share_one_operation_and_publish_only_system_confirmation() {
    let (c, mut rx) = harness();
    confirm(&c, &mut rx, registration(false, true)).await;
    let view = c.clone();
    c.set(true).unwrap();
    assert!(view.status().busy && view.status().saving);
    assert!(!view.status().registration.unwrap().enabled);
    assert!(view.refresh().is_err());
    assert!(view.set(false).is_err());
    let r = rx.recv().await.unwrap();
    assert_eq!(r.enabled, Some(true));
    r.reply.send(Ok(registration(true, true))).unwrap();
    view.wait().await;
    assert!(view.status().confirmed && view.status().registration.unwrap().enabled);
    c.set(true).unwrap();
    assert!(rx.try_recv().is_err());
}
#[tokio::test]
async fn failed_or_partial_write_requires_read_before_next_mutation() {
    let (c, mut rx) = harness();
    confirm(&c, &mut rx, registration(false, true)).await;
    c.set(true).unwrap();
    rx.recv().await.unwrap().reply.send(Err(error())).unwrap();
    c.wait().await;
    assert!(!c.status().confirmed);
    assert!(!c.status().registration.unwrap().enabled);
    assert!(c.set(true).is_err());
    // The system may have accepted a write before returning an error. Reread, never blindly roll back.
    confirm(&c, &mut rx, registration(true, true)).await;
    assert!(c.status().registration.unwrap().enabled);
    c.set(false).unwrap();
    rx.recv()
        .await
        .unwrap()
        .reply
        .send(Ok(registration(true, true)))
        .unwrap();
    c.wait().await;
    assert!(!c.status().confirmed);
    assert!(c.status().error.is_some());
    confirm(&c, &mut rx, registration(true, true)).await;
}
#[tokio::test]
async fn failed_refresh_retains_last_value_but_revokes_confirmation() {
    let (c, mut rx) = harness();
    confirm(&c, &mut rx, registration(true, true)).await;
    c.refresh().unwrap();
    rx.recv().await.unwrap().reply.send(Err(error())).unwrap();
    c.wait().await;
    assert!(c.status().registration.unwrap().enabled);
    assert!(!c.status().confirmed);
    assert!(c.set(false).is_err());
    confirm(&c, &mut rx, registration(false, true)).await;
    assert!(!c.status().registration.unwrap().enabled);
}
#[tokio::test]
async fn readonly_preview_is_observable_but_cannot_write() {
    let (c, mut rx) = harness();
    confirm(&c, &mut rx, registration(true, false)).await;
    assert!(c.status().confirmed);
    assert!(c.set(false).is_err());
    assert!(c.set(true).is_err());
    assert!(rx.try_recv().is_err());
    confirm(&c, &mut rx, registration(false, false)).await;
    assert!(!c.status().registration.unwrap().enabled);
}
#[tokio::test]
async fn shutdown_waits_existing_operation_and_rejects_future_calls() {
    let (c, mut rx) = harness();
    confirm(&c, &mut rx, registration(false, true)).await;
    c.set(true).unwrap();
    let r = rx.recv().await.unwrap();
    let closing = c.clone();
    let task = tokio::spawn(async move { closing.shutdown().await });
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    assert!(c.refresh().is_err());
    r.reply.send(Ok(registration(true, true))).unwrap();
    task.await.unwrap();
    assert!(c.status().confirmed);
    assert!(c.set(false).is_err());
}
