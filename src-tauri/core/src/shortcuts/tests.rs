use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;
struct Store {
    gate: Notify,
    fail: AtomicBool,
}
impl ShortcutStore for Store {
    fn save(&self, _: ShortcutSettings) -> SaveFuture<'_> {
        Box::pin(async {
            self.gate.notified().await;
            if self.fail.load(Ordering::SeqCst) {
                Err(AppError::Persistence("denied".into()))
            } else {
                Ok(())
            }
        })
    }
}
fn key() -> ShortcutBinding {
    ShortcutBinding {
        code: "Equal".into(),
        ctrl: true,
        alt: false,
        shift: true,
    }
}
#[test]
fn editing_validates_conflicts_reserved_keys_and_keeps_other_actions() {
    let original = ShortcutSettings::default();
    let next = FontAction::Increase.edit(&original, Some(key())).unwrap();
    assert_eq!(next.terminal_copy, original.terminal_copy);
    assert!(FontAction::Increase
        .edit(&original, Some(original.terminal_copy.clone()))
        .is_err());
    assert!(FontAction::Increase
        .edit(
            &original,
            Some(ShortcutBinding {
                code: "F4".into(),
                ctrl: false,
                alt: true,
                shift: false
            })
        )
        .is_err());
    let cleared = FontAction::Decrease.edit(&next, None).unwrap();
    assert!(cleared.terminal_font_decrease.is_none());
    assert_eq!(reset_fonts(&cleared).unwrap(), original);
}
#[tokio::test]
async fn live_bindings_only_change_after_success_and_busy_saves_are_rejected() {
    let store = Arc::new(Store {
        gate: Notify::new(),
        fail: AtomicBool::new(false),
    });
    let original = ShortcutSettings::default();
    let controller = Controller::new(
        original.clone(),
        store.clone(),
        tokio::runtime::Handle::current(),
    );
    let next = FontAction::Increase.edit(&original, Some(key())).unwrap();
    controller.save(next.clone()).unwrap();
    assert_eq!(controller.status().value, original);
    assert!(controller.save(next.clone()).is_err());
    store.gate.notify_one();
    controller.wait().await.unwrap();
    assert_eq!(controller.status().value, next);
    assert_eq!(controller.status().revision, 1);
    controller.shutdown().await.unwrap();
    assert!(controller.save(original).is_err());
}
#[tokio::test]
async fn failed_save_keeps_last_binding_and_cancelled_waiter_does_not_abort_retry() {
    let store = Arc::new(Store {
        gate: Notify::new(),
        fail: AtomicBool::new(true),
    });
    let original = ShortcutSettings::default();
    let controller = Controller::new(
        original.clone(),
        store.clone(),
        tokio::runtime::Handle::current(),
    );
    let next = FontAction::Increase.edit(&original, None).unwrap();
    controller.save(next.clone()).unwrap();
    store.gate.notify_one();
    assert!(controller.wait().await.is_err());
    assert_eq!(controller.status().value, original);
    assert_eq!(controller.status().revision, 0);
    store.fail.store(false, Ordering::SeqCst);
    controller.save(next.clone()).unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), controller.shutdown())
            .await
            .is_err()
    );
    store.gate.notify_one();
    controller.shutdown().await.unwrap();
    assert_eq!(controller.status().value, next);
}

#[test]
fn dropping_executor_before_first_poll_publishes_a_save_failure() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let store = Arc::new(Store {
        gate: Notify::new(),
        fail: AtomicBool::new(false),
    });
    let original = ShortcutSettings::default();
    let controller = Controller::new(original.clone(), store, runtime.handle().clone());
    controller
        .save(FontAction::Increase.edit(&original, None).unwrap())
        .unwrap();
    drop(runtime);
    assert!(!controller.status().saving);
    assert!(controller.status().error.is_some());
    assert_eq!(controller.status().value, original);
}

#[test]
fn displayed_binding_uses_key_labels_without_exposing_physical_codes() {
    assert_eq!(format(&Some(key()), false), "Ctrl+Shift+=");
    assert_eq!(format(&None, true), "Not set");
}
