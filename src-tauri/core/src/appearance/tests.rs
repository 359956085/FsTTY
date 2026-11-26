use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::time::{advance, timeout};
struct Store {
    value: Mutex<Appearance>,
    calls: Mutex<Vec<Change>>,
    allowed: watch::Sender<bool>,
    fail: AtomicUsize,
    active: AtomicUsize,
    max_active: AtomicUsize,
}
impl Store {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            value: Mutex::new(initial()),
            calls: Default::default(),
            allowed: watch::channel(true).0,
            fail: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
        })
    }
}
fn initial() -> Appearance {
    Appearance {
        theme: ThemePreference::Light,
        font: FontFamilyPreference::Default,
        size: 13,
        colors: TerminalColorScheme::Default,
    }
}
impl AppearanceStore for Store {
    fn save(&self, change: Change) -> SaveFuture<'_> {
        Box::pin(async move {
            let call = {
                let mut calls = self.calls.lock().unwrap();
                calls.push(change);
                calls.len()
            };
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(active, Ordering::SeqCst);
            let mut allowed = self.allowed.subscribe();
            while !*allowed.borrow_and_update() {
                allowed.changed().await.unwrap();
            }
            self.active.fetch_sub(1, Ordering::SeqCst);
            if self.fail.load(Ordering::SeqCst) == call {
                return Err(AppError::Persistence("fixture save failed".into()));
            }
            change.apply(&mut self.value.lock().unwrap());
            Ok(())
        })
    }
}
fn controller(store: &Arc<Store>) -> AppearanceController {
    AppearanceController::new(initial(), store.clone(), &tokio::runtime::Handle::current())
}
async fn eventually(mut condition: impl FnMut() -> bool) {
    timeout(Duration::from_secs(2), async {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test(start_paused = true)]
async fn size_updates_immediately_and_saves_latest_only_after_300ms() {
    let store = Store::new();
    let controller = controller(&store);
    for size in [14, 15, 16] {
        controller.change(Change::Size(size), true).unwrap();
    }
    assert_eq!(controller.status().value.size, 16);
    tokio::task::yield_now().await;
    advance(Duration::from_millis(299)).await;
    assert!(store.calls.lock().unwrap().is_empty());
    advance(Duration::from_millis(1)).await;
    controller.flush().await.unwrap();
    assert_eq!(*store.calls.lock().unwrap(), vec![Change::Size(16)]);
    controller.shutdown().await.unwrap();
}
#[tokio::test]
async fn old_save_success_cannot_replace_new_size_font_or_theme() {
    let store = Store::new();
    store.allowed.send_replace(false);
    let controller = controller(&store);
    controller.change(Change::Size(18), false).unwrap();
    eventually(|| store.calls.lock().unwrap().len() == 1).await;
    controller.change(Change::Size(22), false).unwrap();
    controller
        .change(Change::Font(FontFamilyPreference::JetBrainsMono), false)
        .unwrap();
    controller
        .change(Change::Theme(ThemePreference::Mint), false)
        .unwrap();
    store.allowed.send_replace(true);
    controller.flush().await.unwrap();
    let value = controller.status().value;
    assert_eq!(value.size, 22);
    assert_eq!(value.font, FontFamilyPreference::JetBrainsMono);
    assert_eq!(value.theme, ThemePreference::Mint);
    assert_eq!(value, *store.value.lock().unwrap());
    assert_eq!(store.max_active.load(Ordering::SeqCst), 1);
    controller.shutdown().await.unwrap();
}
#[tokio::test]
async fn failed_old_request_does_not_rollback_a_newer_queued_value() {
    let store = Store::new();
    store.allowed.send_replace(false);
    store.fail.store(1, Ordering::SeqCst);
    let controller = controller(&store);
    controller
        .change(Change::Font(FontFamilyPreference::Consolas), false)
        .unwrap();
    eventually(|| store.calls.lock().unwrap().len() == 1).await;
    controller
        .change(Change::Font(FontFamilyPreference::CascadiaMono), false)
        .unwrap();
    store.allowed.send_replace(true);
    controller.flush().await.unwrap();
    assert_eq!(
        controller.status().value.font,
        FontFamilyPreference::CascadiaMono
    );
    assert!(controller.status().error.is_none());
    controller.shutdown().await.unwrap();
}
#[tokio::test]
async fn latest_failure_restores_only_its_field_and_other_success_does_not_hide_it() {
    let store = Store::new();
    store.fail.store(1, Ordering::SeqCst);
    let controller = controller(&store);
    controller.change(Change::Size(23), false).unwrap();
    controller
        .change(Change::Colors(TerminalColorScheme::Dracula), false)
        .unwrap();
    assert!(controller.flush().await.is_err());
    assert_eq!(controller.status().value.size, 13);
    assert_eq!(
        controller.status().value.colors,
        TerminalColorScheme::Dracula
    );
    assert!(controller.status().error.is_some());
    controller.change(Change::Size(20), false).unwrap();
    controller.flush().await.unwrap();
    assert_eq!(controller.status().value.size, 20);
    assert!(controller.status().error.is_none());
    controller.shutdown().await.unwrap();
}
#[tokio::test]
async fn shutdown_promotes_pending_save_and_cancelled_observer_does_not_abort_it() {
    let store = Store::new();
    store.allowed.send_replace(false);
    let controller = controller(&store);
    controller.change(Change::Size(24), true).unwrap();
    assert!(timeout(Duration::from_millis(20), controller.shutdown())
        .await
        .is_err());
    eventually(|| store.calls.lock().unwrap().len() == 1).await;
    assert!(controller
        .change(Change::Theme(ThemePreference::Dark), false)
        .is_err());
    store.allowed.send_replace(true);
    controller.shutdown().await.unwrap();
    assert_eq!(store.value.lock().unwrap().size, 24);
    assert_eq!(store.calls.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn invalid_and_boundary_sizes_preserve_valid_state() {
    let store = Store::new();
    let controller = controller(&store);
    for size in [0, 7, 33, 255] {
        assert!(controller.change(Change::Size(size), false).is_err());
    }
    assert_eq!(controller.status().value.size, 13);
    assert!(store.calls.lock().unwrap().is_empty());
    controller.adjust_size(i32::MAX).unwrap();
    controller.flush().await.unwrap();
    assert_eq!(controller.status().value.size, 32);
    controller.adjust_size(i32::MIN).unwrap();
    controller.flush().await.unwrap();
    assert_eq!(controller.status().value.size, 8);
    controller.shutdown().await.unwrap();
}
