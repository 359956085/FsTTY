use super::*;
use std::sync::Mutex;
use tokio::sync::oneshot;
type Reply = oneshot::Sender<Result<(), AppError>>;
#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<(Change, Reply)>>,
}
impl Store for Fake {
    fn save(&self, change: Change) -> SaveFuture<'_> {
        let (tx, rx) = oneshot::channel();
        self.calls.lock().unwrap().push((change, tx));
        Box::pin(async { rx.await.unwrap() })
    }
}
fn setup() -> (Controller, Arc<Fake>) {
    let f = Arc::new(Fake::default());
    (
        Controller::new(
            Values {
                language: Language::ZhCn,
                local_highlight: true,
                remote_clipboard: true,
                log_inputs: false,
                auto_update: true,
                update_source: UpdateSourcePreference::Auto,
                proxy_enabled: false,
                proxy_address: String::new(),
            },
            f.clone(),
            tokio::runtime::Handle::current(),
        ),
        f,
    )
}
async fn ready(f: &Fake) {
    for _ in 0..100 {
        if !f.calls.lock().unwrap().is_empty() {
            return;
        }
        tokio::task::yield_now().await
    }
    panic!("store not called")
}
#[tokio::test]
async fn changes_publish_only_after_success_and_busy_requests_do_not_overwrite() {
    let (c, f) = setup();
    let original = c.status().value.language.clone();
    let lang = if original == Language::ZhCn {
        Language::EnUs
    } else {
        Language::ZhCn
    };
    c.change(Change::Language(lang.clone())).unwrap();
    assert!(c.status().saving);
    assert!(c.status().value.language == original);
    assert!(c.change(Change::LocalHighlight(false)).is_err());
    ready(&f).await;
    let (change, reply) = f.calls.lock().unwrap().remove(0);
    assert!(matches!(change, Change::Language(_)));
    reply.send(Ok(())).unwrap();
    c.wait().await.unwrap();
    assert!(c.status().value.language == lang);
    assert!(c.status().value.local_highlight);
}
#[tokio::test]
async fn failure_keeps_confirmed_choice_retry_succeeds_and_view_release_does_not_cancel() {
    let (c, f) = setup();
    let original = c.status().value.remote_clipboard;
    c.change(Change::RemoteClipboard(!original)).unwrap();
    ready(&f).await;
    f.calls
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Err(AppError::Internal("save denied".into())))
        .unwrap();
    assert!(c.wait().await.is_err());
    assert_eq!(c.status().value.remote_clipboard, original);
    c.change(Change::RemoteClipboard(!original)).unwrap();
    let resumed = c.clone();
    drop(c);
    ready(&f).await;
    f.calls.lock().unwrap().remove(0).1.send(Ok(())).unwrap();
    resumed.wait().await.unwrap();
    assert_eq!(resumed.status().value.remote_clipboard, !original);
}
#[tokio::test]
async fn proxy_normalizes_and_validates_only_when_enabled_without_leaking_unrelated_fields() {
    let (c, f) = setup();
    assert!(c
        .change(Change::Proxy {
            enabled: true,
            address: "ftp://localhost".into()
        })
        .is_err());
    assert!(c
        .change(Change::Proxy {
            enabled: true,
            address: " ".into()
        })
        .is_err());
    assert!(f.calls.lock().unwrap().is_empty());
    c.change(Change::Proxy {
        enabled: false,
        address: " unfinished address ".into(),
    })
    .unwrap();
    ready(&f).await;
    let (change, reply) = f.calls.lock().unwrap().remove(0);
    match change {
        Change::Proxy { enabled, address } => {
            assert!(!enabled);
            assert_eq!(address, "unfinished address")
        }
        _ => panic!(),
    };
    reply.send(Ok(())).unwrap();
    c.wait().await.unwrap();
    assert_eq!(c.status().value.proxy_address, "unfinished address");
    c.change(Change::Proxy {
        enabled: true,
        address: " socks5://127.0.0.1:1080 ".into(),
    })
    .unwrap();
    ready(&f).await;
    f.calls.lock().unwrap().remove(0).1.send(Ok(())).unwrap();
    c.wait().await.unwrap();
    assert_eq!(c.status().value.proxy_address, "socks5://127.0.0.1:1080");
    assert!(c.status().value.proxy_enabled);
}
#[tokio::test]
async fn shutdown_waits_for_pending_save_and_rejects_later_edits() {
    let (c, f) = setup();
    c.change(Change::LocalHighlight(false)).unwrap();
    ready(&f).await;
    let other = c.clone();
    let closing = tokio::spawn(async move { other.shutdown().await });
    tokio::task::yield_now().await;
    assert!(!closing.is_finished());
    assert!(c.change(Change::RemoteClipboard(false)).is_err());
    f.calls.lock().unwrap().remove(0).1.send(Ok(())).unwrap();
    closing.await.unwrap().unwrap();
    assert!(c.change(Change::LocalHighlight(true)).is_err());
}

#[tokio::test]
async fn unchanged_fields_do_not_write_and_each_edit_uses_latest_confirmed_values() {
    let (c, f) = setup();
    c.change(Change::Language(Language::ZhCn)).unwrap();
    assert!(!c.status().saving);
    assert!(f.calls.lock().unwrap().is_empty());
    c.change(Change::Language(Language::EnUs)).unwrap();
    ready(&f).await;
    f.calls.lock().unwrap().remove(0).1.send(Ok(())).unwrap();
    c.wait().await.unwrap();
    c.change(Change::LocalHighlight(false)).unwrap();
    ready(&f).await;
    f.calls.lock().unwrap().remove(0).1.send(Ok(())).unwrap();
    c.wait().await.unwrap();
    assert!(c.status().value.language == Language::EnUs);
    assert!(!c.status().value.local_highlight);
    c.change(Change::LocalHighlight(false)).unwrap();
    assert!(f.calls.lock().unwrap().is_empty());
    c.shutdown().await.unwrap();
    assert!(c.change(Change::LocalHighlight(false)).is_err());
}

#[tokio::test]
async fn log_input_opt_in_is_confirmed_only_and_failure_can_retry_without_other_field_changes() {
    let (c, f) = setup();
    assert!(!c.status().value.log_inputs);
    c.change(Change::LogInputs(false)).unwrap();
    assert!(f.calls.lock().unwrap().is_empty());
    c.change(Change::LogInputs(true)).unwrap();
    assert!(!c.status().value.log_inputs);
    assert!(c.change(Change::LogInputs(false)).is_err());
    ready(&f).await;
    let (change, reply) = f.calls.lock().unwrap().remove(0);
    assert!(matches!(change, Change::LogInputs(true)));
    reply
        .send(Err(AppError::Persistence("denied".into())))
        .unwrap();
    assert!(c.wait().await.is_err());
    assert!(!c.status().value.log_inputs);
    c.change(Change::LogInputs(true)).unwrap();
    ready(&f).await;
    f.calls.lock().unwrap().remove(0).1.send(Ok(())).unwrap();
    c.wait().await.unwrap();
    assert!(c.status().value.log_inputs);
    assert!(c.status().value.remote_clipboard);
    c.change(Change::LogInputs(false)).unwrap();
    ready(&f).await;
    f.calls.lock().unwrap().remove(0).1.send(Ok(())).unwrap();
    c.shutdown().await.unwrap();
    assert!(!c.status().value.log_inputs);
}

#[tokio::test]
async fn update_preferences_fail_restore_and_preserve_other_confirmed_fields() {
    let (c, f) = setup();
    c.change(Change::AutoUpdate(false)).unwrap();
    ready(&f).await;
    f.calls
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Err(AppError::Persistence("denied".into())))
        .unwrap();
    assert!(c.wait().await.is_err());
    assert!(c.status().value.auto_update);
    c.change(Change::AutoUpdate(false)).unwrap();
    ready(&f).await;
    f.calls.lock().unwrap().remove(0).1.send(Ok(())).unwrap();
    c.wait().await.unwrap();
    c.change(Change::UpdateSource(UpdateSourcePreference::Mirror))
        .unwrap();
    ready(&f).await;
    let (change, reply) = f.calls.lock().unwrap().remove(0);
    assert!(matches!(
        change,
        Change::UpdateSource(UpdateSourcePreference::Mirror)
    ));
    reply.send(Ok(())).unwrap();
    c.shutdown().await.unwrap();
    let v = c.status().value;
    assert!(!v.auto_update);
    assert_eq!(v.update_source, UpdateSourcePreference::Mirror);
    assert!(v.remote_clipboard);
    assert_eq!(v.language, Language::ZhCn);
}
