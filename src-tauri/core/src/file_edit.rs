//! App-owned short GUI file mutations. No Shell, credentials, or UI types.
use crate::{
    file_tasks::{self, FutureResult},
    models::{AppError, FileEntry},
    remote_browser::Target,
};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
mod delete;
mod move_entry;
pub use delete::{DeleteItem, DeleteOutcome, DeleteState};
pub use move_entry::move_target;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Create { parent: String, name: String },
    Delete { path: String },
    Move { path: String, destination: String },
    Rename { path: String, name: String },
}
impl Operation {
    pub fn validate(&self) -> Result<(), AppError> {
        match self {
            Self::Move { path, destination } => {
                move_target(path, destination)?;
            }
            Self::Delete { path } => {
                directory(path)?;
                if path == "/" {
                    return Err(invalid());
                }
            }
            Self::Create { parent, name } => {
                directory(parent)?;
                if name_checked(name)? != name {
                    return Err(invalid());
                }
            }
            Self::Rename { path, name } => {
                directory(path)?;
                if path == "/" {
                    return Err(invalid());
                }
                name_checked(name)?;
            }
        }
        Ok(())
    }
}
fn invalid() -> AppError {
    AppError::Validation("Invalid remote name or path / 远程名称或路径无效".into())
}
fn directory(path: &str) -> Result<(), AppError> {
    if crate::workspace_state::valid_directory(path, false) {
        Ok(())
    } else {
        Err(invalid())
    }
}
pub fn name_checked(value: &str) -> Result<&str, AppError> {
    let name = value.trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.chars().any(char::is_control)
        || name.len() > 4096
    {
        return Err(invalid());
    }
    Ok(name)
}
pub trait Store: Send + Sync + 'static {
    fn apply(&self, target: Target, operation: Operation) -> FutureResult<'_, ()>;
    fn delete(
        &self,
        target: Target,
        path: String,
        cancel: watch::Receiver<bool>,
    ) -> FutureResult<'_, DeleteOutcome> {
        Box::pin(async move {
            if *cancel.borrow() {
                return Ok(DeleteOutcome::Stopped { modified: false });
            }
            self.apply(target, Operation::Delete { path }).await?;
            Ok(DeleteOutcome::Deleted)
        })
    }
}
#[derive(Clone, Debug)]
pub enum Kind {
    Delete,
    Create,
    Rename { path: String, original: String },
    Move { path: String },
}
#[derive(Clone)]
pub struct Completed {
    pub revision: u64,
    pub target: Target,
    pub parent: String,
    pub path: String,
    pub error: Option<String>,
}
#[derive(Clone, Default)]
pub struct Status {
    pub revision: u64,
    pub open: bool,
    pub busy: bool,
    pub background: bool,
    pub target: Option<Target>,
    pub parent: String,
    pub kind: Option<Kind>,
    pub draft: String,
    pub items: Arc<Vec<DeleteItem>>,
    pub cancel_requested: bool,
    pub error: Option<String>,
    pub completed: Option<Completed>,
}
impl Status {
    pub fn can_submit(&self) -> bool {
        if let Some(Kind::Move { path }) = &self.kind {
            return self.open && !self.busy && move_target(path, &self.draft).is_ok();
        }
        if matches!(self.kind, Some(Kind::Delete)) {
            return self.open
                && !self.busy
                && self
                    .items
                    .iter()
                    .any(|i| !matches!(i.state, DeleteState::Deleted));
        }
        self.open
            && !self.busy
            && name_checked(&self.draft)
                .is_ok_and(|n| !matches!(&self.kind,Some(Kind::Rename{original,..})if original==n))
    }
}
struct State {
    status: Status,
    closed: bool,
}
struct Inner {
    cancel: watch::Sender<bool>,
    state: Mutex<State>,
    updates: watch::Sender<Status>,
}
#[derive(Clone)]
pub struct Controller {
    inner: Arc<Inner>,
    store: Arc<dyn Store>,
    tasks: file_tasks::Controller,
    executor: tokio::runtime::Handle,
}
impl Controller {
    pub fn new(
        store: Arc<dyn Store>,
        tasks: file_tasks::Controller,
        executor: tokio::runtime::Handle,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                cancel: watch::channel(false).0,
                state: Mutex::new(State {
                    status: Status::default(),
                    closed: false,
                }),
                updates: watch::channel(Status::default()).0,
            }),
            store,
            tasks,
            executor,
        }
    }
    pub fn status(&self) -> Status {
        self.inner.updates.borrow().clone()
    }
    fn publish(&self, s: &mut State) {
        s.status.revision = s.status.revision.wrapping_add(1);
        self.inner.updates.send_replace(s.status.clone());
    }
    pub fn open(
        &self,
        target: Target,
        parent: String,
        entry: Option<FileEntry>,
    ) -> Result<(), AppError> {
        self.open_entry(target, parent, entry, false)
    }
    fn open_entry(
        &self,
        target: Target,
        parent: String,
        entry: Option<FileEntry>,
        moving: bool,
    ) -> Result<(), AppError> {
        directory(&parent)?;
        let (kind, draft) = if let Some(entry) = entry {
            let expected = if parent == "/" {
                format!("/{}", entry.name)
            } else {
                format!("{parent}/{}", entry.name)
            };
            if entry.name.is_empty()
                || entry.name == "."
                || entry.name == ".."
                || entry.name.contains('/')
                || entry.name.chars().any(char::is_control)
                || entry.path != expected
            {
                return Err(invalid());
            }
            if moving {
                if !matches!(
                    entry.kind,
                    crate::models::FileKind::File | crate::models::FileKind::Folder
                ) {
                    return Err(invalid());
                }
                (Kind::Move { path: entry.path }, String::new())
            } else {
                (
                    Kind::Rename {
                        path: entry.path,
                        original: entry.name.clone(),
                    },
                    entry.name,
                )
            }
        } else {
            (Kind::Create, String::new())
        };
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy || !self.tasks.available(&target) {
            return Err(AppError::Busy(
                "File operation is busy / 文件操作正在处理".into(),
            ));
        }
        let completed = s.status.completed.clone();
        let revision = s.status.revision;
        s.status = Status {
            open: true,
            target: Some(target),
            parent,
            kind: Some(kind),
            draft,
            completed,
            revision,
            ..Default::default()
        };
        self.publish(&mut s);
        Ok(())
    }
    pub fn edit(&self, text: String) {
        let mut s = self.inner.state.lock().unwrap();
        if s.closed
            || !s.status.open
            || s.status.busy
            || matches!(s.status.kind, Some(Kind::Delete))
        {
            return;
        }
        s.status.draft = text;
        s.status.error = None;
        self.publish(&mut s);
    }
    pub fn close(&self) -> bool {
        let mut s = self.inner.state.lock().unwrap();
        if s.status.busy {
            if matches!(s.status.kind, Some(Kind::Delete)) {
                s.status.cancel_requested = true;
                self.inner.cancel.send_replace(true);
                self.publish(&mut s);
            }
            return false;
        }
        s.status.open = false;
        s.status.draft.clear();
        s.status.items = Default::default();
        s.status.error = None;
        self.publish(&mut s);
        true
    }
    /// Discard an unsubmitted dialog when its connection changes. Accepted writes remain observable.
    pub fn bind(&self, current: Option<&Target>) {
        let mut s = self.inner.state.lock().unwrap();
        if s.status.open
            && !s.status.busy
            && s.status.error.is_none()
            && !(matches!(s.status.kind, Some(Kind::Delete))
                && (s.status.cancel_requested
                    || s.status
                        .items
                        .iter()
                        .any(|i| !matches!(i.state, DeleteState::Pending))))
            && s.status.target.as_ref() != current
        {
            s.status.open = false;
            s.status.draft.clear();
            self.publish(&mut s);
        }
    }
    pub fn submit(&self, expected: &Target) -> Result<(), AppError> {
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.target.as_ref() != Some(expected) || !s.status.can_submit() {
            return Err(invalid());
        }
        if matches!(s.status.kind, Some(Kind::Delete)) {
            drop(s);
            return self.submit_delete(expected);
        }
        let (operation, result_path) = match s.status.kind.as_ref().ok_or_else(invalid)? {
            Kind::Move { path } => {
                let (destination, result) = move_target(path, &s.status.draft)?;
                (
                    Operation::Move {
                        path: path.clone(),
                        destination,
                    },
                    result,
                )
            }
            Kind::Create | Kind::Rename { .. } => {
                let name = name_checked(&s.status.draft)?.to_owned();
                let result = if s.status.parent == "/" {
                    format!("/{name}")
                } else {
                    format!("{}/{name}", s.status.parent)
                };
                let op = if let Kind::Rename { path, .. } = s.status.kind.as_ref().unwrap() {
                    Operation::Rename {
                        path: path.clone(),
                        name,
                    }
                } else {
                    Operation::Create {
                        parent: s.status.parent.clone(),
                        name,
                    }
                };
                (op, result)
            }
            Kind::Delete => return Err(invalid()),
        };
        operation.validate()?;
        let reservation = self.tasks.reserve(expected)?;
        s.status.busy = true;
        s.status.error = None;
        self.publish(&mut s);
        let target = expected.clone();
        let parent = s.status.parent.clone();
        drop(s);
        let completion = Completion {
            inner: self.inner.clone(),
            reservation: Some(reservation),
            target: target.clone(),
            path: result_path,
            parent,
            done: false,
        };
        let store = self.store.clone();
        self.executor.spawn(async move {
            let result = store.apply(target, operation).await;
            completion.finish(result);
        });
        Ok(())
    }
    pub async fn wait(&self) {
        let mut rx = self.inner.updates.subscribe();
        loop {
            if !rx.borrow_and_update().busy {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
    pub async fn shutdown(&self) {
        {
            let mut s = self.inner.state.lock().unwrap();
            s.closed = true;
            if s.status.busy && matches!(s.status.kind, Some(Kind::Delete)) {
                s.status.cancel_requested = true;
                self.inner.cancel.send_replace(true);
                self.publish(&mut s);
            }
        }
        self.wait().await;
    }
}
struct Completion {
    inner: Arc<Inner>,
    reservation: Option<file_tasks::Reservation>,
    path: String,
    target: Target,
    parent: String,
    done: bool,
}
impl Completion {
    fn publish(&mut self, result: Result<(), AppError>) {
        drop(self.reservation.take());
        let mut s = self.inner.state.lock().unwrap();
        s.status.busy = false;
        s.status.error = result.err().map(|e| e.to_string());
        if s.status.error.is_some() {
            s.status.background = false;
        }
        if matches!(s.status.kind, Some(Kind::Delete)) {
            if let Some(error) = s.status.error.clone() {
                let mut items = (*s.status.items).clone();
                for item in &mut items {
                    if matches!(item.state, DeleteState::Running) {
                        item.state = DeleteState::Failed(error.clone());
                    }
                }
                s.status.items = Arc::new(items);
            }
            let interrupted = s.status.error.clone();
            s.status.error = s
                .status
                .items
                .iter()
                .find_map(|i| {
                    if let DeleteState::Failed(e) = &i.state {
                        Some(e.clone())
                    } else {
                        None
                    }
                })
                .or(interrupted);
        } else if s.status.error.is_none() {
            s.status.open = false;
        }
        let revision = s
            .status
            .completed
            .as_ref()
            .map_or(1, |c| c.revision.wrapping_add(1));
        s.status.completed = Some(Completed {
            revision,
            target: self.target.clone(),
            parent: self.parent.clone(),
            path: self.path.clone(),
            error: s.status.error.clone(),
        });
        s.status.revision = s.status.revision.wrapping_add(1);
        self.inner.updates.send_replace(s.status.clone());
    }
    fn finish(mut self, result: Result<(), AppError>) {
        self.publish(result);
        self.done = true;
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.done {
            self.publish(Err(AppError::Internal(
                "File operation interrupted / 文件操作中断".into(),
            )));
        }
    }
}
#[cfg(test)]
mod tests;
