use super::*;
use tokio::sync::{mpsc, oneshot};
type Reply = oneshot::Sender<Result<Outcome, AppError>>;
type Requests = mpsc::UnboundedReceiver<(Action, Reply)>;
struct Fixture(mpsc::UnboundedSender<(Action, oneshot::Sender<Result<Outcome, AppError>>)>);
impl Store for Fixture {
    fn run(&self, a: Action) -> Task<'_> {
        let (tx, rx) = oneshot::channel();
        self.0.send((a, tx)).unwrap();
        Box::pin(async { rx.await.unwrap() })
    }
}
fn value() -> Values {
    Values {
        stdio: false,
        http: false,
        port: 37653,
        running: false,
        running_port: None,
    }
}
fn fixture() -> (Controller, Requests) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
        Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current()),
        rx,
    )
}
#[tokio::test]
async fn confirmed_reads_single_flight_and_failure_require_reconciliation() {
    let (c, mut rx) = fixture();
    assert!(c.submit(Action::Stdio(true)).is_err());
    c.submit(Action::Read).unwrap();
    let (_, tx) = rx.recv().await.unwrap();
    assert!(c.submit(Action::Read).is_err());
    tx.send(Ok(Outcome::Values(value()))).unwrap();
    c.wait().await;
    assert!(c.status().confirmed);
    c.submit(Action::Http(true)).unwrap();
    let (_, tx) = rx.recv().await.unwrap();
    tx.send(Err(AppError::Persistence("disk failure".into())))
        .unwrap();
    c.wait().await;
    assert!(!c.status().confirmed);
    assert_eq!(c.status().value, Some(value()));
    assert!(c.submit(Action::Stdio(true)).is_err());
    c.submit(Action::Read).unwrap();
    rx.recv()
        .await
        .unwrap()
        .1
        .send(Ok(Outcome::Values(value())))
        .unwrap();
    c.wait().await;
    assert!(c.status().error.is_none());
}
#[tokio::test]
async fn dismissed_secret_preview_cannot_reappear_and_failure_does_not_revoke_confirmed_values() {
    let (c, mut rx) = fixture();
    c.submit(Action::Read).unwrap();
    rx.recv()
        .await
        .unwrap()
        .1
        .send(Ok(Outcome::Values(value())))
        .unwrap();
    c.wait().await;
    c.submit(Action::Preview(Transport::Http, Client::Codex))
        .unwrap();
    let (_, tx) = rx.recv().await.unwrap();
    c.dismiss_preview();
    tx.send(Ok(Outcome::Preview("secret".into()))).unwrap();
    c.wait().await;
    assert!(c.status().preview.is_none());
    c.submit(Action::Preview(Transport::Stdio, Client::Dsh))
        .unwrap();
    rx.recv()
        .await
        .unwrap()
        .1
        .send(Err(AppError::Internal("not prepared".into())))
        .unwrap();
    c.wait().await;
    assert!(c.status().confirmed);
}
#[tokio::test]
async fn application_shutdown_joins_worker_even_after_view_disposal() {
    let (c, mut rx) = fixture();
    c.submit(Action::Read).unwrap();
    let (_, tx) = rx.recv().await.unwrap();
    let x = c.clone();
    let stop = tokio::spawn(async move { x.shutdown().await });
    tokio::task::yield_now().await;
    assert!(!stop.is_finished());
    tx.send(Ok(Outcome::Values(value()))).unwrap();
    stop.await.unwrap();
    assert!(c.submit(Action::Read).is_err());
}
#[test]
fn port_and_client_validation() {
    for s in ["", "0", "65536", "-1", "+22", " 22", "22.0", "２２"] {
        assert_eq!(parse_port(s), None);
    }
    assert_eq!(parse_port("65535"), Some(65535));
    assert_eq!(parse_port("00022"), Some(22));
    for i in 0..7 {
        assert!(Client::from_index(i).is_some());
    }
    assert!(Client::from_index(7).is_none());
}
