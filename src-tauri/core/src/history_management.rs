//! App-owned serial history management; persistence and desktop UI are injected separately.
use crate::models::{AppError, CommandHistoryImportResult, CommandHistorySettings};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
#[derive(Clone, Debug)]
pub enum Action {
    Load,
    Deduplicate(bool),
    Import(String),
    Export(String),
    Clear,
}
impl Action {
    pub fn mutates(&self) -> bool {
        matches!(self, Self::Deduplicate(_) | Self::Import(_) | Self::Clear)
    }
    fn validate(&self) -> Result<(), AppError> {
        if let Self::Import(p) | Self::Export(p) = self {
            if p.is_empty() || p.len() > 16384 || p.contains('\0') {
                return Err(AppError::Validation("历史文件路径无效".into()));
            }
        }
        Ok(())
    }
}
pub struct Outcome {
    pub settings: CommandHistorySettings,
    pub imported: Option<CommandHistoryImportResult>,
}
pub type ResultFuture<'a> = Pin<Box<dyn Future<Output = Result<Outcome, AppError>> + Send + 'a>>;
pub trait Store: Send + Sync + 'static {
    fn run(&self, action: Action) -> ResultFuture<'_>;
}
#[derive(Clone, Default)]
pub struct Status {
    pub revision: u64,
    pub database_revision: u64,
    pub busy: bool,
    pub mutating: bool,
    pub settings: Option<CommandHistorySettings>,
    pub last: Option<Action>,
    pub imported: Option<CommandHistoryImportResult>,
    pub error: Option<AppError>,
}
struct State {
    status: Status,
    closed: bool,
}
struct Inner {
    state: Mutex<State>,
    updates: watch::Sender<Status>,
}
#[derive(Clone)]
pub struct Controller {
    inner: Arc<Inner>,
    store: Arc<dyn Store>,
    executor: tokio::runtime::Handle,
}
impl Controller {
    pub fn new(store: Arc<dyn Store>, executor: tokio::runtime::Handle) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    status: Status::default(),
                    closed: false,
                }),
                updates: watch::channel(Status::default()).0,
            }),
            store,
            executor,
        }
    }
    pub fn status(&self) -> Status {
        self.inner.updates.borrow().clone()
    }
    pub fn start(&self, action: Action) -> Result<(), AppError> {
        action.validate()?;
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy {
            return Err(AppError::Busy("历史管理操作正在进行或已关闭".into()));
        }
        s.status.busy = true;
        s.status.mutating = action.mutates();
        s.status.last = Some(action.clone());
        s.status.error = None;
        s.status.imported = None;
        s.status.revision += 1;
        self.inner.updates.send_replace(s.status.clone());
        drop(s);
        let guard = Completion {
            inner: self.inner.clone(),
            done: false,
        };
        let store = self.store.clone();
        self.executor.spawn(async move {
            let result = store.run(action).await;
            guard.finish(result);
        });
        Ok(())
    }
    pub async fn wait(&self) {
        let mut r = self.inner.updates.subscribe();
        loop {
            if !r.borrow_and_update().busy {
                return;
            }
            if r.changed().await.is_err() {
                return;
            }
        }
    }
    pub async fn shutdown(&self) {
        self.inner.state.lock().unwrap().closed = true;
        self.wait().await;
    }
}
struct Completion {
    inner: Arc<Inner>,
    done: bool,
}
impl Completion {
    fn finish(mut self, result: Result<Outcome, AppError>) {
        self.publish(result);
        self.done = true;
    }
    fn publish(&self, result: Result<Outcome, AppError>) {
        let mut s = self.inner.state.lock().unwrap();
        match result {
            Ok(value) => {
                s.status.settings = Some(value.settings);
                s.status.imported = value.imported;
                if s.status.mutating {
                    s.status.database_revision += 1;
                }
            }
            Err(e) => s.status.error = Some(e),
        }
        s.status.busy = false;
        s.status.mutating = false;
        s.status.revision += 1;
        self.inner.updates.send_replace(s.status.clone());
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.done {
            self.publish(Err(AppError::Internal("历史管理任务中断".into())));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Fake {
        gate: tokio::sync::Notify,
        fail: std::sync::atomic::AtomicBool,
    }
    impl Store for Fake {
        fn run(&self, _: Action) -> ResultFuture<'_> {
            Box::pin(async move {
                self.gate.notified().await;
                if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(AppError::Persistence("fixture".into()));
                }
                Ok(Outcome {
                    settings: CommandHistorySettings {
                        deduplicate: true,
                        entry_count: 3,
                        duplicate_count: 0,
                    },
                    imported: None,
                })
            })
        }
    }
    #[tokio::test]
    async fn serial_confirmed_state_failure_and_mutation_revision() {
        let store = Arc::new(Fake {
            gate: Default::default(),
            fail: false.into(),
        });
        let c = Controller::new(store.clone(), tokio::runtime::Handle::current());
        c.start(Action::Load).unwrap();
        assert!(c.start(Action::Clear).is_err());
        store.gate.notify_one();
        c.wait().await;
        assert_eq!(c.status().database_revision, 0);
        assert_eq!(c.status().settings.unwrap().entry_count, 3);
        store.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        c.start(Action::Clear).unwrap();
        assert!(c.status().mutating);
        store.gate.notify_one();
        c.wait().await;
        assert!(c.status().error.is_some());
        assert_eq!(c.status().database_revision, 0);
        assert_eq!(c.status().settings.unwrap().entry_count, 3);
        store.fail.store(false, std::sync::atomic::Ordering::SeqCst);
        c.start(Action::Deduplicate(false)).unwrap();
        store.gate.notify_one();
        c.wait().await;
        assert_eq!(c.status().database_revision, 1);
        c.shutdown().await;
        assert!(c.start(Action::Load).is_err());
    }
}
