//! Session mutation orchestration. No view objects or secrets enter this service.
use crate::models::{
    AppError, LocalSessionPayload, LocalShell, SessionAuth, WorkspaceSession, WorkspaceSessionGroup,
};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
pub type FutureResult<'a, T> = Pin<Box<dyn Future<Output = Result<T, AppError>> + Send + 'a>>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ssh,
    Cmd,
    Powershell,
    GitBash,
}
impl Kind {
    pub fn shell(self) -> Option<LocalShell> {
        match self {
            Self::Ssh => None,
            Self::Cmd => Some(LocalShell::Cmd),
            Self::Powershell => Some(LocalShell::Powershell),
            Self::GitBash => Some(LocalShell::GitBash),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Draft {
    pub id: Option<String>,
    pub kind: Kind,
    pub name: String,
    pub group: String,
    pub host: String,
    pub port: String,
    pub username: String,
    pub private_key: bool,
    pub directory: String,
    pub admin: bool,
    pub tags: Vec<String>,
}
impl Draft {
    pub fn new(kind: Kind) -> Self {
        Self {
            id: None,
            kind,
            name: match kind {
                Kind::Ssh => "",
                Kind::Cmd => "CMD",
                Kind::Powershell => "PowerShell",
                Kind::GitBash => "Git Bash",
            }
            .into(),
            group: String::new(),
            host: String::new(),
            port: "22".into(),
            username: String::new(),
            private_key: false,
            directory: String::new(),
            admin: false,
            tags: vec![],
        }
    }
    pub fn from_profile(profile: &WorkspaceSession) -> Self {
        match profile {
            WorkspaceSession::Ssh(p) => Self {
                id: Some(p.id.clone()),
                name: p.name.clone(),
                group: p.group.clone(),
                host: p.host.clone(),
                port: p.port.to_string(),
                username: p.username.clone(),
                private_key: matches!(p.auth, SessionAuth::PrivateKey { .. }),
                tags: p.tags.clone(),
                ..Self::new(Kind::Ssh)
            },
            WorkspaceSession::Local(p) => Self {
                id: Some(p.id.clone()),
                name: p.name.clone(),
                group: p.group.clone(),
                directory: p.starting_directory.clone(),
                admin: p.run_as_admin,
                tags: p.tags.clone(),
                ..Self::new(match p.shell {
                    LocalShell::Cmd => Kind::Cmd,
                    LocalShell::Powershell => Kind::Powershell,
                    LocalShell::GitBash => Kind::GitBash,
                })
            },
        }
    }
    pub fn validate(&self) -> Result<(), AppError> {
        if let Some(id) = &self.id {
            uuid::Uuid::parse_str(id).map_err(|_| AppError::Validation("会话标识无效".into()))?;
        }
        for value in [&self.name, &self.group] {
            if value.trim().chars().count() > 128 || value.chars().any(char::is_control) {
                return Err(AppError::Validation("名称或分组不正确".into()));
            }
        }
        if self.kind == Kind::Ssh {
            if self.host.trim().is_empty() || self.username.trim().is_empty() {
                return Err(AppError::Validation("主机与账号不能为空".into()));
            }
            let port = self.port.trim();
            if port.is_empty()
                || !port.bytes().all(|b| b.is_ascii_digit())
                || port.parse::<u16>().ok().is_none_or(|v| v == 0)
            {
                return Err(AppError::Validation("端口必须为 1～65535 的整数".into()));
            }
        } else if self.name.trim().is_empty() {
            return Err(AppError::Validation("名称不能为空".into()));
        }
        Ok(())
    }
    pub fn local_payload(&self) -> Result<LocalSessionPayload, AppError> {
        self.validate()?;
        Ok(LocalSessionPayload {
            id: self.id.clone(),
            name: self.name.trim().into(),
            group: self.group.trim().into(),
            shell: self
                .kind
                .shell()
                .ok_or_else(|| AppError::Validation("不是本地终端".into()))?,
            starting_directory: self.directory.trim().into(),
            run_as_admin: self.admin,
        })
    }
}
#[derive(Clone, Debug)]
pub enum Action {
    Save(Draft),
    Delete(String),
    Credentials(String),
    Verify(String),
    RenameGroup {
        group: String,
        new_name: String,
    },
    DeleteGroup {
        group: String,
        members: Vec<String>,
    },
    ReorderGroup {
        group: String,
        index: usize,
    },
    ReorderSession {
        key: String,
        group: String,
        index: usize,
    },
    Refresh,
}
impl Action {
    fn validate(&self) -> Result<(), AppError> {
        match self {
            Self::RenameGroup { group, new_name } => {
                validate_group(group)?;
                validate_group(new_name)?;
                if group == "未分组" || new_name.trim() == "未分组" {
                    return Err(AppError::Validation("系统默认分组不能重命名".into()));
                }
                Ok(())
            }
            Self::DeleteGroup { group, members } => {
                if members.is_empty() || members.len() > 500 {
                    return Err(AppError::Validation("分组成员快照无效".into()));
                }
                for key in members {
                    Self::Delete(key.clone()).validate()?;
                }
                validate_group(group)?;
                if group == "未分组" {
                    return Err(AppError::Validation("系统默认分组不能删除".into()));
                }
                Ok(())
            }
            Self::ReorderGroup { group, .. } => validate_group(group),
            Self::ReorderSession { key, group, .. } => {
                validate_group(group)?;
                Self::Delete(key.clone()).validate()
            }
            Self::Save(d) => d.validate(),
            Self::Refresh => Ok(()),
            Self::Delete(key) | Self::Credentials(key) | Self::Verify(key) => {
                let (kind, id) = key
                    .split_once(':')
                    .ok_or_else(|| AppError::Validation("会话标识无效".into()))?;
                if !matches!(kind, "ssh" | "local")
                    || (!matches!(self, Self::Delete(_)) && kind != "ssh")
                    || uuid::Uuid::parse_str(id).is_err()
                {
                    return Err(AppError::Validation("会话标识无效".into()));
                }
                Ok(())
            }
        }
    }
}
fn validate_group(value: &str) -> Result<(), AppError> {
    if value.trim().is_empty()
        || value.trim().chars().count() > 128
        || value.chars().any(char::is_control)
    {
        Err(AppError::Validation("分组名称无效".into()))
    } else {
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub struct Change {
    pub key: String,
    pub created: bool,
    pub deleted: bool,
    pub invalidated: bool,
    pub saved: Option<WorkspaceSession>,
    pub removed_keys: Vec<String>,
    pub renamed_group: Option<(String, String)>,
}
pub trait Store: Send + Sync + 'static {
    fn apply(&self, action: Action) -> FutureResult<'_, Change>;
    fn load(&self) -> FutureResult<'_, Vec<WorkspaceSessionGroup>>;
}
#[derive(Clone, Debug)]
pub struct Completion {
    pub request: u64,
    pub change: Option<Change>,
}
#[derive(Clone, Debug)]
pub struct Status {
    pub groups: Arc<Vec<WorkspaceSessionGroup>>,
    pub revision: u64,
    pub busy: bool,
    pub stale: bool,
    pub error: Option<AppError>,
    pub completed: Option<Completion>,
}
struct State {
    status: Status,
    closed: bool,
    request: u64,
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
    pub fn new(
        groups: Vec<WorkspaceSessionGroup>,
        store: Arc<dyn Store>,
        executor: tokio::runtime::Handle,
    ) -> Self {
        let status = Status {
            groups: Arc::new(groups),
            revision: 0,
            busy: false,
            stale: false,
            error: None,
            completed: None,
        };
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    status: status.clone(),
                    closed: false,
                    request: 0,
                }),
                updates: watch::channel(status).0,
            }),
            store,
            executor,
        }
    }
    pub fn status(&self) -> Status {
        self.inner.updates.borrow().clone()
    }
    pub fn submit(&self, action: Action) -> Result<u64, AppError> {
        action.validate()?;
        let mut state = self.inner.state.lock().unwrap();
        if state.closed || state.status.busy {
            return Err(AppError::Busy("会话操作正在执行或服务已关闭".into()));
        }
        if state.status.stale && !matches!(action, Action::Refresh) {
            return Err(AppError::Validation("请先刷新终端列表".into()));
        }
        state.request += 1;
        let request = state.request;
        state.status.busy = true;
        state.status.error = None;
        state.status.completed = Some(Completion {
            request,
            change: None,
        });
        self.inner.updates.send_replace(state.status.clone());
        drop(state);
        let inner = self.inner.clone();
        let store = self.store.clone();
        let guard = Guard {
            inner: inner.clone(),
            finished: false,
        };
        self.executor.spawn(async move {
            let applied = if matches!(action, Action::Refresh) {
                Ok(None)
            } else {
                store.apply(action).await.map(Some)
            };
            // Publish a committed mutation before awaiting reload; an interrupted reload must not resubmit it.
            if let Ok(change) = &applied {
                let mut state = inner.state.lock().unwrap();
                state.status.completed = Some(Completion {
                    request,
                    change: change.clone(),
                });
                inner.updates.send_replace(state.status.clone());
            }
            let committed = applied.as_ref().is_ok_and(|change| change.is_some());
            let refreshed = store.load().await;
            let mut state = inner.state.lock().unwrap();
            state.status.stale = refreshed.is_err();
            state.status.error = applied.err();
            match refreshed {
                Ok(groups) => {
                    state.status.groups = Arc::new(groups);
                    state.status.revision += 1;
                }
                Err(error) => {
                    state.status.error.get_or_insert_with(|| {
                        AppError::Persistence(format!(
                            "{}：{error}",
                            if committed {
                                "操作已完成，但列表刷新失败；请刷新列表"
                            } else {
                                "终端列表刷新失败；请重试刷新"
                            }
                        ))
                    });
                }
            }
            state.status.busy = false;
            inner.updates.send_replace(state.status.clone());
            drop(state);
            guard.finish();
        });
        Ok(request)
    }
    pub async fn wait(&self) -> Result<(), AppError> {
        let mut rx = self.inner.updates.subscribe();
        loop {
            let s = rx.borrow_and_update().clone();
            if !s.busy {
                return s.error.map_or(Ok(()), Err);
            }
            rx.changed()
                .await
                .map_err(|_| AppError::Internal("会话操作中断".into()))?;
        }
    }
    pub async fn shutdown(&self) -> Result<(), AppError> {
        self.inner.state.lock().unwrap().closed = true;
        self.wait().await
    }
}
struct Guard {
    inner: Arc<Inner>,
    finished: bool,
}
impl Guard {
    fn finish(mut self) {
        self.finished = true;
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let mut s = self.inner.state.lock().unwrap();
        s.status.busy = false;
        s.status.stale = true;
        s.status.error = Some(AppError::Internal(
            "会话操作中断；请刷新列表核对实际结果".into(),
        ));
        self.inner.updates.send_replace(s.status.clone());
    }
}
#[cfg(test)]
mod tests;
