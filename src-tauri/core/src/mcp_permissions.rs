//! Application-owned GUI drafts. Authorization itself remains in the current SQLite service.
use crate::models::{AppError, McpCommandPolicy, McpGroupPermission};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub key: String,
    pub tools: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub groups: Vec<String>,
    pub permissions: Vec<McpGroupPermission>,
    pub catalog: Vec<Descriptor>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Access,
    Read,
    Transfer,
    Write,
    Delete,
    Command,
}
impl Field {
    pub fn from_index(index: i32) -> Option<Self> {
        Some(match index {
            0 => Self::Access,
            1 => Self::Read,
            2 => Self::Transfer,
            3 => Self::Write,
            4 => Self::Delete,
            5 => Self::Command,
            _ => return None,
        })
    }
    pub fn value(self, p: &McpGroupPermission) -> bool {
        match self {
            Self::Access => p.enabled,
            Self::Read => p.file_read,
            Self::Transfer => p.file_transfer,
            Self::Write => p.file_write,
            Self::Delete => p.file_delete,
            Self::Command => p.command_execute,
        }
    }
    fn set(self, p: &mut McpGroupPermission, v: bool) {
        match self {
            Self::Access => p.enabled = v,
            Self::Read => p.file_read = v,
            Self::Transfer => p.file_transfer = v,
            Self::Write => p.file_write = v,
            Self::Delete => p.file_delete = v,
            Self::Command => p.command_execute = v,
        }
    }
}
pub fn permission(values: &[McpGroupPermission], group: &str) -> McpGroupPermission {
    values
        .iter()
        .find(|p| p.group_name == group)
        .cloned()
        .unwrap_or_else(|| McpGroupPermission {
            group_name: group.into(),
            enabled: false,
            session_read: true,
            file_read: true,
            file_transfer: false,
            command_execute: false,
            file_write: false,
            file_delete: false,
            command_policy: Default::default(),
        })
}
/// Visible flags and policies may change. Legacy bits and invisible groups survive.
pub fn validate_draft(expected: &Snapshot, next: &[McpGroupPermission]) -> Result<(), AppError> {
    let mut names = std::collections::HashSet::new();
    for p in next {
        if !names.insert(&p.group_name) {
            return Err(AppError::Validation(
                "Duplicate permission group / 权限分组重复".into(),
            ));
        }
        let old = permission(&expected.permissions, &p.group_name);
        if expected.groups.contains(&p.group_name) {
            if p.session_read != old.session_read {
                return Err(AppError::Validation(
                    "Hidden permission fields changed / 不允许修改未展示的权限字段".into(),
                ));
            }
            crate::mcp_command_policy::normalize_policy(p.command_policy.clone())?;
        } else if !expected.permissions.contains(p) {
            return Err(AppError::Validation(
                "Refresh groups before editing / 分组已变化，请重新读取".into(),
            ));
        }
    }
    for p in &expected.permissions {
        if !next.iter().any(|v| v.group_name == p.group_name) {
            return Err(AppError::Validation(
                "Existing permission rows must be retained / 已有权限记录必须保留".into(),
            ));
        }
    }
    Ok(())
}
pub type ResultFuture<'a> = Pin<Box<dyn Future<Output = Result<Snapshot, AppError>> + Send + 'a>>;
pub trait Store: Send + Sync + 'static {
    fn read(&self) -> ResultFuture<'_>;
    fn save(&self, expected: Snapshot, next: Vec<McpGroupPermission>) -> ResultFuture<'_>;
}
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub snapshot: Option<Arc<Snapshot>>,
    pub draft: Arc<Vec<McpGroupPermission>>,
    pub busy: bool,
    pub saving: bool,
    pub dirty: bool,
    pub stale: bool,
    pub saved: bool,
    pub error: Option<AppError>,
    pub revision: u64,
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
    pub fn edit(&self, group: &str, field: Field, value: bool) -> Result<(), AppError> {
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy || s.status.stale {
            return Err(AppError::Busy(
                "Permissions busy or stale / 权限正在处理或需要重新读取".into(),
            ));
        }
        let snap = s.status.snapshot.clone().ok_or_else(|| {
            AppError::Validation("Load permission groups first / 请先读取权限分组".into())
        })?;
        if !snap.groups.iter().any(|g| g == group) {
            return Err(AppError::Validation(
                "Unknown permission group / 权限分组不存在".into(),
            ));
        }
        let mut draft = (*s.status.draft).clone();
        let mut p = permission(&draft, group);
        field.set(&mut p, value);
        if let Some(current) = draft.iter_mut().find(|v| v.group_name == group) {
            *current = p;
        } else if p != permission(&[], group) {
            draft.push(p);
        }
        if !snap.permissions.iter().any(|p| p.group_name == group)
            && permission(&draft, group) == permission(&[], group)
        {
            draft.retain(|p| p.group_name != group);
        }
        s.status.draft = Arc::new(draft);
        s.status.dirty = snap
            .groups
            .iter()
            .any(|g| permission(&snap.permissions, g) != permission(&s.status.draft, g));
        s.status.saved = false;
        s.status.error = None;
        s.status.revision += 1;
        self.inner.updates.send_replace(s.status.clone());
        Ok(())
    }
    /// Merge a modal draft only into the exact parent revision it was opened from.
    pub fn edit_policy(
        &self,
        group: &str,
        revision: u64,
        policy: McpCommandPolicy,
    ) -> Result<(), AppError> {
        let policy = crate::mcp_command_policy::normalize_policy(policy)?;
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy || s.status.stale || s.status.revision != revision {
            return Err(AppError::Busy("Permission draft changed; reopen policy editor / 权限草稿已变化，请重新打开策略编辑".into()));
        }
        let snap = s
            .status
            .snapshot
            .clone()
            .filter(|p| p.groups.iter().any(|g| g == group))
            .ok_or_else(|| {
                AppError::Validation("Unknown permission group / 权限分组不存在".into())
            })?;
        let mut draft = (*s.status.draft).clone();
        let mut p = permission(&draft, group);
        p.command_policy = policy;
        if let Some(existing) = draft.iter_mut().find(|v| v.group_name == group) {
            *existing = p;
        } else if p != permission(&[], group) {
            draft.push(p);
        }
        if !snap.permissions.iter().any(|p| p.group_name == group)
            && permission(&draft, group) == permission(&[], group)
        {
            draft.retain(|p| p.group_name != group);
        }
        s.status.dirty = snap
            .groups
            .iter()
            .any(|g| permission(&snap.permissions, g) != permission(&draft, g));
        s.status.draft = Arc::new(draft);
        s.status.saved = false;
        s.status.error = None;
        s.status.revision += 1;
        self.inner.updates.send_replace(s.status.clone());
        Ok(())
    }
    pub fn refresh(&self) -> Result<(), AppError> {
        self.start(false, false)
    }
    pub fn discard_and_refresh(&self) -> Result<(), AppError> {
        self.start(false, true)
    }
    pub fn save(&self) -> Result<(), AppError> {
        self.start(true, false)
    }
    fn start(&self, save: bool, discard: bool) -> Result<(), AppError> {
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy {
            return Err(AppError::Busy(
                "Permission operation busy or closed / 权限正在处理或服务已关闭".into(),
            ));
        }
        if !save && s.status.dirty && !discard {
            return Err(AppError::Busy(
                "Unsaved permissions; save or discard first / 权限尚未保存，请先保存或放弃草稿"
                    .into(),
            ));
        }
        let change = if save {
            if !s.status.dirty {
                return Ok(());
            }
            let snapshot = s
                .status
                .snapshot
                .as_ref()
                .filter(|_| !s.status.stale)
                .ok_or_else(|| {
                    AppError::Validation(
                        "Refresh permissions before saving / 保存前请重新读取权限".into(),
                    )
                })?;
            validate_draft(snapshot, &s.status.draft)?;
            Some(((**snapshot).clone(), (*s.status.draft).clone()))
        } else {
            None
        };
        if discard {
            if let Some(snapshot) = s.status.snapshot.clone() {
                s.status.draft = Arc::new(snapshot.permissions.clone());
            }
            s.status.dirty = false;
        }
        s.status.busy = true;
        s.status.saving = save;
        s.status.saved = false;
        s.status.error = None;
        self.inner.updates.send_replace(s.status.clone());
        drop(s);
        let inner = self.inner.clone();
        let store = self.store.clone();
        let guard = Completion {
            inner: inner.clone(),
            done: false,
        };
        self.executor.spawn(async move {
            let result = match change {
                Some((snapshot, next)) => store.save(snapshot, next).await,
                None => store.read().await,
            };
            let mut s = inner.state.lock().unwrap();
            match result {
                Ok(snapshot) => {
                    s.status.draft = Arc::new(snapshot.permissions.clone());
                    s.status.snapshot = Some(Arc::new(snapshot));
                    s.status.dirty = false;
                    s.status.stale = false;
                    s.status.saved = save;
                }
                Err(error) => {
                    s.status.stale = !save || matches!(error, AppError::Busy(_));
                    s.status.error = Some(error);
                }
            }
            s.status.busy = false;
            s.status.saving = false;
            s.status.revision += 1;
            inner.updates.send_replace(s.status.clone());
            guard.finish();
        });
        Ok(())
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
            s.status.stale = true;
            s.status.error = Some(AppError::Internal(
                "Permission task interrupted; refresh required / 权限任务中断，请重新读取".into(),
            ));
            s.status.revision += 1;
            self.inner.updates.send_replace(s.status.clone());
        }
    }
}
#[cfg(test)]
mod tests;
