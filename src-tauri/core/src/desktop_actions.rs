//! Application-owned non-persistent desktop requests; no UI framework or platform API.
use crate::models::{AppError, LocalShell, WorkspaceSession, WorkspaceSessionGroup};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
#[derive(Clone, Debug)]
pub enum Request {
    Directory {
        owner: usize,
        initial: String,
        english: bool,
    },
    CopyText(String),
    HistoryFile {
        owner: usize,
        save: bool,
        english: bool,
    },
}
impl Request {
    fn validate(&self) -> Result<(), AppError> {
        match self {
            Self::HistoryFile { owner, .. } if *owner == 0 => {
                Err(AppError::Validation("历史文件选择窗口无效".into()))
            }
            Self::Directory { owner, initial, .. }
                if *owner == 0 || initial.len() > 16384 || initial.contains('\0') =>
            {
                Err(AppError::Validation("目录选择窗口参数无效".into()))
            }
            Self::CopyText(text) if text.len() > 32768 || text.contains('\0') => {
                Err(AppError::Validation("复制内容无效".into()))
            }
            _ => Ok(()),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Directory(Option<String>),
    Copied,
    HistoryFile(Option<String>),
}
pub type ResultFuture<'a> = Pin<Box<dyn Future<Output = Result<Outcome, AppError>> + Send + 'a>>;
pub trait Platform: Send + Sync + 'static {
    fn perform(&self, request: Request) -> ResultFuture<'_>;
}
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub busy: bool,
    pub completed: Option<(u64, Result<Outcome, AppError>)>,
}
struct State {
    status: Status,
    closed: bool,
    next: u64,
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
                    next: 0,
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
    pub fn start(&self, request: Request) -> Result<u64, AppError> {
        request.validate()?;
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy {
            return Err(AppError::Busy("桌面操作正在进行或服务已关闭".into()));
        }
        s.next += 1;
        let id = s.next;
        s.status.busy = true;
        s.status.completed = None;
        self.inner.updates.send_replace(s.status.clone());
        drop(s);
        let guard = Completion {
            inner: self.inner.clone(),
            id,
            finished: false,
        };
        let platform = self.platform.clone();
        self.executor.spawn(async move {
            let result = platform.perform(request).await;
            guard.finish(result);
        });
        Ok(id)
    }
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
    id: u64,
    finished: bool,
}
impl Completion {
    fn publish(&self, result: Result<Outcome, AppError>) {
        let mut s = self.inner.state.lock().unwrap();
        s.status.busy = false;
        s.status.completed = Some((self.id, result));
        self.inner.updates.send_replace(s.status.clone());
    }
    fn finish(mut self, result: Result<Outcome, AppError>) {
        self.publish(result);
        self.finished = true;
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.finished {
            self.publish(Err(AppError::Internal("桌面操作已中断".into())));
        }
    }
}
/// Default group has an empty editing value; localized labels never enter persistence.
pub fn groups(groups: &[WorkspaceSessionGroup]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut result = vec![String::new()];
    for g in groups {
        let name = g.name.trim();
        if !name.is_empty() && name != "未分组" && seen.insert(name) {
            result.push(name.into());
        }
    }
    result
}
/// Match the existing WebView's plain-text export. Never serializes auth or credentials.
pub fn session_info(profile: &WorkspaceSession) -> String {
    match profile {
        WorkspaceSession::Ssh(s) => format!(
            "{} {}{}{}",
            s.name,
            s.username,
            if s.username.is_empty() { "" } else { "@" },
            s.host
        ),
        WorkspaceSession::Local(s) => format!(
            "{} {}{}{}",
            s.name,
            match s.shell {
                LocalShell::Cmd => "CMD",
                LocalShell::Powershell => "PowerShell",
                LocalShell::GitBash => "Git Bash",
            },
            if s.starting_directory.is_empty() {
                ""
            } else {
                " · "
            },
            s.starting_directory
        ),
    }
}
#[cfg(test)]
mod tests;
