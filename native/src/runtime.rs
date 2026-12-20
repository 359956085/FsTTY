//! FsTTY owns sessions here. No Slint objects or view lifetime participate in I/O.
use fstty_core::{models::LocalSession, TerminalOutput, TerminalOutputSender};
use slint_term_core::{Terminal, TerminalEvent, TerminalSize};
use slint_term_transport::{async_trait, external_channel, Session, SessionEvent, TerminalWriter};
use std::{
    collections::HashMap,
    io,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
pub const HISTORY_BUDGET_NOTICE: &str = "终端历史已按内存预算裁剪";
mod history_writer;
use uuid::Uuid;

#[derive(Clone)]
pub enum Open {
    Ssh(String),
    Local(LocalSession),
    Quick(LocalSession),
}
impl Open {
    fn source_key(&self) -> String {
        match self {
            Self::Ssh(id) => format!("ssh:{id}"),
            Self::Local(session) => format!("local:{}", session.id),
            Self::Quick(session) => format!("quick:{}", session.id),
        }
    }
    fn title(&self) -> String {
        match self {
            Self::Ssh(_) => "SSH".into(),
            Self::Local(session) | Self::Quick(session) => session.name.clone(),
        }
    }
}
#[derive(Clone)]
pub struct RemoteMetadata {
    pub home_path: String,
    pub shell_name: Option<fstty_core::models::ShellName>,
}
pub struct Opened {
    pub remote: Option<RemoteMetadata>,
    pub connection: String,
    pub title: String,
    pub local_token: Option<String>,
    pub local: bool,
}
#[async_trait]
pub trait Host: Send + Sync + 'static {
    async fn open(
        &self,
        target: Open,
        runtime: Uuid,
        output: TerminalOutputSender,
    ) -> io::Result<Opened>;
    async fn write(&self, connection: &str, data: Vec<u8>) -> io::Result<()>;
    async fn resize(&self, connection: &str, size: TerminalSize) -> io::Result<()>;
    async fn close(&self, connection: &str) -> io::Result<()>;
    async fn shutdown(&self);
    async fn record_command(&self, command: String) -> io::Result<()>;
    fn report_terminal_error(&self, terminal: Uuid, message: &str);
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Restored,
    Opening,
    Running,
    Exited(Option<u32>),
    Closed,
    Failed(String),
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub title: String,
    pub phase: Phase,
    pub directory: Option<String>,
    /// Prior-process hint, kept separate from this connection's reported directory.
    pub previous_directory: Option<String>,
    pub remote_shell: fstty_core::remote_shell::Status,
    pub integration_shell: Option<fstty_core::models::ShellName>,
    pub issue: Option<String>,
    pub local_history_clear: bool,
    pub local_history_control: bool,
}
#[derive(Clone, Debug)]
pub enum ViewEvent {
    Clipboard {
        generation: u64,
        epoch: u64,
        text: String,
    },
}
#[derive(Clone)]
pub struct TerminalHandle(Arc<TerminalState>);
#[derive(Clone)]
pub struct IntegrationTicket {
    generation: u64,
    activity: u64,
    epoch: u64,
    created: std::time::Instant,
}
// Input can end before transport cleanup. Keep it separate from a user close request
// so the driver still receives the SDK's original exit code or error.
#[derive(Clone)]
struct InputGate(watch::Sender<bool>);
impl Default for InputGate {
    fn default() -> Self {
        Self(watch::channel(false).0)
    }
}
impl InputGate {
    fn close(&self) {
        self.0.send_replace(true);
    }
    fn is_closed(&self) -> bool {
        *self.0.borrow()
    }
    fn subscribe(&self) -> watch::Receiver<bool> {
        self.0.subscribe()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileConnection {
    pub target: fstty_core::remote_browser::Target,
    pub home: String,
}
struct TerminalState {
    id: Uuid,
    source_key: String,
    target: Open,
    restarting: AtomicBool,
    activity: AtomicU64,
    session: OnceLock<Session>,
    files: OnceLock<FileConnection>,
    snapshot: watch::Sender<Snapshot>,
    stop: watch::Sender<bool>,
    input_gate: InputGate,
    input: mpsc::Sender<QueuedInput>,
    view_events: broadcast::Sender<ViewEvent>,
    completion: watch::Sender<Option<Result<(), String>>>,
}
pub enum TerminalInput {
    Write(Vec<u8>),
    Resize(TerminalSize),
    History(String),
    ConfirmIntegration(IntegrationTicket),
}
struct QueuedInput {
    input: TerminalInput,
    reply: Option<oneshot::Sender<Result<(), String>>>,
}

impl TerminalHandle {
    pub fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn restarting(&self) -> bool {
        self.0.restarting.load(Ordering::Acquire)
    }
    pub fn is_local(&self) -> bool {
        matches!(&self.0.target, Open::Local(_) | Open::Quick(_))
    }
    /// Immutable launch snapshot; presentation never consults a later edited profile.
    pub fn local_profile(&self) -> Option<(fstty_core::models::LocalShell, bool)> {
        match &self.0.target {
            Open::Ssh(_) => None,
            Open::Local(s) | Open::Quick(s) => Some((s.shell, s.run_as_admin)),
        }
    }
    pub fn id(&self) -> Uuid {
        self.0.id
    }
    pub fn restore_reference(&self) -> fstty_core::workspace_state::Tab {
        use fstty_core::workspace_state::{Source, Tab};
        let (source, run_as_admin) = match &self.0.target {
            Open::Ssh(id) => (Source::Ssh(id.clone()), false),
            Open::Local(s) => (Source::Local(s.id.clone()), s.run_as_admin),
            Open::Quick(s) => (Source::Quick(s.shell), s.run_as_admin),
        };
        Tab {
            id: self.id().to_string(),
            source,
            run_as_admin,
            last_directory: {
                let s = self.snapshot();
                s.directory.or(s.previous_directory)
            },
        }
    }
    pub fn integration_ticket(&self) -> Option<IntegrationTicket> {
        #[cfg(feature = "sdk-next")]
        {
            let snapshot = self.snapshot();
            if !self.accepts_input()
                || self.is_local()
                || snapshot.integration_shell.is_none()
                || !snapshot.remote_shell.can_confirm()
            {
                return None;
            }
            let session = self.0.session.get()?;
            let terminal = session.terminal.lock().unwrap();
            if terminal.alternate() || terminal.shell_state().native_commands {
                return None;
            }
            Some(IntegrationTicket {
                generation: session.generation,
                activity: self.0.activity.load(Ordering::Acquire),
                epoch: terminal.view_epoch(),
                created: std::time::Instant::now(),
            })
        }
        #[cfg(not(feature = "sdk-next"))]
        {
            None
        }
    }
    pub fn integration_is_current(&self, ticket: &IntegrationTicket) -> bool {
        ticket.created.elapsed() < std::time::Duration::from_secs(30)
            && self.integration_ticket().is_some_and(|now| {
                now.generation == ticket.generation
                    && now.activity == ticket.activity
                    && now.epoch == ticket.epoch
            })
    }
    pub fn source_key(&self) -> &str {
        &self.0.source_key
    }
    pub fn snapshot(&self) -> Snapshot {
        self.0.snapshot.borrow().clone()
    }
    pub fn screen(&self) -> Option<Arc<Mutex<Terminal>>> {
        if self.snapshot().phase == Phase::Opening {
            return None;
        }
        self.0.session.get().map(|s| s.terminal.clone())
    }
    #[cfg(feature = "sdk-next")]
    pub fn output_stats(&self) -> Option<slint_term_transport::OutputStats> {
        self.0.session.get().map(|s| s.output_stats())
    }
    /// GUI files use this immutable live connection, never a saved profile lookup.
    pub fn file_connection(&self) -> Option<FileConnection> {
        (!self.is_local() && self.accepts_input())
            .then(|| self.0.files.get().cloned())
            .flatten()
    }
    pub fn generation(&self) -> Option<u64> {
        self.0.session.get().map(|s| s.generation)
    }
    pub fn subscribe_view(&self) -> broadcast::Receiver<ViewEvent> {
        self.0.view_events.subscribe()
    }
    pub fn request_close(&self) {
        self.0.input_gate.close();
        self.0.stop.send_replace(true);
        self.0.snapshot.send_modify(|s| {
            if s.phase == Phase::Restored {
                s.phase = Phase::Closed;
            }
        });
    }
    pub fn report_issue(&self, message: Option<String>) {
        self.0.snapshot.send_modify(|s| s.issue = message);
    }
    pub fn accepts_input(&self) -> bool {
        !*self.0.stop.borrow()
            && !self.0.input_gate.is_closed()
            && self.snapshot().phase == Phase::Running
    }
    pub fn try_input(&self, input: TerminalInput) -> io::Result<()> {
        if matches!(input, TerminalInput::Write(_) | TerminalInput::History(_)) {
            self.0.activity.fetch_add(1, Ordering::AcqRel);
        }
        if !self.accepts_input() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        self.0
            .input
            .try_send(QueuedInput { input, reply: None })
            .map_err(|e| {
                self.0
                    .snapshot
                    .send_modify(|s| s.issue = Some("终端输入队列已满，请稍后重试".into()));
                io::Error::new(io::ErrorKind::WouldBlock, e.to_string())
            })
    }
    pub async fn input(&self, input: TerminalInput) -> io::Result<()> {
        if matches!(input, TerminalInput::Write(_) | TerminalInput::History(_)) {
            self.0.activity.fetch_add(1, Ordering::AcqRel);
        }
        if !self.accepts_input() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let (sender, receiver) = oneshot::channel();
        let mut stopped = self.0.input_gate.subscribe();
        tokio::select! {
            biased;
            _ = wait_for_stop(&mut stopped) => return Err(io::ErrorKind::BrokenPipe.into()),
            result = self.0.input.send(QueuedInput { input, reply: Some(sender) }) => result.map_err(|_| io::ErrorKind::BrokenPipe)?,
        }
        // Queued reply senders can outlive the close request while Host cleanup is pending.
        tokio::select! {
            biased;
            _ = wait_for_stop(&mut stopped) => Err(io::ErrorKind::BrokenPipe.into()),
            result = receiver => result.map_err(|_| io::ErrorKind::BrokenPipe)?.map_err(io::Error::other),
        }
    }
    pub async fn closed(&self) -> io::Result<()> {
        let mut completion = self.0.completion.subscribe();
        loop {
            if let Some(result) = completion.borrow_and_update().clone() {
                return result.map_err(io::Error::other);
            }
            completion
                .changed()
                .await
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
    }
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub ansi: [u32; 16],
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
}
impl Palette {
    fn apply(self, terminal: &mut Terminal) {
        terminal.set_palette(self.ansi, self.foreground, self.background, self.cursor);
    }
}
#[derive(Clone)]
pub struct Workspace {
    host: Arc<dyn Host>,
    history_writer: Arc<history_writer::Writer>,
    executor: tokio::runtime::Handle,
    registry: Arc<Mutex<Registry>>,
    shutdown: fstty_core::CloseCoordinator,
}
#[derive(Default)]
struct Registry {
    allow_clipboard: bool,
    stopping: bool,
    terminals: HashMap<Uuid, TerminalHandle>,
    order: Vec<Uuid>,
    palette: Option<Palette>,
}
impl Workspace {
    pub fn new(
        host: Arc<dyn Host>,
        executor: tokio::runtime::Handle,
        allow_clipboard: bool,
    ) -> Self {
        Self {
            history_writer: history_writer::Writer::new(host.clone(), &executor),
            host,
            executor,
            registry: Arc::new(Mutex::new(Registry {
                allow_clipboard,
                ..Default::default()
            })),
            shutdown: Default::default(),
        }
    }
    pub fn remote_clipboard_allowed(&self) -> bool {
        self.registry.lock().unwrap().allow_clipboard
    }
    pub fn set_remote_clipboard(&self, allowed: bool) {
        let mut registry = self.registry.lock().unwrap();
        if registry.allow_clipboard == allowed {
            return;
        }
        registry.allow_clipboard = allowed;
        for terminal in registry.terminals.values() {
            if let Some(screen) = terminal.screen() {
                screen.lock().unwrap().allow_remote_clipboard(allowed);
            }
        }
    }
    pub fn confirm_integration(
        &self,
        terminal: TerminalHandle,
        ticket: IntegrationTicket,
    ) -> io::Result<()> {
        if !self.terminals().iter().any(|t| t.same_instance(&terminal))
            || !terminal.integration_is_current(&ticket)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "终端状态已变化，请重新确认",
            ));
        }
        self.executor.spawn(async move {
            if let Err(error) = terminal
                .input(TerminalInput::ConfirmIntegration(ticket))
                .await
            {
                terminal.report_issue(Some(format!("Shell integration: {error}")));
            }
        });
        Ok(())
    }
    pub fn start(&self, target: Open) -> io::Result<TerminalHandle> {
        self.start_internal(Uuid::new_v4(), target, None, true)
    }
    pub fn restore(
        &self,
        id: Uuid,
        target: Open,
        title: String,
        previous_directory: Option<String>,
    ) -> io::Result<TerminalHandle> {
        let local = !matches!(target, Open::Ssh(_));
        if previous_directory
            .as_deref()
            .is_some_and(|p| !fstty_core::workspace_state::valid_directory(p, local))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid remembered directory",
            ));
        }
        let t = self.start_internal(id, target, None, false)?;
        t.0.snapshot.send_modify(|s| {
            s.title = title;
            s.previous_directory = previous_directory;
        });
        Ok(t)
    }
    fn start_internal(
        &self,
        id: Uuid,
        target: Open,
        expected: Option<&TerminalHandle>,
        start: bool,
    ) -> io::Result<TerminalHandle> {
        let mut registry = self.registry.lock().unwrap();
        if registry.stopping {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if let Some(expected) = expected {
            if !registry.order.contains(&id)
                || !registry
                    .terminals
                    .get(&id)
                    .is_some_and(|t| t.same_instance(expected))
            {
                return Err(io::ErrorKind::NotFound.into());
            }
        } else if registry.terminals.contains_key(&id) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let (input, receiver) = mpsc::channel(128);
        let (snapshot, _) = watch::channel(Snapshot {
            title: target.title(),
            phase: if start {
                Phase::Opening
            } else {
                Phase::Restored
            },
            directory: None,
            previous_directory: None,
            remote_shell: fstty_core::remote_shell::Status::NotApplicable,
            integration_shell: None,
            issue: None,
            local_history_clear: false,
            local_history_control: false,
        });
        let terminal = TerminalHandle(Arc::new(TerminalState {
            id,
            source_key: target.source_key(),
            target: target.clone(),
            restarting: AtomicBool::new(false),
            activity: AtomicU64::new(0),
            session: OnceLock::new(),
            files: OnceLock::new(),
            snapshot,
            stop: watch::channel(false).0,
            input_gate: Default::default(),
            input,
            view_events: broadcast::channel(128).0,
            completion: watch::channel(if start { None } else { Some(Ok(())) }).0,
        }));
        if expected.is_none() {
            registry.order.push(terminal.id());
        }
        registry.terminals.insert(terminal.id(), terminal.clone());
        if !start {
            return Ok(terminal);
        }
        let handle = terminal.clone();
        let host = self.host.clone();
        let history_writer = self.history_writer.clone();
        let registry = self.registry.clone();
        self.executor.spawn(async move {
            let guard = CompletionGuard {
                terminal: handle.clone(),
            };
            let result = drive(
                handle.clone(),
                target,
                host.clone(),
                receiver,
                registry,
                history_writer,
            )
            .await;
            if let Err(error) = &result {
                host.report_terminal_error(handle.id(), &error.to_string());
                handle
                    .0
                    .snapshot
                    .send_modify(|s| s.phase = Phase::Failed(error.to_string()));
            }
            handle
                .0
                .completion
                .send_replace(Some(result.map_err(|e| e.to_string())));
            drop(guard);
        });
        Ok(terminal)
    }
    pub fn set_palette(&self, palette: Palette) {
        let mut registry = self.registry.lock().unwrap();
        registry.palette = Some(palette);
        for terminal in registry.terminals.values() {
            if let Some(session) = terminal.0.session.get() {
                palette.apply(&mut session.terminal.lock().unwrap());
            }
        }
    }
    pub fn terminals(&self) -> Vec<TerminalHandle> {
        let registry = self.registry.lock().unwrap();
        registry
            .order
            .iter()
            .filter_map(|id| registry.terminals.get(id).cloned())
            .collect()
    }
    pub fn close_tab(&self, id: Uuid) {
        self.close_tabs(&[id]);
    }
    pub fn close_tabs(&self, ids: &[Uuid]) {
        self.close_tabs_checked(ids, None);
    }
    pub fn close_if_current(&self, anchor: &TerminalHandle, ids: &[Uuid]) -> bool {
        self.close_tabs_checked(ids, Some(anchor))
    }
    fn close_tabs_checked(&self, ids: &[Uuid], expected: Option<&TerminalHandle>) -> bool {
        let terminals = {
            let mut registry = self.registry.lock().unwrap();
            if expected.is_some_and(|old| {
                !registry.order.contains(&old.id())
                    || !registry
                        .terminals
                        .get(&old.id())
                        .is_some_and(|t| t.same_instance(old))
            }) {
                return false;
            }
            registry.order.retain(|tab| !ids.contains(tab));
            ids.iter()
                .filter_map(|id| registry.terminals.get(id).cloned())
                .collect::<Vec<_>>()
        };
        for t in &terminals {
            t.request_close();
        }
        for terminal in terminals {
            let registry = self.registry.clone();
            self.executor.spawn(async move {
                let _ = terminal.closed().await;
                let mut registry = registry.lock().unwrap();
                if registry
                    .terminals
                    .get(&terminal.id())
                    .is_some_and(|t| t.same_instance(&terminal))
                {
                    registry.terminals.remove(&terminal.id());
                }
            });
        }
        true
    }
    pub fn reconnect(&self, id: Uuid) -> io::Result<()> {
        let terminal = {
            let registry = self.registry.lock().unwrap();
            if registry.stopping || !registry.order.contains(&id) {
                return Err(io::ErrorKind::NotConnected.into());
            }
            let terminal = registry
                .terminals
                .get(&id)
                .cloned()
                .ok_or(io::ErrorKind::NotFound)?;
            if matches!(terminal.snapshot().phase, Phase::Opening | Phase::Running)
                || terminal.0.restarting.swap(true, Ordering::AcqRel)
            {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            terminal
        };
        let app = self.clone();
        let guard = RestartGuard(terminal.clone());
        self.executor.spawn(async move {
            let _ = terminal.closed().await;
            if let Err(e) = app.start_internal(id, terminal.0.target.clone(), Some(&terminal), true)
            {
                terminal
                    .0
                    .snapshot
                    .send_modify(|s| s.issue = Some(e.to_string()));
            }
            drop(guard);
        });
        Ok(())
    }
    pub async fn disconnect_source(&self, key: &str, remove: bool) -> io::Result<()> {
        self.disconnect_sources(&[key.to_string()], remove).await
    }
    pub async fn disconnect_sources(&self, keys: &[String], remove: bool) -> io::Result<()> {
        let terminals = {
            let mut registry = self.registry.lock().unwrap();
            let items = registry
                .terminals
                .values()
                .filter(|t| keys.iter().any(|key| t.source_key() == key))
                .cloned()
                .collect::<Vec<_>>();
            if remove {
                let ids = items.iter().map(TerminalHandle::id).collect::<Vec<_>>();
                registry.order.retain(|id| !ids.contains(id));
            }
            items
        };
        for terminal in &terminals {
            terminal.request_close();
        }
        let mut failures = Vec::new();
        for terminal in terminals {
            if let Err(e) = terminal.closed().await {
                failures.push(e.to_string());
            }
            if remove {
                let mut registry = self.registry.lock().unwrap();
                if registry
                    .terminals
                    .get(&terminal.id())
                    .is_some_and(|t| t.same_instance(&terminal))
                {
                    registry.terminals.remove(&terminal.id());
                }
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(failures.join("; ")))
        }
    }
    pub async fn shutdown(&self) -> io::Result<()> {
        self.registry.lock().unwrap().stopping = true;
        let workspace = self.clone();
        self.shutdown
            .close(async move {
                let terminals = {
                    let mut registry = workspace.registry.lock().unwrap();
                    registry.stopping = true;
                    registry.terminals.values().cloned().collect::<Vec<_>>()
                };
                for terminal in &terminals {
                    terminal.request_close();
                }
                // Host cancels pending connection attempts too. Never wait for the SDK here.
                workspace.host.shutdown().await;
                let mut failures = Vec::new();
                for terminal in terminals {
                    if let Err(error) = terminal.closed().await {
                        failures.push(format!("{}: {error}", terminal.id()));
                    }
                }
                if let Err(error) = workspace.history_writer.finish().await {
                    failures.push(format!("Command history: {error}"));
                }
                {
                    let mut registry = workspace.registry.lock().unwrap();
                    registry.terminals.clear();
                    registry.order.clear();
                }
                if failures.is_empty() {
                    Ok(())
                } else {
                    Err(io::Error::other(failures.join("; ")))
                }
            })
            .await
    }
}
struct CompletionGuard {
    terminal: TerminalHandle,
}
impl Drop for CompletionGuard {
    fn drop(&mut self) {
        if self.terminal.0.completion.borrow().is_none() {
            self.terminal.request_close();
            if let Some(session) = self.terminal.0.session.get() {
                session.close();
            }
            let error = "终端运行时意外停止".to_string();
            self.terminal
                .0
                .snapshot
                .send_modify(|s| s.phase = Phase::Failed(error.clone()));
            self.terminal.0.completion.send_replace(Some(Err(error)));
        }
    }
}
struct Connection {
    input_gate: InputGate,
    host: Arc<dyn Host>,
    id: String,
    closing: fstty_core::CloseCoordinator,
}
impl Connection {
    async fn close(self: &Arc<Self>) -> io::Result<()> {
        self.input_gate.close();
        let connection = self.clone();
        self.closing
            .close(async move { connection.host.close(&connection.id).await })
            .await
    }
}
// The SDK and application must join the same one-shot host close.
struct Writer(Arc<Connection>);
#[async_trait]
impl TerminalWriter for Writer {
    async fn write(&self, bytes: &[u8]) -> io::Result<()> {
        self.0.host.write(&self.0.id, bytes.to_vec()).await
    }
    async fn resize(&self, size: TerminalSize) -> io::Result<()> {
        self.0.host.resize(&self.0.id, size).await
    }
    async fn close(&self) -> io::Result<()> {
        self.0.close().await
    }
}
async fn wait_for_stop(stopped: &mut watch::Receiver<bool>) {
    loop {
        if *stopped.borrow_and_update() {
            return;
        }
        if stopped.changed().await.is_err() {
            return;
        }
    }
}
async fn sdk_outcome(session: &Session) -> Phase {
    #[cfg(feature = "sdk-next")]
    {
        use slint_term_transport::SessionEnd;
        match session.finished().await {
            SessionEnd::Exited(code) => Phase::Exited(code),
            SessionEnd::ClosedByUser => Phase::Closed,
            SessionEnd::Error(error) => Phase::Failed(error.to_string()),
        }
    }
    #[cfg(not(feature = "sdk-next"))]
    {
        let _ = session;
        Phase::Closed
    }
}
struct RestartGuard(TerminalHandle);
impl Drop for RestartGuard {
    fn drop(&mut self) {
        self.0 .0.restarting.store(false, Ordering::Release);
    }
}
async fn drive(
    handle: TerminalHandle,
    target: Open,
    host: Arc<dyn Host>,
    mut input: mpsc::Receiver<QueuedInput>,
    registry: Arc<Mutex<Registry>>,
    history_writer: Arc<history_writer::Writer>,
) -> io::Result<()> {
    let (sender, mut bytes) = fstty_core::terminal_channel();
    let opened = host.open(target, handle.id(), sender).await?;
    let connection = Arc::new(Connection {
        input_gate: handle.0.input_gate.clone(),
        host: host.clone(),
        id: opened.connection,
        closing: Default::default(),
    });
    if *handle.0.stop.borrow() {
        connection.close().await?;
        handle.0.snapshot.send_modify(|s| s.phase = Phase::Closed);
        return Ok(());
    }
    let mut integration =
        crate::remote_shell::Integration::new(opened.remote.as_ref(), opened.local);
    let (transport, output) = external_channel(Arc::new(Writer(connection.clone())));
    let (session, mut events) = Session::start(transport, TerminalSize::new(100, 30));
    {
        let registry_guard = registry.lock().unwrap();
        {
            let mut terminal = session.terminal.lock().unwrap();
            if let Some(palette) = registry_guard.palette {
                palette.apply(&mut terminal);
            }
            #[cfg(feature = "sdk-next")]
            terminal.set_history_pool(slint_term_core::HistoryPool::shared());
            terminal.detach(slint_term_core::HistoryPool::shared());
            terminal.allow_remote_clipboard(registry_guard.allow_clipboard);
            if let Some(token) = &opened.local_token {
                terminal.integration().set_local_token(token);
            }
        }
        handle.0.session.set(session.clone()).ok();
        if !opened.local {
            if let Some(remote) = &opened.remote {
                handle
                    .0
                    .files
                    .set(FileConnection {
                        target: fstty_core::remote_browser::Target {
                            tab: handle.id(),
                            generation: session.generation,
                            connection: connection.id.clone(),
                        },
                        home: crate::remote_shell::home(&remote.home_path)
                            .unwrap_or_else(|| "/".into()),
                    })
                    .ok();
            }
        }
        handle.0.snapshot.send_modify(|s| {
            s.title = opened.title;
            s.remote_shell = integration.status();
            s.integration_shell = opened.remote.as_ref().and_then(|r| r.shell_name);
            if let Some(remote) = &opened.remote {
                s.directory = crate::remote_shell::home(&remote.home_path);
            }
            s.phase = Phase::Running;
        });
    }
    let activity_handle = handle.clone();
    let relay = tokio::spawn(async move {
        while let Some(message) = bytes.recv().await {
            match message {
                TerminalOutput::Data(bytes) => {
                    activity_handle.0.activity.fetch_add(1, Ordering::AcqRel);
                    if output.data(&bytes).await.is_err() {
                        break;
                    }
                }
                TerminalOutput::Exited(code) => {
                    activity_handle.0.input_gate.close();
                    output.exit(code).await;
                    break;
                }
                TerminalOutput::Error(error) => {
                    activity_handle.0.input_gate.close();
                    output.error(io::Error::other(error)).await;
                    break;
                }
            }
        }
        activity_handle.0.input_gate.close();
    });
    let mut stopped = handle.0.stop.subscribe();
    let mut input_closed = handle.0.input_gate.subscribe();
    let mut integration_tick = tokio::time::interval(std::time::Duration::from_millis(100));
    integration_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let outcome = loop {
        if *stopped.borrow() {
            break Phase::Closed;
        }
        let input_open = !*input_closed.borrow_and_update();
        let hook = if input_open {
            let mut terminal = session.terminal.lock().unwrap();
            integration.poll(&mut terminal, !input.is_empty())
        } else {
            None
        };
        handle.0.snapshot.send_if_modified(|s| {
            let next = integration.status();
            if s.remote_shell == next {
                return false;
            }
            s.remote_shell = next;
            true
        });
        if let Some(bytes) = hook {
            let result = tokio::select! {biased;_ = wait_for_stop(&mut stopped)=>break Phase::Closed,_ = wait_for_stop(&mut input_closed)=>continue,result=session.write(&bytes)=>result};
            if let Err(error) = result {
                integration.write_failed();
                handle.0.snapshot.send_modify(|s| {
                    s.remote_shell = integration.status();
                    s.issue = Some(format!("Shell integration write failed: {error}"));
                });
            }
        }
        tokio::select! {
            _ = integration_tick.tick(), if integration.pending() => {},
            _ = wait_for_stop(&mut stopped) => break Phase::Closed,
            _ = input_closed.changed(), if input_open => {},
            event = events.recv() => match event {
                Some(SessionEvent::Exited(code)) => break Phase::Exited(code),
                Some(SessionEvent::ClosedByUser) => break Phase::Closed,
                Some(SessionEvent::Error(error)) => break Phase::Failed(error.to_string()),
                Some(SessionEvent::ClipboardWrite { generation, view_epoch, text }) => {
                    if registry.lock().unwrap().allow_clipboard { let _ = handle.0.view_events.send(ViewEvent::Clipboard { generation, epoch: view_epoch, text }); }
                },
                Some(SessionEvent::Terminal(event)) => match event {
                    TerminalEvent::Title(title) => handle.0.snapshot.send_modify(|s| s.title = title.chars().filter(|c| !c.is_control()).take(256).collect()),
                    TerminalEvent::Directory(directory) => {
                        if fstty_core::workspace_state::valid_directory(&directory, handle.is_local()) {
                            handle.0.snapshot.send_modify(|s| s.directory = Some(directory));
                        }
                    },
                    TerminalEvent::Command(command) if !opened.local => {
                        let result = tokio::select! { biased; _ = wait_for_stop(&mut stopped) => break Phase::Closed, result = history_writer.submit(command, &handle) => result };
                        if let Err(error) = result { handle.0.snapshot.send_modify(|s| s.issue = Some(error.to_string())); }
                    },
                    TerminalEvent::LocalHistory(event) => handle.0.snapshot.send_modify(|s| {
                        use slint_term_core::fstty::LocalHistory;
                        s.local_history_clear = matches!(event, LocalHistory::ClearBinding);
                        s.local_history_control = false;
                        #[cfg(feature="sdk-next")]
                        if matches!(event,LocalHistory::ClearControlBinding){s.local_history_clear=true;s.local_history_control=true;}
                        if matches!(event, LocalHistory::Unavailable | LocalHistory::WriteFailed) { s.issue = Some("本地历史集成不可用，历史命令将复制到剪贴板".into()); }
                    }),
                    TerminalEvent::HistoryTruncated => handle.0.snapshot.send_modify(|s| s.issue = Some(HISTORY_BUDGET_NOTICE.into())),
                    _ => {},
                },
                None => break sdk_outcome(&session).await,
            },
            queued = input.recv(), if input_open => {
                let Some(queued) = queued else { break Phase::Closed; };
                if *input_closed.borrow() { continue; }
                if !matches!(&queued.input,TerminalInput::Resize(_) | TerminalInput::ConfirmIntegration(_)){integration.user_input();handle.0.snapshot.send_modify(|s|s.remote_shell=integration.status());}
                // Validate at execution time too: a prompt may have become busy while queued.
                let input = match queued.input {
                    TerminalInput::ConfirmIntegration(ticket) => {
                        let hook = if handle.integration_is_current(&ticket) {
                            let mut terminal = session.terminal.lock().unwrap();
                            if terminal.view_epoch() == ticket.epoch && handle.0.activity.load(Ordering::Acquire) == ticket.activity {
                                integration.confirmed(&mut terminal, !input.is_empty())
                            } else { None }
                        } else { None };
                        handle.0.snapshot.send_modify(|s| s.remote_shell = integration.status());
                        let Some(hook) = hook else {
                            if let Some(reply) = queued.reply { let _ = reply.send(Err("终端状态已变化或不支持集成，请回到空闲提示符后重新确认".into())); }
                            continue;
                        };
                        TerminalInput::Write(hook)
                    },
                    TerminalInput::History(command) => {
                        let bytes = if opened.local {
                            {
                                #[cfg(feature="sdk-next")]
                                {slint_term_core::fstty::Integration::local_history_control_input(&command, handle.snapshot().local_history_control)}
                                #[cfg(not(feature="sdk-next"))]
                                {None}
                            }
                        } else { slint_term_core::fstty::Integration::history_input(&command) };
                        let Some(bytes) = bytes else { if let Some(reply)=queued.reply { let _=reply.send(Err("历史命令无法填入当前终端".into())); } continue; };
                        TerminalInput::Write(bytes)
                    }, other => other,
                };
                let operation = async {
                    match input { TerminalInput::Write(bytes) => session.write(&bytes).await, TerminalInput::Resize(size) => session.resize(size).await, TerminalInput::History(_) | TerminalInput::ConfirmIntegration(_) => unreachable!() }
                };
                let result = tokio::select! {
                    biased;
                    _ = wait_for_stop(&mut stopped) => break Phase::Closed,
                    _ = wait_for_stop(&mut input_closed) => continue,
                    result = operation => result,
                };
                if let Some(reply) = queued.reply { let _ = reply.send(result.as_ref().map(|_| ()).map_err(ToString::to_string)); }
                if let Err(error) = result {
                    if *input_closed.borrow() { continue; }
                    #[cfg(feature = "sdk-next")]
                    {
                        // A rejected SDK write can race its final notification. Keep its cause.
                        let _ = error;
                        handle.0.input_gate.close();
                        break sdk_outcome(&session).await;
                    }
                    #[cfg(not(feature = "sdk-next"))]
                    break Phase::Failed(error.to_string());
                }
            },
        }
    };
    handle.0.input_gate.close();
    handle.0.stop.send_replace(true);
    session.close();
    let result = connection.close().await;
    #[cfg(feature = "sdk-next")]
    let result = match session.closed().await {
        Ok(()) => result,
        Err(error) => Err(error),
    };
    relay.abort();
    let _ = relay.await;
    handle.0.snapshot.send_modify(|s| s.phase = outcome.clone());
    result?;
    match outcome {
        Phase::Failed(error) => Err(io::Error::other(error)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
