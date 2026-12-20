//! Publish confirmed preferences only; a view may disappear while persistence finishes.
use crate::{appearance::SaveFuture, models::AppError};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
pub trait Store<T>: Send + Sync + 'static {
    fn save(&self, value: T) -> SaveFuture<'_>;
}
#[derive(Clone, Debug)]
pub struct Status<T> {
    pub value: T,
    pub saving: bool,
    pub error: Option<AppError>,
    pub revision: u64,
}
struct State<T> {
    status: Status<T>,
    closed: bool,
}
struct Inner<T> {
    state: Mutex<State<T>>,
    updates: watch::Sender<Status<T>>,
}
#[derive(Clone)]
pub struct Controller<T> {
    inner: Arc<Inner<T>>,
    store: Arc<dyn Store<T>>,
    executor: tokio::runtime::Handle,
}
impl<T: Clone + Send + Sync + 'static> Controller<T> {
    pub fn new(value: T, store: Arc<dyn Store<T>>, executor: tokio::runtime::Handle) -> Self {
        let status = Status {
            value,
            saving: false,
            error: None,
            revision: 0,
        };
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    status: status.clone(),
                    closed: false,
                }),
                updates: watch::channel(status).0,
            }),
            store,
            executor,
        }
    }
    pub fn status(&self) -> Status<T> {
        self.inner.updates.borrow().clone()
    }
    pub fn save(&self, next: T) -> Result<(), AppError> {
        self.edit(|_| Ok(Some(next)))
    }
    /// Build a field patch from the latest confirmed value under the same save gate.
    pub fn edit(
        &self,
        edit: impl FnOnce(&T) -> Result<Option<T>, AppError>,
    ) -> Result<(), AppError> {
        let mut state = self.inner.state.lock().unwrap();
        if state.closed || state.status.saving {
            return Err(AppError::Busy("偏好设置正在保存或服务已关闭".into()));
        }
        let Some(next) = edit(&state.status.value)? else {
            return Ok(());
        };
        state.status.saving = true;
        state.status.error = None;
        self.inner.updates.send_replace(state.status.clone());
        drop(state);
        let inner = self.inner.clone();
        let store = self.store.clone();
        let guard = SaveGuard {
            inner: inner.clone(),
            finished: false,
        };
        self.executor.spawn(async move {
            let result = store.save(next.clone()).await;
            let mut state = inner.state.lock().unwrap();
            match result {
                Ok(()) => {
                    state.status.value = next;
                    state.status.revision += 1;
                }
                Err(error) => state.status.error = Some(error),
            }
            state.status.saving = false;
            inner.updates.send_replace(state.status.clone());
            guard.finish();
        });
        Ok(())
    }
    pub async fn wait(&self) -> Result<(), AppError> {
        let mut updates = self.inner.updates.subscribe();
        loop {
            let status = updates.borrow_and_update().clone();
            if !status.saving {
                return status.error.map_or(Ok(()), Err);
            }
            updates
                .changed()
                .await
                .map_err(|_| AppError::Internal("偏好设置保存任务中断".into()))?;
        }
    }
    pub async fn shutdown(&self) -> Result<(), AppError> {
        self.inner.state.lock().unwrap().closed = true;
        self.wait().await
    }
}
struct SaveGuard<T: Clone> {
    inner: Arc<Inner<T>>,
    finished: bool,
}
impl<T: Clone> SaveGuard<T> {
    fn finish(mut self) {
        self.finished = true;
    }
}
impl<T: Clone> Drop for SaveGuard<T> {
    fn drop(&mut self) {
        if !self.finished {
            let mut state = self.inner.state.lock().unwrap();
            state.status.saving = false;
            state.status.error = Some(AppError::Internal("偏好设置保存任务中断".into()));
            self.inner.updates.send_replace(state.status.clone());
        }
    }
}
