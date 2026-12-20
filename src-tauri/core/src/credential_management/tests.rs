use super::*;
use tokio::sync::oneshot;
type OperationReply = (Operation, oneshot::Sender<Result<(), AppError>>);
#[derive(Default)]
struct Fake {
    loads: Mutex<Vec<oneshot::Sender<Result<Snapshot, AppError>>>>,
    operations: Mutex<Vec<OperationReply>>,
}
impl Store for Fake {
    fn snapshot(&self) -> ResultFuture<'_, Snapshot> {
        let (tx, rx) = oneshot::channel();
        self.loads.lock().unwrap().push(tx);
        Box::pin(async { rx.await.unwrap() })
    }
    fn apply(&self, op: Operation) -> ResultFuture<'_, ()> {
        let (tx, rx) = oneshot::channel();
        self.operations.lock().unwrap().push((op, tx));
        Box::pin(async { rx.await.unwrap() })
    }
}
fn data(n: usize) -> Snapshot {
    Snapshot {
        required: true,
        available: true,
        message: None,
        entries: (0..n)
            .map(|i| Entry {
                id: uuid::Uuid::from_u128((i + 1) as u128).to_string(),
                name: format!("Host {i}"),
                state: if i == 0 {
                    CredentialState::Stored
                } else {
                    CredentialState::MigrationRequired
                },
            })
            .collect(),
    }
}
fn setup() -> (Controller, Arc<Fake>) {
    let f = Arc::new(Fake::default());
    (
        Controller::new(f.clone(), tokio::runtime::Handle::current()),
        f,
    )
}
async fn load(f: &Fake, value: Result<Snapshot, AppError>) {
    for _ in 0..100 {
        if !f.loads.lock().unwrap().is_empty() {
            f.loads.lock().unwrap().remove(0).send(value).ok().unwrap();
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("no read")
}
async fn op(f: &Fake) -> (Operation, oneshot::Sender<Result<(), AppError>>) {
    for _ in 0..100 {
        if !f.operations.lock().unwrap().is_empty() {
            return f.operations.lock().unwrap().remove(0);
        }
        tokio::task::yield_now().await;
    }
    panic!("no operation")
}
async fn initial(c: &Controller, f: &Fake, n: usize) {
    c.start(Action::Refresh).unwrap();
    load(f, Ok(data(n))).await;
    c.wait().await;
}
#[tokio::test]
async fn refresh_is_single_flight_and_failed_read_clears_previous_rows() {
    let (c, f) = setup();
    assert!(c.start(Action::Repair(0)).is_err());
    c.start(Action::Refresh).unwrap();
    assert!(c.start(Action::Refresh).is_err());
    load(&f, Ok(data(2))).await;
    c.wait().await;
    assert_eq!(c.status().snapshot.unwrap().entries.len(), 2);
    c.start(Action::Refresh).unwrap();
    assert!(c.status().snapshot.is_none());
    load(&f, Err(AppError::Internal("offline".into()))).await;
    c.wait().await;
    assert!(c.status().snapshot.is_none());
    assert!(c.status().error.is_some());
    assert!(c.start(Action::Batch(c.status().revision)).is_err());
}
#[tokio::test]
async fn stale_and_managed_ids_rejected_and_batch_is_bounded() {
    let (c, f) = setup();
    initial(&c, &f, 40).await;
    let r = c.status().revision;
    assert!(c
        .start(Action::One(r - 1, data(2).entries[1].id.clone()))
        .is_err());
    assert!(c
        .start(Action::One(r, data(2).entries[0].id.clone()))
        .is_err());
    assert!(c
        .start(Action::One(r, uuid::Uuid::new_v4().to_string()))
        .is_err());
    c.start(Action::Batch(r)).unwrap();
    let (operation, reply) = op(&f).await;
    let Operation::Batch(ids) = operation else {
        panic!()
    };
    assert_eq!(ids.len(), 32);
    assert_eq!(ids[0], data(2).entries[1].id);
    reply.send(Ok(())).unwrap();
    load(&f, Ok(data(1))).await;
    c.wait().await;
    assert_eq!(c.status().mutation_revision, 1);
    assert!(c.start(Action::Batch(c.status().revision)).is_err());
}
#[tokio::test]
async fn failed_migration_refreshes_partial_state_without_resubmitting() {
    let (c, f) = setup();
    initial(&c, &f, 3).await;
    c.start(Action::One(
        c.status().revision,
        data(2).entries[1].id.clone(),
    ))
    .unwrap();
    let (o, reply) = op(&f).await;
    assert!(matches!(o, Operation::One(_)));
    reply
        .send(Err(AppError::Credential("cancelled".into())))
        .unwrap();
    load(&f, Ok(data(1))).await;
    c.wait().await;
    assert_eq!(c.status().snapshot.unwrap().entries.len(), 1);
    assert!(c.status().error.is_some());
    assert!(f.operations.lock().unwrap().is_empty());
    assert_eq!(c.status().mutation_revision, 1);
}
#[tokio::test]
async fn repair_requires_unavailable_service_and_refreshes_after_approval() {
    let (c, f) = setup();
    initial(&c, &f, 0).await;
    assert!(c.start(Action::Repair(c.status().revision)).is_err());
    c.start(Action::Refresh).unwrap();
    let mut unavailable = data(0);
    unavailable.available = false;
    load(&f, Ok(unavailable)).await;
    c.wait().await;
    c.start(Action::Repair(c.status().revision)).unwrap();
    let (o, reply) = op(&f).await;
    assert!(matches!(o, Operation::Repair));
    reply.send(Ok(())).unwrap();
    load(&f, Ok(data(0))).await;
    c.wait().await;
    assert!(c.status().snapshot.unwrap().available);
}
#[tokio::test]
async fn view_release_does_not_cancel_approval_and_shutdown_waits() {
    let (c, f) = setup();
    initial(&c, &f, 2).await;
    c.start(Action::Batch(c.status().revision)).unwrap();
    let (_, reply) = op(&f).await;
    let closing = c.clone();
    let task = tokio::spawn(async move { closing.shutdown().await });
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    assert!(c.start(Action::Refresh).is_err());
    drop(c);
    reply.send(Ok(())).unwrap();
    load(&f, Ok(data(1))).await;
    task.await.unwrap();
}
#[tokio::test]
async fn invalid_snapshots_fail_closed() {
    let (c, f) = setup();
    c.start(Action::Refresh).unwrap();
    let mut invalid = data(2);
    invalid.entries[1].id = invalid.entries[0].id.clone();
    load(&f, Ok(invalid)).await;
    c.wait().await;
    assert!(c.status().snapshot.is_none());
    assert!(c.status().error.is_some());
}
