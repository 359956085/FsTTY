use super::*;
use tokio::sync::{mpsc, oneshot};
type Reply = oneshot::Sender<Result<Outcome, AppError>>;
type Requests = mpsc::UnboundedReceiver<(Action, Reply)>;
struct Fixture(mpsc::UnboundedSender<(Action, Reply)>);
impl Store for Fixture {
    fn run(&self, a: Action) -> Task<'_> {
        let (tx, rx) = oneshot::channel();
        self.0.send((a, tx)).unwrap();
        Box::pin(async { rx.await.unwrap() })
    }
}
fn fixture() -> (Controller, Requests) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
        Controller::new(
            Arc::new(Fixture(tx)),
            tokio::runtime::Handle::current(),
            "original guide".into(),
        ),
        rx,
    )
}
fn values() -> Values {
    Values {
        stdio: false,
        http: false,
        port: 37653,
        running: false,
        running_port: None,
    }
}
fn inspected(ready: bool) -> Outcome {
    Outcome::Inspected {
        capabilities: vec![
            LocalAgentCapability {
                target: LocalAgentTarget::Codex,
                installed: true,
                state: LocalAgentSetupState::Missing,
                detail: None,
            },
            LocalAgentCapability {
                target: LocalAgentTarget::Claude,
                installed: false,
                state: LocalAgentSetupState::NotDetected,
                detail: None,
            },
        ],
        values: values(),
        runtime_ready: ready,
    }
}
#[tokio::test]
async fn inspection_selects_only_installed_clients_and_runtime_must_be_ready() {
    let (c, mut rx) = fixture();
    c.open(LocalAgentTransport::Stdio).unwrap();
    assert!(c.open(LocalAgentTransport::Http).is_err());
    assert_eq!(c.status().transport, LocalAgentTransport::Stdio);
    rx.recv()
        .await
        .unwrap()
        .1
        .send(Ok(inspected(false)))
        .unwrap();
    c.wait().await;
    assert_eq!(*c.status().selected, vec![LocalAgentTarget::Codex]);
    assert!(c.select(1, true).is_err());
    assert!(c.select(99, true).is_err());
    assert!(c.configure().is_err());
    c.refresh().unwrap();
    rx.recv()
        .await
        .unwrap()
        .1
        .send(Ok(inspected(true)))
        .unwrap();
    c.wait().await;
    c.select(0, false).unwrap();
    assert!(c.configure().is_err());
    c.select(0, true).unwrap();
    c.configure().unwrap();
    let (a, tx) = rx.recv().await.unwrap();
    assert!(matches!(
        a,
        Action::Configure {
            expected_port: 37653,
            ..
        }
    ));
    tx.send(Ok(Outcome::Configured {
        results: vec![],
        values: values(),
    }))
    .unwrap();
    c.wait().await;
    assert_eq!(c.status().mutation_revision, 1);
}
#[tokio::test]
async fn cancelled_inspection_never_reopens_or_overwrites_next_view() {
    let (c, mut rx) = fixture();
    c.open(LocalAgentTransport::Http).unwrap();
    let (_, tx) = rx.recv().await.unwrap();
    assert!(c.close());
    tx.send(Ok(inspected(true))).unwrap();
    c.wait().await;
    assert!(!c.status().open);
    assert!(c.status().capabilities.is_empty());
    c.open(LocalAgentTransport::Stdio).unwrap();
    rx.recv()
        .await
        .unwrap()
        .1
        .send(Err(AppError::Internal("read failure".into())))
        .unwrap();
    c.wait().await;
    assert!(c.status().error.is_some());
    assert!(!c.status().loaded);
}
#[tokio::test]
async fn writes_survive_view_loss_cannot_be_cancelled_and_shutdown_joins() {
    let (c, mut rx) = fixture();
    c.open(LocalAgentTransport::Http).unwrap();
    rx.recv()
        .await
        .unwrap()
        .1
        .send(Ok(inspected(true)))
        .unwrap();
    c.wait().await;
    c.configure().unwrap();
    let (_, tx) = rx.recv().await.unwrap();
    assert!(!c.close());
    assert!(c.select(0, false).is_err());
    let close = c.clone();
    let task = tokio::spawn(async move { close.shutdown().await });
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    tx.send(Err(AppError::Persistence("partial write failed".into())))
        .unwrap();
    task.await.unwrap();
    assert_eq!(c.status().mutation_revision, 1);
    assert!(!c.status().busy);
    assert!(c.status().error.is_some());
    assert!(c.open(LocalAgentTransport::Stdio).is_err());
}
#[test]
fn manual_steps_and_guide_use_original_identity() {
    let prompt = LocalAgentConfigureResult {
        target: LocalAgentTarget::Cursor,
        mcp_status: LocalAgentStepStatus::Configured,
        prompt_status: LocalAgentStepStatus::ManualRequired,
        message: None,
    };
    assert!(needs_manual_prompt(&prompt));
    assert!(!needs_manual_prompt(&LocalAgentConfigureResult {
        mcp_status: LocalAgentStepStatus::Failed,
        ..prompt
    }));
    assert_eq!(LocalAgentTarget::ALL.len(), 8);
    assert_eq!(
        LocalAgentTarget::from_index(7),
        Some(LocalAgentTarget::TraeCn)
    );
}
