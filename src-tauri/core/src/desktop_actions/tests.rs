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

#[tokio::test]
async fn invalid_download_destination_requests_never_reach_platform() {
    let f = fake();
    let c = Controller::new(f.clone(), tokio::runtime::Handle::current());
    for name in ["", "..", "dir/file", "dir\\file", "bad\0name"] {
        assert!(c
            .start(Request::TransferDestination {
                owner: 1,
                suggested_name: Some(name.into()),
                english: true
            })
            .is_err());
    }
    assert!(c
        .start(Request::TransferDestination {
            owner: 0,
            suggested_name: None,
            english: true
        })
        .is_err());
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn download_destination_cancel_and_error_remain_distinct_and_retryable() {
    let f = fake();
    f.gate.send_replace(true);
    let c = Controller::new(f.clone(), tokio::runtime::Handle::current());
    *f.result.lock().unwrap() = Ok(Outcome::TransferDestination(None));
    let request = || Request::TransferDestination {
        owner: 1,
        suggested_name: Some("中文.bin".into()),
        english: false,
    };
    c.start(request()).unwrap();
    c.wait().await;
    assert_eq!(
        c.status().completed.unwrap().1.unwrap(),
        Outcome::TransferDestination(None)
    );
    *f.result.lock().unwrap() = Err(AppError::Internal("chooser failed".into()));
    c.start(request()).unwrap();
    c.wait().await;
    assert!(c.status().completed.unwrap().1.is_err());
    *f.result.lock().unwrap() = Ok(Outcome::TransferDestination(Some("destination".into())));
    c.start(request()).unwrap();
    c.wait().await;
    assert_eq!(
        c.status().completed.unwrap().1.unwrap(),
        Outcome::TransferDestination(Some("destination".into()))
    );
}

#[tokio::test]
async fn observed_destination_survives_later_desktop_requests_and_dropped_observer_does_not_block_shutdown(
) {
    let f = fake();
    f.gate.send_replace(true);
    let c = Controller::new(f.clone(), tokio::runtime::Handle::current());
    *f.result.lock().unwrap() = Ok(Outcome::TransferDestination(Some(
        "frozen-destination".into(),
    )));
    let first = c
        .start_observed(Request::TransferDestination {
            owner: 1,
            suggested_name: Some("name".into()),
            english: true,
        })
        .unwrap();
    c.wait().await;
    *f.result.lock().unwrap() = Ok(Outcome::Copied);
    let second = c.start_observed(Request::CopyText("copy".into())).unwrap();
    drop(second);
    c.shutdown().await;
    assert_eq!(
        first.result().unwrap().unwrap(),
        Outcome::TransferDestination(Some("frozen-destination".into()))
    );
    assert!(matches!(
        c.status().completed,
        Some((_, Ok(Outcome::Copied)))
    ));
}

#[tokio::test]
async fn log_folder_is_single_flight_and_observer_survives_other_desktop_results() {
    let f = fake();
    let c = Controller::new(f.clone(), tokio::runtime::Handle::current());
    *f.result.lock().unwrap() = Err(AppError::Internal("opener refused".into()));
    let first = c.start_observed(Request::OpenLogDirectory).unwrap();
    assert!(c.start(Request::OpenLogDirectory).is_err());
    f.gate.send_replace(true);
    c.wait().await;
    assert!(first.result().unwrap().is_err());
    *f.result.lock().unwrap() = Ok(Outcome::LogDirectoryOpened);
    let retry = c.start_observed(Request::OpenLogDirectory).unwrap();
    c.wait().await;
    *f.result.lock().unwrap() = Ok(Outcome::Copied);
    c.start(Request::CopyText("later".into())).unwrap();
    c.wait().await;
    assert_eq!(
        retry.result().unwrap().unwrap(),
        Outcome::LogDirectoryOpened
    );
    c.shutdown().await;
    assert!(c.start(Request::OpenLogDirectory).is_err());
}
