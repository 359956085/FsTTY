//! Application-owned import/export workers. View disposal cannot drop completion or atomic cleanup.
use crate::models::{AppError, McpCommandPolicy};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
#[derive(Clone)]
pub enum Action {
    Import(String),
    Export(String, McpCommandPolicy),
}
#[derive(Clone, Debug)]
pub enum Outcome {
    Imported(McpCommandPolicy),
    Exported,
}
pub type ResultFuture<'a> = Pin<Box<dyn Future<Output = Result<Outcome, AppError>> + Send + 'a>>;
pub trait Store: Send + Sync + 'static {
    fn run(&self, action: Action) -> ResultFuture<'_>;
}
#[derive(Clone)]
pub struct Pending(watch::Receiver<Option<Result<Outcome, AppError>>>);
impl Pending {
    pub fn result(&self) -> Option<Result<Outcome, AppError>> {
        self.0.borrow().clone()
    }
}
struct State {
    busy: bool,
    closed: bool,
}
struct Inner {
    state: Mutex<State>,
    updates: watch::Sender<bool>,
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
                    busy: false,
                    closed: false,
                }),
                updates: watch::channel(false).0,
            }),
            store,
            executor,
        }
    }
    pub fn busy(&self) -> bool {
        *self.inner.updates.borrow()
    }
    pub fn start(&self, action: Action) -> Result<Pending, AppError> {
        let mut s = self.inner.state.lock().unwrap();
        if s.busy || s.closed {
            return Err(AppError::Busy(
                "Policy file task busy or closed / 策略文件任务正在处理或已关闭".into(),
            ));
        }
        s.busy = true;
        self.inner.updates.send_replace(true);
        drop(s);
        let (tx, rx) = watch::channel(None);
        let guard = Completion {
            inner: self.inner.clone(),
            reply: tx,
            done: false,
        };
        let store = self.store.clone();
        self.executor.spawn(async move {
            let result = store.run(action).await;
            guard.finish(result);
        });
        Ok(Pending(rx))
    }
    pub async fn wait(&self) {
        let mut updates = self.inner.updates.subscribe();
        loop {
            if !*updates.borrow_and_update() {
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
    reply: watch::Sender<Option<Result<Outcome, AppError>>>,
    done: bool,
}
impl Completion {
    fn publish(&self, r: Result<Outcome, AppError>) {
        let mut s = self.inner.state.lock().unwrap();
        self.reply.send_replace(Some(r));
        s.busy = false;
        self.inner.updates.send_replace(false);
    }
    fn finish(mut self, r: Result<Outcome, AppError>) {
        self.publish(r);
        self.done = true;
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.done {
            self.publish(Err(AppError::Internal(
                "Policy file task interrupted / 策略文件任务中断".into(),
            )));
        }
    }
}
#[cfg(test)]
mod tests;
