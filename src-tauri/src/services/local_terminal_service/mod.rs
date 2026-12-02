mod commands;
mod discovery;
#[cfg(all(windows, feature = "native-runtime-probe"))]
mod runtime_probe;

#[cfg(all(windows, feature = "native-runtime-probe"))]
pub(crate) fn configure_git_runtime_probe(root: Option<&std::path::Path>) -> Result<(), String> {
    runtime_probe::configure(root)
}

#[cfg(any(windows, test))]
mod highlighting;
#[cfg(windows)]
mod history;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod pipe;
mod protocol;
mod startup_errors;
#[cfg(windows)]
mod windows;

use super::lightweight_mode_service::{LightweightTerminalBridge, TerminalBridgeEnd};
use crate::models::{
    AppError, LocalSession, LocalShellAvailability, LocalTerminalInfo, SshConnection,
};
use protocol::{Request, Response, Startup};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

pub fn run_host(arguments: &[String]) -> Result<(), String> {
    #[cfg(windows)]
    {
        host::run(arguments)
    }
    #[cfg(not(windows))]
    {
        let _ = arguments;
        Err("本地终端仅支持 Windows".into())
    }
}

struct Pending {
    session_id: String,
    runtime_id: String,
    cancel: CancellationToken,
}
#[derive(Clone)]
struct Entry {
    connection: SshConnection,
    request_id: String,
    runtime_id: String,
    cancel: CancellationToken,
    done: watch::Receiver<Option<Result<(), String>>>,
    input: mpsc::Sender<Request>,
    bridge: LightweightTerminalBridge,
}
struct HostCompletion(watch::Sender<Option<Result<(), String>>>);
impl Drop for HostCompletion {
    fn drop(&mut self) {
        if self.0.borrow().is_none() {
            self.0
                .send_replace(Some(Err("本地终端收尾任务中断".into())));
        }
    }
}
#[derive(Default)]
struct Registry {
    pending: HashMap<String, Pending>,
    entries: HashMap<String, Entry>,
    cancelled: VecDeque<String>,
}
#[derive(Clone, Default)]
pub struct LocalTerminalService {
    registry: Arc<Mutex<Registry>>,
    recorder: Option<commands::Recorder>,
}

struct PendingLease {
    registry: Arc<Mutex<Registry>>,
    request_id: String,
    cancel: CancellationToken,
    committed: bool,
}
impl Drop for PendingLease {
    fn drop(&mut self) {
        self.registry
            .lock()
            .unwrap()
            .pending
            .remove(&self.request_id);
        if !self.committed {
            self.cancel.cancel();
        }
    }
}

impl LocalTerminalService {
    pub fn with_command_history(
        history: Arc<Mutex<crate::services::CommandHistoryService>>,
    ) -> Self {
        Self {
            recorder: Some(commands::Recorder::new(history)),
            ..Self::default()
        }
    }
    pub fn detect(&self) -> Vec<LocalShellAvailability> {
        discovery::detect()
    }
    pub fn contains(&self, id: &str) -> bool {
        self.registry.lock().unwrap().entries.contains_key(id)
    }
    pub fn has_starting(&self) -> bool {
        !self.registry.lock().unwrap().pending.is_empty()
    }
    pub fn connection_ids(&self) -> HashSet<String> {
        self.registry
            .lock()
            .unwrap()
            .entries
            .keys()
            .cloned()
            .collect()
    }
    pub(super) fn bridge(
        &self,
        id: &str,
        session_id: &str,
    ) -> Result<LightweightTerminalBridge, AppError> {
        self.registry
            .lock()
            .unwrap()
            .entries
            .get(id)
            .filter(|entry| entry.connection.session_id == session_id)
            .map(|entry| entry.bridge.clone())
            .ok_or_else(|| AppError::NotFound("本地终端已停止".into()))
    }
    pub fn cancel_start(&self, request_id: &str) {
        let mut registry = self.registry.lock().unwrap();
        // Remember a cancel that raced IPC dispatch, without retaining an
        // unbounded set or cancelling the next attempt in the same tab.
        if !registry.cancelled.iter().any(|id| id == request_id) {
            registry.cancelled.push_back(request_id.into());
            if registry.cancelled.len() > 1024 {
                registry.cancelled.pop_front();
            }
        }
        if let Some(pending) = registry.pending.get(request_id) {
            pending.cancel.cancel();
        }
        for entry in registry
            .entries
            .values()
            .filter(|entry| entry.request_id == request_id)
        {
            entry.cancel.cancel();
        }
    }
    pub fn stop(&self, id: &str) {
        if let Some(entry) = self.registry.lock().unwrap().entries.get(id) {
            entry.cancel.cancel();
        }
    }
    pub async fn stop_and_wait(&self, id: &str) -> Result<(), AppError> {
        let entry = self.registry.lock().unwrap().entries.get(id).cloned();
        if let Some(mut entry) = entry {
            entry.cancel.cancel();
            loop {
                if let Some(result) = entry.done.borrow_and_update().clone() {
                    return result.map_err(AppError::Connection);
                }
                entry
                    .done
                    .changed()
                    .await
                    .map_err(|_| AppError::Connection("本地终端收尾任务中断".into()))?;
            }
        }
        Ok(())
    }
    pub fn stop_session(&self, id: &str) {
        let registry = self.registry.lock().unwrap();
        for entry in registry
            .entries
            .values()
            .filter(|entry| entry.connection.session_id == id)
        {
            entry.cancel.cancel();
        }
        for pending in registry
            .pending
            .values()
            .filter(|entry| entry.session_id == id)
        {
            pending.cancel.cancel();
        }
    }
    pub fn shutdown(&self) {
        let registry = self.registry.lock().unwrap();
        for entry in registry.entries.values() {
            entry.cancel.cancel();
        }
        for pending in registry.pending.values() {
            pending.cancel.cancel();
        }
    }
    pub async fn drain_command_history(&self) {
        if let Some(recorder) = &self.recorder {
            recorder.drain().await;
        }
    }
    pub async fn write(&self, id: &str, data: String) -> Result<(), AppError> {
        self.write_bytes(id, data.into_bytes()).await
    }

    pub async fn write_bytes(&self, id: &str, data: Vec<u8>) -> Result<(), AppError> {
        if data.len() > protocol::MAX_INPUT {
            return Err(AppError::Validation("本地终端输入过大".into()));
        }
        self.send(id, Request::Input { data }).await
    }
    pub async fn resize(&self, id: &str, columns: u32, rows: u32) -> Result<(), AppError> {
        if !protocol::dimensions(columns, rows) {
            return Err(AppError::Validation("终端尺寸无效".into()));
        }
        self.send(id, Request::Resize { columns, rows }).await
    }
    async fn send(&self, id: &str, message: Request) -> Result<(), AppError> {
        let entry = self
            .registry
            .lock()
            .unwrap()
            .entries
            .get(id)
            .cloned()
            .ok_or_else(|| AppError::NotFound("本地终端已停止".into()))?;
        tokio::select! {
            biased;
            _ = entry.cancel.cancelled() => Err(AppError::Connection("本地终端已停止".into())),
            result = entry.input.send(message) => result.map_err(|_| AppError::Connection("本地终端已停止".into())),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        &self,
        session: LocalSession,
        runtime_id: String,
        request_id: String,
        columns: u32,
        rows: u32,
        elevated: Option<bool>,
        channel: impl Into<crate::terminal_events::TerminalEvents>,
        highlight_enabled: bool,
    ) -> Result<SshConnection, AppError> {
        if uuid::Uuid::parse_str(&runtime_id).is_err()
            || uuid::Uuid::parse_str(&request_id).is_err()
            || !protocol::dimensions(columns, rows)
        {
            return Err(AppError::Validation("本地终端启动参数无效".into()));
        }
        discovery::resolve(session.shell).map_err(AppError::Connection)?;
        let directory = if session.starting_directory.is_empty() {
            std::env::var_os("USERPROFILE")
                .map(std::path::PathBuf::from)
                .ok_or_else(|| AppError::Connection(startup_errors::HOME_DIRECTORY.into()))?
        } else {
            std::path::PathBuf::from(&session.starting_directory)
        };
        if !directory.is_absolute() || !directory.is_dir() {
            return Err(AppError::Validation(startup_errors::DIRECTORY.into()));
        }
        let startup = Startup {
            session_id: Some(session.id.clone()),
            history_token: Some(request_id.clone()),
            command_token: Some(request_id.clone()),
            shell: session.shell,
            directory: directory.to_string_lossy().into(),
            columns,
            rows,
            elevated: elevated.unwrap_or(session.run_as_admin),
            highlight_token: (highlight_enabled
                && session.shell != crate::models::LocalShell::GitBash)
                .then(|| request_id.clone()),
        };
        let cancel = CancellationToken::new();
        {
            let mut registry = self.registry.lock().unwrap();
            if registry.cancelled.contains(&request_id) {
                return Err(AppError::Connection("本地终端启动已取消".into()));
            }
            if registry.pending.contains_key(&request_id)
                || registry
                    .pending
                    .values()
                    .any(|entry| entry.runtime_id == runtime_id)
                || registry
                    .entries
                    .values()
                    .any(|entry| entry.runtime_id == runtime_id)
            {
                return Err(AppError::Busy("该标签已有本地终端".into()));
            }
            registry.pending.insert(
                request_id.clone(),
                Pending {
                    session_id: session.id.clone(),
                    runtime_id: runtime_id.clone(),
                    cancel: cancel.clone(),
                },
            );
        }
        let mut lease = PendingLease {
            registry: self.registry.clone(),
            request_id: request_id.clone(),
            cancel: cancel.clone(),
            committed: false,
        };
        let result = self
            .start_host(
                session.id,
                runtime_id,
                &request_id,
                startup,
                channel.into(),
                cancel,
            )
            .await;
        lease.committed = result.is_ok();
        result
    }

    #[cfg(windows)]
    async fn start_host(
        &self,
        session_id: String,
        runtime_id: String,
        request_id: &str,
        startup: Startup,
        channel: crate::terminal_events::TerminalEvents,
        cancel: CancellationToken,
    ) -> Result<SshConnection, AppError> {
        let mut pipe = windows::listener(request_id)
            .map_err(|e| AppError::Connection(startup_errors::report(e)))?;
        let nonce = request_id.to_owned();
        let elevated = startup.elevated;
        // ShellExecuteEx may remain in UAC. Dropping the await never abandons a
        // late process: the task result owns a kill-on-drop process guard.
        let launch = tokio::task::spawn_blocking(move || {
            windows::launch(&nonce, elevated).map(windows::ChildProcess)
        });
        let child = tokio::select! {
            _ = cancel.cancelled() => return Err(AppError::Connection("本地终端启动已取消".into())),
            result = launch => result
                .map_err(|e| AppError::Internal(startup_errors::report(startup_errors::failure("launch-task", e))))?
                .map_err(|e| AppError::Connection(startup_errors::report(e)))?,
        };
        let handshake = async {
            pipe.connect()
                .await
                .map_err(|e| startup_errors::failure("pipe-connect", e))?;
            windows::verify_client(&pipe, &child.0)?;
            match protocol::receive::<Response>(&mut pipe)
                .await
                .map_err(|e| startup_errors::failure("handshake-read", e))?
            {
                Response::Hello { nonce } if nonce == request_id => {}
                _ => {
                    return Err(startup_errors::security(
                        "handshake",
                        "unexpected response or nonce mismatch",
                    ))
                }
            }
            let directory = startup.directory.clone();
            let shell = startup.shell;
            protocol::send(&mut pipe, &Request::Start(startup))
                .await
                .map_err(|e| startup_errors::failure("startup-write", e))?;
            match protocol::receive::<Response>(&mut pipe)
                .await
                .map_err(|e| startup_errors::failure("startup-read", e))?
            {
                Response::Ready {
                    elevated: actual,
                    label,
                    highlight,
                    history,
                    commands,
                } if actual == elevated => {
                    Ok((directory, shell, label, highlight, history, commands))
                }
                Response::Error { message } => Err(message),
                _ => Err(startup_errors::security(
                    "startup-response",
                    "unexpected response or actual rights mismatch",
                )),
            }
        };
        let (directory, shell, label, highlight, history, commands) = tokio::select! {
            _ = cancel.cancelled() => return Err(AppError::Connection("本地终端启动已取消".into())),
            result = tokio::time::timeout(Duration::from_secs(30), handshake) => result
                .map_err(|e| AppError::Connection(startup_errors::report(startup_errors::diagnostic(startup_errors::TIMEOUT, "handshake-timeout", e))))?
                .map_err(|e| AppError::Connection(startup_errors::report(e)))?,
        };
        let connection = SshConnection {
            connection_id: uuid::Uuid::new_v4().to_string(),
            session_id,
            home_path: directory,
            sftp_available: false,
            shell_name: None,
            local: Some(LocalTerminalInfo {
                shell,
                label,
                elevated,
                highlight,
                history,
                commands: commands.clone(),
            }),
        };
        let bridge = LightweightTerminalBridge::new(connection.connection_id.clone(), channel);
        let (completion, done) = watch::channel(None);
        let (input, mut messages) = mpsc::channel(16);
        {
            let mut registry = self.registry.lock().unwrap();
            if cancel.is_cancelled() {
                return Err(AppError::Connection("本地终端启动已取消".into()));
            }
            registry.entries.insert(
                connection.connection_id.clone(),
                Entry {
                    connection: connection.clone(),
                    request_id: request_id.into(),
                    runtime_id,
                    cancel: cancel.clone(),
                    done: done.clone(),
                    input,
                    bridge: bridge.clone(),
                },
            );
        }
        let service = self.clone();
        let id = connection.connection_id.clone();
        let recorder = self.recorder.clone();
        let command_token = commands.map(|v| v.token);
        tokio::spawn(async move {
            let completion = HostCompletion(completion);
            let (mut reader, mut writer) = tokio::io::split(pipe);
            let write = async {
                while let Some(message) = messages.recv().await {
                    protocol::send(&mut writer, &message).await?;
                }
                Ok::<(), std::io::Error>(())
            };
            let read = async {
                let mut last_sequence = 0;
                let warned = Arc::new(std::sync::atomic::AtomicBool::new(false));
                loop {
                    match protocol::receive::<Response>(&mut reader)
                        .await
                        .map_err(|e| e.to_string())?
                    {
                        Response::Data { data } => {
                            bridge
                                .emit_data(&data)
                                .await
                                .map_err(|_| "终端界面已关闭".to_owned())?;
                        }
                        Response::Command { sequence, command } => {
                            if sequence <= last_sequence || !commands::valid_command(&command) {
                                continue;
                            }
                            last_sequence = sequence;
                            if let (Some(recorder), Some(token)) = (&recorder, &command_token) {
                                let warning =
                                    format!("\x1b]777;fstty-global:{token}:write-failed\x07")
                                        .into_bytes();
                                let bridge = bridge.clone();
                                let warned = warned.clone();
                                let runtime = tokio::runtime::Handle::current();
                                recorder.record(command, move || {
                                    if !warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
                                        runtime.spawn(async move {
                                            let _ = bridge.emit_data(&warning).await;
                                        });
                                    }
                                });
                            }
                        }
                        Response::Exit { code } => return Ok(code),
                        Response::Error { message } => return Err(startup_errors::report(message)),
                        _ => return Err("本地终端返回了无效消息".into()),
                    }
                }
            };
            let end = tokio::select! {
                _ = cancel.cancelled() => TerminalBridgeEnd::Disconnected { exit_code: None, message: "本地终端已停止".into() },
                result = read => match result { Ok(code) => TerminalBridgeEnd::Disconnected { exit_code: code, message: "本地终端已退出".into() }, Err(message) => TerminalBridgeEnd::Error(message) },
                _ = write => TerminalBridgeEnd::Error("本地终端输入通道已关闭".into()),
            };
            // Close the transport rather than append Stop after a cancelled,
            // possibly partial frame. EOF lets the host drain ConPTY and drop
            // its resource leases. A bounded process wait retains the job-kill
            // fallback for blocked input, output, or a stalled host.
            drop((reader, writer));
            let stopped = tokio::task::spawn_blocking(move || child.stop_and_wait()).await;
            let result = match stopped {
                Ok(result) => result,
                Err(error) => Err(error.to_string()),
            };
            let end = match &result {
                Ok(()) => end,
                Err(message) => TerminalBridgeEnd::Error(message.clone()),
            };
            completion.0.send_replace(Some(result));
            service.registry.lock().unwrap().entries.remove(&id);
            let _ = bridge.emit_end(end).await;
        });
        Ok(connection)
    }
    #[cfg(not(windows))]
    async fn start_host(
        &self,
        _: String,
        _: String,
        _: &str,
        _: Startup,
        _: crate::terminal_events::TerminalEvents,
        _: CancellationToken,
    ) -> Result<SshConnection, AppError> {
        Err(AppError::Connection("本地终端仅支持 Windows".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_start_releases_reservation_and_cancels_late_host() {
        let service = LocalTerminalService::default();
        let cancelled = CancellationToken::new();
        service.registry.lock().unwrap().pending.insert(
            "attempt".into(),
            Pending {
                session_id: "session".into(),
                runtime_id: "tab".into(),
                cancel: cancelled.clone(),
            },
        );
        let lease = PendingLease {
            registry: service.registry.clone(),
            request_id: "attempt".into(),
            cancel: cancelled.clone(),
            committed: false,
        };
        assert!(service.has_starting());
        drop(lease);
        assert!(!service.has_starting());
        assert!(cancelled.is_cancelled());
    }

    #[test]
    fn successful_start_keeps_its_running_host() {
        let cancelled = CancellationToken::new();
        drop(PendingLease {
            registry: Default::default(),
            request_id: "attempt".into(),
            cancel: cancelled.clone(),
            committed: true,
        });
        assert!(!cancelled.is_cancelled());
    }

    #[tokio::test]
    async fn stopped_host_rejects_ready_input_and_wakes_a_blocked_sender() {
        let service = LocalTerminalService::default();
        let (input, mut messages) = mpsc::channel(1);
        let (_done, done) = watch::channel(None);
        let (events, _output) = fstty_core::terminal_channel();
        service.registry.lock().unwrap().entries.insert(
            "connection".into(),
            Entry {
                connection: SshConnection {
                    connection_id: "connection".into(),
                    session_id: "session".into(),
                    home_path: "".into(),
                    sftp_available: false,
                    shell_name: None,
                    local: None,
                },
                request_id: "attempt".into(),
                runtime_id: "tab".into(),
                cancel: CancellationToken::new(),
                done,
                input,
                bridge: LightweightTerminalBridge::new("connection".into(), events),
            },
        );
        let accepted = vec![0, 255, 27];
        service
            .write_bytes("connection", accepted.clone())
            .await
            .unwrap();
        let waiting = service.write_bytes("connection", vec![1]);
        tokio::pin!(waiting);
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(waiting.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        service.stop("connection");
        assert!(waiting.await.is_err());
        assert!(matches!(messages.recv().await, Some(Request::Input {data}) if data == accepted));
        // Both select branches are ready. Cancellation must always win.
        for index in 0..128 {
            let result = if index % 2 == 0 {
                service.write_bytes("connection", vec![2]).await
            } else {
                service.resize("connection", 80, 24).await
            };
            assert!(
                result.is_err(),
                "a stopped connection accepted input {index}"
            );
            assert!(matches!(
                messages.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
        }
    }

    #[test]
    fn cancellation_is_attempt_scoped_and_bounded() {
        let service = LocalTerminalService::default();
        service.cancel_start("attempt-1");
        let registry = service.registry.lock().unwrap();
        assert!(registry.cancelled.contains(&"attempt-1".into()));
        assert!(!registry.cancelled.contains(&"attempt-2".into()));
        drop(registry);
        for index in 0..2048 {
            service.cancel_start(&index.to_string());
        }
        assert_eq!(service.registry.lock().unwrap().cancelled.len(), 1024);
    }
}
