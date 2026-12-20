//! Non-secret credential management. Security approval and credential material stay in the Broker.
use crate::models::{AppError, CredentialState};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
#[derive(Clone)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub state: CredentialState,
}
#[derive(Clone)]
pub struct Snapshot {
    pub required: bool,
    pub available: bool,
    pub message: Option<String>,
    pub entries: Vec<Entry>,
}
impl Snapshot {
    pub fn candidates(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|e| !matches!(e.state, CredentialState::Stored))
    }
    fn validate(&self) -> Result<(), AppError> {
        let mut ids = std::collections::HashSet::new();
        if self.entries.len() > 500
            || self
                .entries
                .iter()
                .any(|e| uuid::Uuid::parse_str(&e.id).is_err() || !ids.insert(&e.id))
        {
            return Err(AppError::Validation(
                "Invalid credential session list / 凭据会话列表无效".into(),
            ));
        }
        if !self.available && !self.entries.is_empty() {
            return Err(AppError::Validation(
                "Unavailable service returned sessions / 服务不可用时不能显示凭据列表".into(),
            ));
        }
        Ok(())
    }
}
#[derive(Clone)]
pub enum Action {
    Refresh,
    Repair(u64),
    One(u64, String),
    Batch(u64),
}
#[derive(Clone)]
pub enum Operation {
    Repair,
    One(String),
    Batch(Vec<String>),
}
pub type ResultFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, AppError>> + Send + 'a>>;
pub trait Store: Send + Sync + 'static {
    fn snapshot(&self) -> ResultFuture<'_, Snapshot>;
    fn apply(&self, operation: Operation) -> ResultFuture<'_, ()>;
}
#[derive(Clone, Default)]
pub struct Status {
    pub revision: u64,
    pub mutation_revision: u64,
    pub busy: bool,
    pub snapshot: Option<Arc<Snapshot>>,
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
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy {
            return Err(AppError::Busy(
                "Credential management busy or closed / 凭据管理正在进行或已关闭".into(),
            ));
        }
        let operation = match action {
            Action::Refresh => None,
            action => {
                let revision = match &action {
                    Action::Repair(r) | Action::One(r, _) | Action::Batch(r) => *r,
                    _ => unreachable!(),
                };
                let current = s
                    .status
                    .snapshot
                    .as_ref()
                    .filter(|_| revision == s.status.revision)
                    .ok_or_else(|| {
                        AppError::Validation(
                            "Refresh credential status first / 请先刷新凭据状态".into(),
                        )
                    })?;
                if !current.required {
                    return Err(AppError::Validation(
                        "Windows credential service required / 仅 Windows 支持凭据服务管理".into(),
                    ));
                }
                Some(match action {
                    Action::Repair(_) if !current.available => Operation::Repair,
                    Action::One(_, id)
                        if current.available && current.candidates().any(|e| e.id == id) =>
                    {
                        Operation::One(id)
                    }
                    Action::Batch(_) if current.available => {
                        let ids = current
                            .candidates()
                            .take(32)
                            .map(|e| e.id.clone())
                            .collect::<Vec<_>>();
                        if ids.is_empty() {
                            return Err(AppError::Validation(
                                "No sessions need migration / 无需迁移的会话".into(),
                            ));
                        }
                        Operation::Batch(ids)
                    }
                    _ => {
                        return Err(AppError::Validation(
                            "Credential action unavailable / 当前凭据操作不可用".into(),
                        ))
                    }
                })
            }
        };
        let mutating = operation.is_some();
        s.status.busy = true;
        s.status.error = None;
        s.status.revision += 1;
        if !mutating {
            s.status.snapshot = None;
        }
        self.inner.updates.send_replace(s.status.clone());
        drop(s);
        let done = Completion {
            inner: self.inner.clone(),
            mutating,
            finished: false,
        };
        let store = self.store.clone();
        self.executor.spawn(async move {
            let operation_error = if let Some(op) = operation {
                store.apply(op).await.err()
            } else {
                None
            };
            // Even a cancelled/failed migration may have committed earlier entries.
            let snapshot = store.snapshot().await.and_then(|value| {
                value.validate()?;
                Ok(value)
            });
            done.finish(snapshot, operation_error);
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
    mutating: bool,
    finished: bool,
}
impl Completion {
    fn finish(mut self, result: Result<Snapshot, AppError>, operation_error: Option<AppError>) {
        self.publish(result, operation_error);
        self.finished = true;
    }
    fn publish(&self, result: Result<Snapshot, AppError>, operation_error: Option<AppError>) {
        let mut s = self.inner.state.lock().unwrap();
        s.status.snapshot = None;
        let load_error = match result {
            Ok(value) => {
                s.status.snapshot = Some(Arc::new(value));
                None
            }
            Err(e) => Some(e),
        };
        s.status.error = operation_error.or(load_error);
        s.status.busy = false;
        s.status.revision += 1;
        if self.mutating {
            s.status.mutation_revision += 1;
        }
        self.inner.updates.send_replace(s.status.clone());
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.finished {
            self.publish(
                Err(AppError::Internal(
                    "Credential operation interrupted / 凭据操作已中断".into(),
                )),
                None,
            );
        }
    }
}
#[cfg(test)]
mod tests;
