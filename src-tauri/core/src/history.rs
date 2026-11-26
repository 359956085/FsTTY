//! Read-only history browser. Query generations never outlive the active browser.
use crate::{
    font_input::Modifiers,
    models::{AppError, CommandHistoryPage, ShortcutSettings},
};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
pub type PageFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CommandHistoryPage, AppError>> + Send + 'a>>;
pub trait Store: Send + Sync + 'static {
    fn list(&self, query: String, before: Option<String>) -> PageFuture<'_>;
}
#[derive(Clone, Default)]
pub struct Status {
    pub revision: u64,
    pub query: String,
    pub entries: Vec<crate::models::CommandHistoryEntry>,
    pub cursor: Option<String>,
    pub more: bool,
    pub busy: bool,
    pub error: Option<String>,
}
#[derive(Default)]
struct State {
    epoch: u64,
    open: bool,
    status: Status,
}
#[derive(Clone)]
pub struct Controller {
    state: Arc<Mutex<State>>,
    store: Arc<dyn Store>,
    executor: tokio::runtime::Handle,
}
impl Controller {
    pub fn new(store: Arc<dyn Store>, executor: tokio::runtime::Handle) -> Self {
        Self {
            state: Default::default(),
            store,
            executor,
        }
    }
    pub fn revision(&self) -> u64 {
        self.state.lock().unwrap().status.revision
    }
    pub fn status(&self) -> Status {
        self.state.lock().unwrap().status.clone()
    }
    pub fn close(&self) {
        let mut s = self.state.lock().unwrap();
        s.open = false;
        s.epoch += 1;
        s.status.busy = false;
    }
    pub fn search(&self, query: String) {
        self.request(query, None, None);
    }
    pub fn older(&self) {
        let s = self.state.lock().unwrap();
        if !s.open || s.status.busy || !s.status.more {
            return;
        }
        let q = s.status.query.clone();
        let c = s.status.cursor.clone();
        let epoch = s.epoch;
        drop(s);
        if c.is_some() {
            self.request(q, c, Some(epoch));
        }
    }
    fn request(&self, query: String, before: Option<String>, expected: Option<u64>) {
        let epoch = {
            let mut s = self.state.lock().unwrap();
            if expected.is_some_and(|epoch| epoch != s.epoch || !s.open || s.status.busy) {
                return;
            }
            s.open = true;
            s.epoch += 1;
            s.status.revision += 1;
            s.status.busy = true;
            s.status.error = None;
            if before.is_none() {
                s.status.entries.clear();
                s.status.cursor = None;
                s.status.more = false;
            }
            s.status.query = query.clone();
            s.epoch
        };
        let this = self.clone();
        self.executor.spawn(async move {
            let result = this.store.list(query, before.clone()).await;
            let mut s = this.state.lock().unwrap();
            if !s.open || s.epoch != epoch {
                return;
            }
            s.status.busy = false;
            s.status.revision += 1;
            match result {
                Ok(page) => {
                    let mut entries = page.entries;
                    if before.is_some() {
                        let ids = entries
                            .iter()
                            .map(|e| e.id.clone())
                            .collect::<std::collections::HashSet<_>>();
                        entries.extend(
                            s.status
                                .entries
                                .iter()
                                .filter(|e| !ids.contains(&e.id))
                                .cloned(),
                        );
                    }
                    s.status.entries = entries;
                    s.status.cursor = page.older_cursor;
                    s.status.more = page.has_more;
                }
                Err(e) => s.status.error = Some(e.to_string()),
            }
        });
    }
}
/// Saved FsTTY bindings take priority over the SDK defaults. No history action during IME.
pub fn shortcut(
    settings: &ShortcutSettings,
    code: &str,
    m: Modifiers,
    focused: bool,
    composing: bool,
) -> Option<bool> {
    if !focused || composing || m.meta {
        return None;
    }
    let matches = |b: &crate::models::ShortcutBinding| {
        b.code == code && b.ctrl == m.ctrl && b.alt == m.alt && b.shift == m.shift
    };
    if matches(&settings.command_history_search) {
        Some(true)
    } else if matches(&settings.command_history) {
        Some(false)
    } else {
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::{mpsc, oneshot};
    type Query = (
        String,
        Option<String>,
        oneshot::Sender<Result<CommandHistoryPage, AppError>>,
    );
    struct Fixture(mpsc::UnboundedSender<Query>);
    impl Store for Fixture {
        fn list(&self, q: String, c: Option<String>) -> PageFuture<'_> {
            Box::pin(async move {
                let (tx, rx) = oneshot::channel();
                self.0.send((q, c, tx)).unwrap();
                rx.await.unwrap()
            })
        }
    }
    fn page(id: &str, more: bool) -> CommandHistoryPage {
        CommandHistoryPage {
            entries: vec![crate::models::CommandHistoryEntry {
                id: id.into(),
                command: id.into(),
                executed_at: String::new(),
            }],
            older_cursor: more.then(|| id.into()),
            has_more: more,
        }
    }
    async fn settled(c: &Controller) {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while c.status().busy {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn stale_search_and_closed_browser_cannot_publish() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let c = Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current());
        c.search("old".into());
        let old = rx.recv().await.unwrap();
        c.search("new".into());
        let new = rx.recv().await.unwrap();
        new.2.send(Ok(page("new", false))).ok();
        settled(&c).await;
        old.2.send(Err(AppError::Internal("late".into()))).ok();
        tokio::task::yield_now().await;
        assert_eq!(c.status().entries[0].id, "new");
        assert!(c.status().error.is_none());
        c.search("closed".into());
        let closed = rx.recv().await.unwrap();
        c.close();
        closed.2.send(Ok(page("closed", false))).ok();
        tokio::task::yield_now().await;
        assert!(c.status().entries.is_empty());
    }
    #[tokio::test]
    async fn paging_is_single_flight_deduplicates_and_preserves_on_failure() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let c = Controller::new(Arc::new(Fixture(tx)), tokio::runtime::Handle::current());
        c.search("".into());
        rx.recv().await.unwrap().2.send(Ok(page("2", true))).ok();
        settled(&c).await;
        c.older();
        c.older();
        let older = rx.recv().await.unwrap();
        assert_eq!(older.1.as_deref(), Some("2"));
        assert!(rx.try_recv().is_err());
        older.2.send(Err(AppError::Internal("retry".into()))).ok();
        settled(&c).await;
        assert_eq!(c.status().entries[0].id, "2");
        c.older();
        let older = rx.recv().await.unwrap();
        let mut p = page("1", false);
        p.entries.extend(page("2", false).entries);
        older.2.send(Ok(p)).ok();
        settled(&c).await;
        assert_eq!(
            c.status()
                .entries
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["1", "2"]
        );
    }
    #[test]
    fn saved_shortcuts_respect_modifiers_focus_and_ime() {
        let mut s = ShortcutSettings::default();
        let m = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(shortcut(&s, "KeyF", m, true, false), Some(true));
        assert_eq!(shortcut(&s, "KeyF", m, false, false), None);
        assert_eq!(shortcut(&s, "KeyF", m, true, true), None);
        s.command_history_search.code = "KeyJ".into();
        assert_eq!(shortcut(&s, "KeyF", m, true, false), None);
        assert_eq!(shortcut(&s, "KeyJ", m, true, false), Some(true));
    }
}
