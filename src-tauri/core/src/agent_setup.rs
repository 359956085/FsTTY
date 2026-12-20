//! Application-owned local client configuration; selection never changes authorization.
#[derive(Clone, Copy, Debug, Default, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalAgentTransport {
    #[default]
    Stdio,
    Http,
}

#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalAgentTarget {
    Codex,
    Claude,
    Cursor,
    VsCode,
    GeminiCli,
    OpenCode,
    Trae,
    TraeCn,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalAgentSetupState {
    NotDetected,
    Missing,
    Current,
    Outdated,
    Invalid,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAgentCapability {
    pub target: LocalAgentTarget,
    pub installed: bool,
    pub state: LocalAgentSetupState,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalAgentStepStatus {
    Configured,
    Current,
    ManualRequired,
    Failed,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAgentConfigureResult {
    pub target: LocalAgentTarget,
    pub mcp_status: LocalAgentStepStatus,
    pub prompt_status: LocalAgentStepStatus,
    pub message: Option<String>,
}

use crate::{mcp_transport::Values, models::AppError};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
impl LocalAgentTarget {
    pub const ALL: [Self; 8] = [
        Self::Codex,
        Self::Claude,
        Self::Cursor,
        Self::VsCode,
        Self::GeminiCli,
        Self::OpenCode,
        Self::Trae,
        Self::TraeCn,
    ];
    pub fn from_index(i: i32) -> Option<Self> {
        usize::try_from(i)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
            Self::Cursor => "Cursor",
            Self::VsCode => "VS Code / GitHub Copilot",
            Self::GeminiCli => "Gemini CLI",
            Self::OpenCode => "OpenCode",
            Self::Trae => "Trae",
            Self::TraeCn => "Trae CN",
        }
    }
}
#[derive(Clone, Debug)]
pub enum Action {
    Inspect(LocalAgentTransport),
    Configure {
        transport: LocalAgentTransport,
        targets: Vec<LocalAgentTarget>,
        expected_port: u16,
    },
}
#[derive(Clone, Debug)]
pub enum Outcome {
    Inspected {
        capabilities: Vec<LocalAgentCapability>,
        values: Values,
        runtime_ready: bool,
    },
    Configured {
        results: Vec<LocalAgentConfigureResult>,
        values: Values,
    },
}
pub type Task<'a> = Pin<Box<dyn Future<Output = Result<Outcome, AppError>> + Send + 'a>>;
pub trait Store: Send + Sync + 'static {
    fn run(&self, action: Action) -> Task<'_>;
}
#[derive(Clone, Default)]
pub struct Status {
    pub open: bool,
    pub busy: bool,
    pub writing: bool,
    pub loaded: bool,
    pub configured: bool,
    pub transport: LocalAgentTransport,
    pub runtime_ready: bool,
    pub values: Option<Values>,
    pub capabilities: Arc<Vec<LocalAgentCapability>>,
    pub selected: Arc<Vec<LocalAgentTarget>>,
    pub results: Arc<Vec<LocalAgentConfigureResult>>,
    pub error: Option<String>,
    pub revision: u64,
    pub mutation_revision: u64,
}
struct State {
    status: Status,
    closed: bool,
    generation: u64,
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
    prompt: Arc<str>,
}
impl Controller {
    pub fn new(store: Arc<dyn Store>, executor: tokio::runtime::Handle, prompt: String) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    status: Default::default(),
                    closed: false,
                    generation: 0,
                }),
                updates: watch::channel(Status::default()).0,
            }),
            store,
            executor,
            prompt: prompt.into(),
        }
    }
    pub fn prompt(&self) -> &str {
        &self.prompt
    }
    pub fn status(&self) -> Status {
        self.inner.updates.borrow().clone()
    }
    pub fn open(&self, transport: LocalAgentTransport) -> Result<(), AppError> {
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || s.status.busy {
            return Err(AppError::Busy(
                "Local Agent setup is busy / 本地 Agent 配置正在处理".into(),
            ));
        }
        s.generation = s.generation.wrapping_add(1);
        let revision = s.status.revision;
        let mutation = s.status.mutation_revision;
        s.status = Status {
            open: true,
            transport,
            revision,
            mutation_revision: mutation,
            ..Default::default()
        };
        s.status.busy = true;
        s.status.revision = s.status.revision.wrapping_add(1);
        let generation = s.generation;
        self.inner.updates.send_replace(s.status.clone());
        drop(s);
        self.spawn(Action::Inspect(transport), generation, false);
        Ok(())
    }
    pub fn close(&self) -> bool {
        let mut s = self.inner.state.lock().unwrap();
        if s.status.writing {
            return false;
        }
        s.generation = s.generation.wrapping_add(1);
        s.status.open = false;
        s.status.loaded = false;
        s.status.capabilities = Default::default();
        s.status.selected = Default::default();
        s.status.results = Default::default();
        s.status.error = None;
        s.status.revision = s.status.revision.wrapping_add(1);
        self.inner.updates.send_replace(s.status.clone());
        true
    }
    pub fn refresh(&self) -> Result<(), AppError> {
        self.start(false)
    }
    pub fn configure(&self) -> Result<(), AppError> {
        self.start(true)
    }
    pub fn select(&self, index: i32, on: bool) -> Result<(), AppError> {
        let mut s = self.inner.state.lock().unwrap();
        let target = LocalAgentTarget::from_index(index)
            .ok_or_else(|| AppError::Validation("Unknown local Agent / 未知本地 Agent".into()))?;
        if !s.status.open
            || s.status.busy
            || !s.status.loaded
            || !s
                .status
                .capabilities
                .iter()
                .any(|c| c.target == target && c.installed)
        {
            return Err(AppError::Validation(
                "Agent is not available / Agent 尚不可配置".into(),
            ));
        }
        let mut next = (*s.status.selected).clone();
        next.retain(|t| *t != target);
        if on {
            next.push(target);
        }
        s.status.selected = Arc::new(next);
        s.status.revision = s.status.revision.wrapping_add(1);
        self.inner.updates.send_replace(s.status.clone());
        Ok(())
    }
    fn start(&self, writing: bool) -> Result<(), AppError> {
        let mut s = self.inner.state.lock().unwrap();
        if s.closed || !s.status.open || s.status.busy {
            return Err(AppError::Busy(
                "Local Agent setup is busy or closed / 本地 Agent 配置正在处理或已关闭".into(),
            ));
        }
        let action = if writing {
            if !s.status.loaded || s.status.selected.is_empty() || !s.status.runtime_ready {
                return Err(AppError::Validation("Select installed clients and prepare the runtime first / 请勾选已检测到的客户端，并先准备运行时".into()));
            }
            Action::Configure {
                transport: s.status.transport,
                targets: s
                    .status
                    .capabilities
                    .iter()
                    .filter(|c| c.installed && s.status.selected.contains(&c.target))
                    .map(|c| c.target)
                    .collect(),
                expected_port: s
                    .status
                    .values
                    .as_ref()
                    .ok_or_else(|| AppError::Busy("Read settings first / 请先读取设置".into()))?
                    .port,
            }
        } else {
            Action::Inspect(s.status.transport)
        };
        s.status.busy = true;
        s.status.writing = writing;
        s.status.error = None;
        if !writing {
            s.status.loaded = false;
            s.status.capabilities = Default::default();
            s.status.selected = Default::default();
        }
        s.status.results = Default::default();
        s.status.configured = false;
        s.status.revision = s.status.revision.wrapping_add(1);
        let generation = s.generation;
        self.inner.updates.send_replace(s.status.clone());
        drop(s);
        self.spawn(action, generation, writing);
        Ok(())
    }
    fn spawn(&self, action: Action, generation: u64, writing: bool) {
        let done = Completion {
            inner: self.inner.clone(),
            generation,
            writing,
            done: false,
        };
        let store = self.store.clone();
        self.executor.spawn(async move {
            let result = store.run(action).await;
            done.finish(result);
        });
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
    generation: u64,
    writing: bool,
    done: bool,
}
impl Completion {
    fn publish(&self, result: Result<Outcome, AppError>) {
        let mut s = self.inner.state.lock().unwrap();
        s.status.busy = false;
        s.status.writing = false;
        s.status.revision = s.status.revision.wrapping_add(1);
        if self.writing {
            s.status.configured = true;
            s.status.mutation_revision = s.status.mutation_revision.wrapping_add(1);
        }
        if self.generation == s.generation && s.status.open {
            match result {
                Ok(Outcome::Inspected {
                    capabilities,
                    values,
                    runtime_ready,
                }) => {
                    s.status.selected = Arc::new(
                        capabilities
                            .iter()
                            .filter(|c| c.installed)
                            .map(|c| c.target)
                            .collect(),
                    );
                    s.status.capabilities = Arc::new(capabilities);
                    s.status.values = Some(values);
                    s.status.runtime_ready = runtime_ready;
                    s.status.loaded = true;
                }
                Ok(Outcome::Configured { results, values }) => {
                    s.status.results = Arc::new(results);
                    s.status.values = Some(values);
                }
                Err(e) => s.status.error = Some(e.to_string()),
            }
        }
        self.inner.updates.send_replace(s.status.clone());
    }
    fn finish(mut self, result: Result<Outcome, AppError>) {
        self.publish(result);
        self.done = true;
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.done {
            self.publish(Err(AppError::Internal(
                "Local Agent task interrupted / 本地 Agent 任务中断".into(),
            )));
        }
    }
}
pub fn needs_manual_prompt(result: &LocalAgentConfigureResult) -> bool {
    result.mcp_status != LocalAgentStepStatus::Failed
        && result.prompt_status == LocalAgentStepStatus::ManualRequired
}
#[cfg(test)]
mod tests;
