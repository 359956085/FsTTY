use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
struct Fake {
    gate: watch::Sender<bool>,
    calls: AtomicUsize,
    result: Mutex<Result<Outcome, AppError>>,
}
impl Platform for Fake {
    fn perform(&self, _: Request) -> ResultFuture<'_> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut gate = self.gate.subscribe();
            while !*gate.borrow_and_update() {
                gate.changed().await.unwrap();
            }
            self.result.lock().unwrap().clone()
        })
    }
}
fn fake() -> Arc<Fake> {
    Arc::new(Fake {
        gate: watch::channel(false).0,
        calls: AtomicUsize::new(0),
        result: Mutex::new(Ok(Outcome::Directory(Some("C:\\测试".into())))),
    })
}
fn request() -> Request {
    Request::Directory {
        owner: 1,
        initial: String::new(),
        english: false,
    }
}
#[tokio::test]
async fn busy_cancel_error_retry_and_request_identity() {
    let f = fake();
    let c = Controller::new(f.clone(), tokio::runtime::Handle::current());
    let id = c.start(request()).unwrap();
    assert!(matches!(c.start(request()), Err(AppError::Busy(_))));
    assert!(c.status().busy);
    f.gate.send_replace(true);
    c.wait().await;
    assert!(matches!(c.status().completed,Some((n,Ok(Outcome::Directory(Some(_))))) if n==id));
    *f.result.lock().unwrap() = Ok(Outcome::Directory(None));
    let next = c.start(request()).unwrap();
    assert!(next > id);
    c.wait().await;
    assert_eq!(
        c.status().completed.unwrap().1.unwrap(),
        Outcome::Directory(None)
    );
    *f.result.lock().unwrap() = Err(AppError::Internal("picker failed".into()));
    c.start(request()).unwrap();
    c.wait().await;
    assert!(c.status().completed.unwrap().1.is_err());
    *f.result.lock().unwrap() = Ok(Outcome::Copied);
    c.start(Request::CopyText("plain".into())).unwrap();
    c.wait().await;
    assert_eq!(c.status().completed.unwrap().1.unwrap(), Outcome::Copied);
}
#[tokio::test]
async fn dropped_observer_does_not_cancel_shutdown_or_platform() {
    let f = fake();
    let c = Controller::new(f.clone(), tokio::runtime::Handle::current());
    c.start(request()).unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), c.shutdown())
            .await
            .is_err()
    );
    assert!(c.start(request()).is_err());
    f.gate.send_replace(true);
    c.wait().await;
    assert!(!c.status().busy);
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
}
#[test]
fn executor_drop_publishes_completion_even_before_first_poll() {
    let r = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let c = Controller::new(fake(), r.handle().clone());
    c.start(request()).unwrap();
    drop(r);
    assert!(!c.status().busy);
    assert!(c.status().completed.unwrap().1.is_err());
}
#[tokio::test]
async fn invalid_requests_never_reach_platform() {
    let f = fake();
    let c = Controller::new(f.clone(), tokio::runtime::Handle::current());
    assert!(c
        .start(Request::Directory {
            owner: 0,
            initial: String::new(),
            english: false
        })
        .is_err());
    assert!(c.start(Request::CopyText("a\0b".into())).is_err());
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    assert!(!c.status().busy);
}
#[test]
fn choices_and_information_export_preserve_values_without_secrets() {
    let g = vec![
        WorkspaceSessionGroup {
            name: "未分组".into(),
            sessions: vec![],
        },
        WorkspaceSessionGroup {
            name: " Prod ".into(),
            sessions: vec![],
        },
        WorkspaceSessionGroup {
            name: "Prod".into(),
            sessions: vec![],
        },
        WorkspaceSessionGroup {
            name: "开发".into(),
            sessions: vec![],
        },
    ];
    assert_eq!(groups(&g), ["", "Prod", "开发"]);
    let local = crate::models::LocalSession {
        id: "x".into(),
        name: "Work".into(),
        group: "Prod".into(),
        tags: vec!["secret tag".into()],
        shell: LocalShell::GitBash,
        starting_directory: "C:\\目录".into(),
        run_as_admin: true,
    };
    assert_eq!(
        session_info(&WorkspaceSession::Local(local)),
        "Work Git Bash · C:\\目录"
    );
    let ssh = WorkspaceSession::Ssh(crate::models::SessionProfile {
        id: "x".into(),
        name: "Server".into(),
        host: "host".into(),
        port: 2222,
        username: "me".into(),
        group: "Prod".into(),
        tags: vec![],
        auth: crate::models::SessionAuth::PrivateKey {
            source: crate::models::PrivateKeySource::Inline,
            path: Some("secret path".into()),
            passphrase_required: true,
        },
        credential_state: crate::models::CredentialState::Stored,
        login_save_prompted: false,
    });
    assert_eq!(session_info(&ssh), "Server me@host");
}
