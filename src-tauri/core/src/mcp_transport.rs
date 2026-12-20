//! Application-owned transport operations. Permission drafts are never part of these writes.
use crate::models::AppError;
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Client {
    GenericJson,
    Codex,
    Claude,
    Cursor,
    VsCode,
    GeminiCli,
    Dsh,
}
impl Client {
    pub fn from_index(i: i32) -> Option<Self> {
        Some(match i {
            0 => Self::GenericJson,
            1 => Self::Codex,
            2 => Self::Claude,
            3 => Self::Cursor,
            4 => Self::VsCode,
            5 => Self::GeminiCli,
            6 => Self::Dsh,
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Stdio,
    Http,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Values {
    pub stdio: bool,
    pub http: bool,
    pub port: u16,
    pub running: bool,
    pub running_port: Option<u16>,
}
#[derive(Clone, Debug)]
pub enum Action {
    Read,
    Stdio(bool),
    Http(bool),
    Port(u16),
    Rotate,
    Preview(Transport, Client),
}
#[derive(Clone)]
pub enum Outcome {
    Values(Values),
    Preview(String),
}
pub type Task<'a> = Pin<Box<dyn Future<Output = Result<Outcome, AppError>> + Send + 'a>>;
pub trait Store: Send + Sync + 'static {
    fn run(&self, action: Action) -> Task<'_>;
}
#[derive(Clone, Default)]
pub struct Status {
    pub value: Option<Values>,
    pub confirmed: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub preview: Option<Arc<str>>,
    pub revision: u64,
}
struct State {
    status: Status,
    closed: bool,
    preview_revision: u64,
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
                    status: Default::default(),
                    closed: false,
                    preview_revision: 0,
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
    pub fn dismiss_preview(&self) {
        let mut s = self.inner.state.lock().unwrap();
        s.preview_revision = s.preview_revision.wrapping_add(1);
        s.status.preview = None;
        self.inner.updates.send_replace(s.status.clone());
    }
    pub fn submit(&self, action: Action) -> Result<(), AppError> {
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy || (!matches!(action, Action::Read) && !s.status.confirmed) {
            return Err(AppError::Busy(
                "Read current MCP transport settings first / 请先读取当前 MCP 传输设置".into(),
            ));
        }
        if matches!(action, Action::Port(0)) {
            return Err(AppError::Validation(
                "Port must be 1–65535 / 端口必须为 1～65535".into(),
            ));
        }
        let preview = matches!(action, Action::Preview(..));
        s.status.busy = true;
        s.status.error = None;
        s.status.preview = None;
        s.preview_revision = s.preview_revision.wrapping_add(1);
        let token = s.preview_revision;
        self.inner.updates.send_replace(s.status.clone());
        drop(s);
        let guard = Completion {
            inner: self.inner.clone(),
            token,
            preview,
            done: false,
        };
        let store = self.store.clone();
        self.executor.spawn(async move {
            let r = store.run(action).await;
            guard.finish(r);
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
    token: u64,
    preview: bool,
    done: bool,
}
impl Completion {
    fn publish(&self, result: Result<Outcome, AppError>) {
        let mut s = self.inner.state.lock().unwrap();
        s.status.busy = false;
        s.status.revision = s.status.revision.wrapping_add(1);
        match result {
            Ok(Outcome::Values(v)) => {
                s.status.value = Some(v);
                s.status.confirmed = true;
            }
            Ok(Outcome::Preview(p)) => {
                if self.token == s.preview_revision {
                    s.status.preview = Some(p.into());
                }
            }
            Err(e) => {
                if !self.preview {
                    s.status.confirmed = false;
                }
                if !self.preview || self.token == s.preview_revision {
                    s.status.error = Some(e.to_string());
                }
            }
        }
        self.inner.updates.send_replace(s.status.clone());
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
                "MCP operation interrupted / MCP 操作中断".into(),
            )));
        }
    }
}
pub fn parse_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok().filter(|p| *p > 0)
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Values(v) => f.debug_tuple("Values").field(v).finish(),
            Self::Preview(_) => f.write_str("Preview(<redacted>)"),
        }
    }
}

#[cfg(test)]
mod tests;
