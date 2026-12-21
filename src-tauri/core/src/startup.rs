//! System registration is authoritative. No JSON preference or guessed startup state.
use crate::models::AppError;
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
pub type ResultFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Registration, AppError>> + Send + 'a>>;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registration {
    pub enabled: bool,
    pub can_change: bool,
}
pub trait Platform: Send + Sync + 'static {
    fn read(&self) -> ResultFuture<'_>;
    fn set(&self, enabled: bool) -> ResultFuture<'_>;
}
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub registration: Option<Registration>,
    pub confirmed: bool,
    pub busy: bool,
    pub saving: bool,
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
    platform: Arc<dyn Platform>,
    executor: tokio::runtime::Handle,
}
impl Controller {
    pub fn new(platform: Arc<dyn Platform>, executor: tokio::runtime::Handle) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    status: Status::default(),
                    closed: false,
                }),
                updates: watch::channel(Status::default()).0,
            }),
            platform,
            executor,
        }
    }
    pub fn status(&self) -> Status {
        self.inner.updates.borrow().clone()
    }
    pub fn refresh(&self) -> Result<(), AppError> {
        self.start(None)
    }
    pub fn set(&self, enabled: bool) -> Result<(), AppError> {
        self.start(Some(enabled))
    }
    fn start(&self, enabled: Option<bool>) -> Result<(), AppError> {
        let mut state = self.inner.state.lock().unwrap();
        if state.closed || state.status.busy {
            return Err(AppError::Busy(
                "Startup settings busy or closed / 启动设置正在处理或已关闭".into(),
            ));
        }
        if let Some(enabled) = enabled {
            let current = state
                .status
                .registration
                .as_ref()
                .filter(|_| state.status.confirmed)
                .ok_or_else(|| {
                    AppError::Validation("Read startup status first / 请先读取启动状态".into())
                })?;
            if !current.can_change {
                return Err(AppError::Validation(
                    "Startup registration is read-only / 当前启动登记只读".into(),
                ));
            }
            if current.enabled == enabled {
                return Ok(());
            }
        }
        state.status.busy = true;
        state.status.saving = enabled.is_some();
        state.status.error = None;
        self.inner.updates.send_replace(state.status.clone());
        drop(state);
        let inner = self.inner.clone();
        let platform = self.platform.clone();
        let guard = Completion {
            inner: inner.clone(),
            done: false,
        };
        self.executor.spawn(async move {
            let result = match enabled {
                Some(v) => platform.set(v).await,
                None => platform.read().await,
            };
            let mut s = inner.state.lock().unwrap();
            match result {
                Ok(value) if enabled.is_none_or(|v| v == value.enabled) => {
                    s.status.registration = Some(value);
                    s.status.confirmed = true;
                }
                Ok(_) => {
                    s.status.confirmed = false;
                    s.status.error = Some(AppError::Internal(
                        "System did not apply startup setting / 系统未应用启动设置，请重新读取"
                            .into(),
                    ));
                }
                Err(error) => {
                    s.status.confirmed = false;
                    s.status.error = Some(error);
                }
            }
            s.status.busy = false;
            s.status.saving = false;
            inner.updates.send_replace(s.status.clone());
            guard.finish();
        });
        Ok(())
    }
    /// Observational errors remain in status; waiting for shutdown never invents a successful write.
    pub async fn wait(&self) {
        let mut updates = self.inner.updates.subscribe();
        loop {
            if !updates.borrow_and_update().busy {
                return;
            }
            if updates.changed().await.is_err() {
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
    fn finish(mut self) {
        self.done = true;
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.done {
            let mut s = self.inner.state.lock().unwrap();
            s.status.busy = false;
            s.status.saving = false;
            s.status.confirmed = false;
            s.status.error = Some(AppError::Internal(
                "Startup task interrupted / 启动设置任务中断，请重新读取".into(),
            ));
            self.inner.updates.send_replace(s.status.clone());
        }
    }
}
#[cfg(test)]
mod tests;
