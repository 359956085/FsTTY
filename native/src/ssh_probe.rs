//! Explicit real SSH/Broker acceptance, isolated local data and read-only remote shell work.
//! No credentials, target overrides, trust bypass, remote file creation, or MCP fallback.
use crate::{
    appearance, catalogue,
    runtime::{Host, Open, Opened, Phase, TerminalHandle, TerminalInput, Workspace},
    NativeHost, NativeWindow, TabView, WindowChecks,
};
use fstty_core::{remote_shell::Status, shortcuts::Controller};
use slint::Model;
use std::{
    cell::RefCell,
    io,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};
// This adapter belongs to the acceptance harness, not the product Host or SDK.
// Validate real metadata before Workspace can create a parser or inject a hook.
pub(super) struct CheckedShellHost {
    pub host: Arc<dyn Host>,
    pub session: String,
    pub expected: fstty_core::models::ShellName,
}
#[slint_term_transport::async_trait]
impl Host for CheckedShellHost {
    async fn open(
        &self,
        target: Open,
        runtime: uuid::Uuid,
        output: fstty_core::TerminalOutputSender,
    ) -> io::Result<Opened> {
        if !matches!(&target, Open::Ssh(id) if id == &self.session) {
            return Err(io::Error::other("SSH acceptance target changed"));
        }
        let opened = self.host.open(target, runtime, output).await?;
        let detected = opened.remote.as_ref().and_then(|r| r.shell_name);
        if !opened.local && detected == Some(self.expected) {
            return Ok(opened);
        }
        let message = format!(
            "SSH acceptance expected {:?}, detected {detected:?}; no Shell override",
            self.expected
        );
        let cleanup = self.host.close(&opened.connection).await;
        Err(io::Error::other(match cleanup {
            Ok(()) => message,
            Err(error) => format!("{message}; cleanup failed: {error}"),
        }))
    }
    async fn write(&self, connection: &str, data: Vec<u8>) -> io::Result<()> {
        self.host.write(connection, data).await
    }
    async fn resize(
        &self,
        connection: &str,
        size: slint_term_core::TerminalSize,
    ) -> io::Result<()> {
        self.host.resize(connection, size).await
    }
    async fn close(&self, connection: &str) -> io::Result<()> {
        self.host.close(connection).await
    }
    async fn shutdown(&self) {
        self.host.shutdown().await;
    }
    async fn record_command(&self, command: String) -> io::Result<()> {
        self.host.record_command(command).await
    }
    fn report_terminal_error(&self, terminal: uuid::Uuid, message: &str) {
        self.host.report_terminal_error(terminal, message);
    }
}
// Fixture-only confirmation driver. Rejection requires a fresh dialog, never replay.
#[derive(Default)]
pub(super) struct Confirmation {
    attempts: u8,
    rejections: u8,
    pending: bool,
}
#[derive(Debug, PartialEq, Eq)]
enum ConfirmationAction {
    Wait,
    Request,
    Ready,
}
impl Confirmation {
    fn next(&mut self, status: Status, issue: Option<&str>) -> io::Result<ConfirmationAction> {
        if matches!(status, Status::Managed | Status::Native) {
            return Ok(ConfirmationAction::Ready);
        }
        if status == Status::Installing {
            return Ok(ConfirmationAction::Wait);
        }
        check(
            status.can_confirm(),
            "SSH integration cannot be confirmed or installation failed",
        )?;
        if self.pending {
            let Some(message) = issue
                .filter(|m| m.starts_with("Shell integration:") || m.starts_with("Shell 集成："))
            else {
                return Ok(ConfirmationAction::Wait);
            };
            check(
                message.contains("终端状态已变化") || message.contains("terminal state changed"),
                &format!("SSH confirmation failed; no retry: {message}"),
            )?;
            self.pending = false;
            self.rejections += 1;
            eprintln!(
                "SSH confirmation rejected; fresh ticket required (rejections={})",
                self.rejections
            );
        }
        check(
            self.attempts < 3,
            "SSH confirmation rejected three times; no further attempts",
        )?;
        Ok(ConfirmationAction::Request)
    }
    fn sent(&mut self) {
        self.attempts += 1;
        self.pending = true;
    }
    pub(super) fn attempts(&self) -> u8 {
        self.attempts
    }
    pub(super) fn rejections(&self) -> u8 {
        self.rejections
    }
    pub(super) fn poll(
        &mut self,
        ui: &NativeWindow,
        terminal: &TerminalHandle,
    ) -> io::Result<bool> {
        let snapshot = terminal.snapshot();
        match self.next(snapshot.remote_shell, snapshot.issue.as_deref())? {
            ConfirmationAction::Ready => Ok(true),
            ConfirmationAction::Wait => Ok(false),
            ConfirmationAction::Request => {
                if !ui.get_shell_integration_enabled() {
                    return Ok(false);
                }
                ui.invoke_shell_integration_open();
                if !ui.get_shell_confirm_open() {
                    return Ok(false);
                }
                self.sent();
                ui.invoke_shell_integration_confirm(true);
                eprintln!("SSH confirmation requested (attempt={})", self.attempts);
                Ok(false)
            }
        }
    }
}
struct State {
    step: u8,
    delay: u8,
    done: bool,
    prepared: bool,
    confirmation: Confirmation,
    error: Option<String>,
    offset: usize,
    selection: String,
    top: String,
    records: Vec<String>,
}
#[derive(Clone)]
pub struct Probe {
    state: Rc<RefCell<State>>,
    terminal: TerminalHandle,
    other: uuid::Uuid,
    nonce: String,
    executor: tokio::runtime::Handle,
    completion: Arc<Mutex<Option<Result<(), String>>>>,
    started: std::time::Instant,
}
fn check(ok: bool, why: &str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(why))
    }
}
pub(super) fn visible_line(t: &TerminalHandle, want: &str) -> bool {
    t.screen().is_some_and(|screen| {
        let screen = screen.lock().unwrap();
        (0..usize::from(screen.size().rows())).any(|r| {
            screen
                .row(r)
                .into_iter()
                .map(|c| c.text)
                .collect::<String>()
                .trim()
                == want
        })
    })
}
pub(super) fn top(t: &TerminalHandle) -> String {
    t.screen()
        .unwrap()
        .lock()
        .unwrap()
        .row(0)
        .into_iter()
        .map(|c| c.text)
        .collect()
}
impl Probe {
    fn send(&self, phase: &str, prefix: &str) {
        *self.completion.lock().unwrap() = None;
        let marker = format!("FSTTY_SSH_{}_{}", self.nonce, phase);
        // Split literals: echoed input can never satisfy the exact emitted-line oracle.
        let suffix = marker.strip_prefix("FSTTY_").unwrap();
        let command = format!("{prefix} && printf '%s%s\\n' 'FSTTY_' '{suffix}'\r");
        let terminal = self.terminal.clone();
        let background = phase == "BACKGROUND";
        let completion = self.completion.clone();
        self.executor.spawn(async move {
            let result = async {
                terminal
                    .input(TerminalInput::Write(command.into_bytes()))
                    .await?;
                tokio::time::timeout(Duration::from_secs(20), async {
                    // Background output must not move the user's anchored viewport.
                    // The detected Shell reports cwd from its authenticated prompt hook.
                    while if background {
                        terminal.snapshot().directory.as_deref() != Some("/tmp")
                    } else {
                        !visible_line(&terminal, &marker)
                    } {
                        check(
                            terminal.snapshot().phase == Phase::Running,
                            "SSH transport stopped while waiting for command output",
                        )?;
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Ok::<_, io::Error>(())
                })
                .await
                .map_err(io::Error::other)??;
                Ok::<_, io::Error>(())
            }
            .await;
            *completion.lock().unwrap() = Some(result.map_err(|e| e.to_string()));
        });
    }
    fn completed(&self) -> io::Result<bool> {
        match self.completion.lock().unwrap().as_ref() {
            None => Ok(false),
            Some(Ok(())) => Ok(true),
            Some(Err(e)) => Err(io::Error::other(e.clone())),
        }
    }
    fn record(&self, name: &str, tabs: &Rc<RefCell<Vec<TabView>>>) -> io::Result<()> {
        let screen = self.terminal.screen().unwrap();
        let screen = screen.lock().unwrap();
        let tabs = tabs.borrow();
        let view = tabs
            .iter()
            .find(|v| v.terminal.same_instance(&self.terminal))
            .and_then(|v| v.binding.as_ref())
            .ok_or_else(|| io::Error::other("SSH view missing"))?
            .borrow();
        let cache = view.render_cache_stats();
        if name == "detached" {
            check(
                view.model().row_count() == 0 && cache == slint_term::CacheStats::default(),
                "detached SSH view retained images or glyph caches",
            )?;
        }
        let output = self
            .terminal
            .output_stats()
            .ok_or_else(|| io::Error::other("SSH output counters missing"))?;
        self.state.borrow_mut().records.push(format!(
            "{name}\t{:?}\t{:?}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.terminal.snapshot().phase,
            self.terminal.snapshot().remote_shell,
            screen.history_lines(),
            screen.offset(),
            view.model().row_count(),
            cache.shaped_payload_bytes,
            cache.raster_payload_bytes,
            output.queued_bytes,
            output.peak_queued_bytes,
            output.accepted_bytes
        ));
        Ok(())
    }
    pub fn tick(&self, ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>) {
        let delay = self.state.borrow().delay;
        if delay > 0 {
            self.state.borrow_mut().delay -= 1;
            return;
        }
        let result = if self.started.elapsed() > Duration::from_secs(70) {
            Err(io::Error::other(format!(
                "SSH acceptance timed out at step {}, integration={:?}, active_tab={}, issue={:?}",
                self.state.borrow().step,
                self.terminal.snapshot().remote_shell,
                ui.get_active_tab(),
                self.terminal.snapshot().issue
            )))
        } else {
            self.advance(ui, tabs)
        };
        if let Err(error) = result {
            self.state.borrow_mut().error = Some(error.to_string());
            crate::workspace_probe::capture(ui, "ssh-failure");
            let _ = slint::quit_event_loop();
        }
    }
    fn advance(&self, ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>) -> io::Result<()> {
        check(
            self.terminal.snapshot().phase == Phase::Running,
            "real SSH is no longer running",
        )?;
        let step = self.state.borrow().step;
        match step {
            0 => {
                let index = tabs
                    .borrow()
                    .iter()
                    .position(|v| v.terminal.same_instance(&self.terminal));
                if index.is_none_or(|i| ui.get_active_tab() != i as i32) {
                    ui.invoke_select_tab(self.terminal.id().to_string().into());
                    self.state.borrow_mut().delay = 8;
                    return Ok(());
                }
                if !self.completed()? {
                    return Ok(());
                }
                if !self.state.borrow().prepared {
                    let mut s = self.state.borrow_mut();
                    s.prepared = true;
                    s.delay = 8;
                    return Ok(());
                }
                let ready = self
                    .state
                    .borrow_mut()
                    .confirmation
                    .poll(ui, &self.terminal)?;
                if ready {
                    self.state.borrow_mut().step = 1;
                }
            }
            1 => {
                if !matches!(
                    self.terminal.snapshot().remote_shell,
                    Status::Managed | Status::Native
                ) {
                    return Ok(());
                }
                let prefix=format!("test \"$$\" = \"$FSTTY_M2_PID\" && printf 'FSTTY_SSH_{}_ACTIVE_%03d 中文\\n' {{1..120}}",self.nonce);
                self.send("ACTIVE", &prefix);
                self.state.borrow_mut().step = 2;
            }
            2 => {
                if !self.completed()? {
                    return Ok(());
                }
                self.record("active", tabs)?;
                if !crate::workspace_probe::capture(ui, "ssh-active") {
                    return Ok(());
                }
                let screen = self.terminal.screen().unwrap();
                let mut screen = screen.lock().unwrap();
                screen.scroll(5);
                screen.select((0, 0), (10, 1));
                let offset = screen.offset();
                let selection = screen.selection().unwrap_or_default();
                drop(screen);
                let mut s = self.state.borrow_mut();
                s.offset = offset;
                s.selection = selection;
                s.top = top(&self.terminal);
                s.step = 3;
                s.delay = 8;
                drop(s);
                ui.invoke_select_tab(self.other.to_string().into());
            }
            3 => {
                self.record("detached", tabs)?;
                ui.invoke_select_tab(self.terminal.id().to_string().into());
                let mut s = self.state.borrow_mut();
                s.step = 4;
                s.delay = 8;
            }
            4 => {
                let screen = self.terminal.screen().unwrap();
                let screen = screen.lock().unwrap();
                let s = self.state.borrow();
                check(
                    screen.offset() == s.offset
                        && screen.selection().as_deref() == Some(s.selection.as_str()),
                    "idle SSH rebind changed scroll or selection",
                )?;
                drop(screen);
                check(
                    top(&self.terminal) == s.top,
                    "idle SSH rebind changed viewport",
                )?;
                drop(s);
                self.record("rebound", tabs)?;
                if !crate::workspace_probe::capture(ui, "ssh-rebound") {
                    return Ok(());
                }
                check(
                    self.terminal.snapshot().directory.as_deref() != Some("/tmp"),
                    "background cwd oracle already satisfied before the command",
                )?;
                ui.invoke_select_tab(self.other.to_string().into());
                let prefix=format!("test \"$$\" = \"$FSTTY_M2_PID\" && cd /tmp && printf 'FSTTY_SSH_{}_BACKGROUND_%03d 中文\\n' {{1..120}}",self.nonce);
                self.send("BACKGROUND", &prefix);
                let mut s = self.state.borrow_mut();
                s.step = 5;
                s.delay = 8;
            }
            5 => {
                if !self.completed()? {
                    return Ok(());
                }
                if self.terminal.snapshot().directory.as_deref() != Some("/tmp") {
                    return Ok(());
                }
                self.record("detached-output", tabs)?;
                self.terminal
                    .screen()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .scroll_bottom();
                ui.invoke_select_tab(self.terminal.id().to_string().into());
                let mut s = self.state.borrow_mut();
                s.step = 6;
                s.delay = 8;
            }
            6 => {
                check(
                    visible_line(
                        &self.terminal,
                        &format!("FSTTY_SSH_{}_BACKGROUND", self.nonce),
                    ),
                    "background command did not emit its exact output marker",
                )?;
                self.record("background-return", tabs)?;
                if !crate::workspace_probe::capture(ui, "ssh-background-return") {
                    return Ok(());
                }
                self.state.borrow_mut().done = true;
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
        Ok(())
    }
}
pub(super) fn data_directory() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let args = std::env::args().collect::<Vec<_>>();
    let path = args
        .windows(2)
        .find(|a| a[0] == "--data-dir")
        .map(|a| PathBuf::from(&a[1]))
        .ok_or("isolated --data-dir required")?;
    check(
        path.is_absolute(),
        "SSH acceptance data must be absolute and isolated",
    )?;
    Ok(path)
}
pub(super) fn open_shell(
    executor: &tokio::runtime::Runtime,
    store: &NativeHost,
) -> Result<(Workspace, TerminalHandle), Box<dyn std::error::Error>> {
    let id = std::env::var("FSTTY_NATIVE_SSH_SESSION_ID").map_err(|_| {
        "FSTTY_NATIVE_SSH_SESSION_ID must explicitly select an existing approved session"
    })?;
    uuid::Uuid::parse_str(&id)?;
    // An expectation, never a replacement for server-side detection or login Shell.
    let expected = match std::env::var("FSTTY_NATIVE_SSH_SHELL") {
        Ok(value) => match value.as_str() {
            "bash" => fstty_core::models::ShellName::Bash,
            "zsh" => fstty_core::models::ShellName::Zsh,
            _ => return Err("FSTTY_NATIVE_SSH_SHELL must be bash or zsh".into()),
        },
        Err(std::env::VarError::NotPresent) => fstty_core::models::ShellName::Bash,
        Err(error) => return Err(error.into()),
    };
    // Normal service metadata import into the isolated store; never copy secret material.
    let groups = executor.block_on(store.sessions())?;
    let found = groups
        .iter()
        .flat_map(|g| &g.sessions)
        .any(|s| matches!(s,fstty_backend::native::WorkspaceSession::Ssh(s) if s.id==id));
    check(
        found,
        "selected session was not returned by the real Broker",
    )?;
    let host = CheckedShellHost {
        host: Arc::new(store.clone()),
        session: id.clone(),
        expected,
    };
    let app = Workspace::new(Arc::new(host), executor.handle().clone(), false);
    let terminal = app.start(Open::Ssh(id))?;
    if let Err(error) = executor.block_on(crate::wait_running(&terminal)) {
        let _ = executor.block_on(app.shutdown());
        return Err(error.into());
    }
    Ok((app, terminal))
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    store: &NativeHost,
    appearance: appearance::Runtime,
    shortcuts: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let data = data_directory()?;
    let (app, terminal) = open_shell(executor, store)?;
    let setup = (|| {
        let other = uuid::Uuid::new_v4();
        app.restore(
            other,
            Open::Ssh("never-open".into()),
            "Dormant".into(),
            None,
        )?;
        let choices =
            catalogue::Runtime::new(store, vec![], executor.handle().clone(), app.clone(), None)?;
        Ok::<_, Box<dyn std::error::Error>>((other, choices))
    })();
    let (other, choices) = match setup {
        Ok(value) => value,
        Err(error) => {
            let _ = executor.block_on(app.shutdown());
            return Err(error);
        }
    };
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    let probe = Probe {
        state: Rc::new(RefCell::new(State {
            step: 0,
            delay: 8,
            done: false,
            prepared: false,
            confirmation: Confirmation::default(),
            error: None,
            offset: 0,
            selection: String::new(),
            top: String::new(),
            records: vec![],
        })),
        terminal: terminal.clone(),
        other,
        nonce: uuid::Uuid::new_v4().simple().to_string(),
        executor: executor.handle().clone(),
        completion: Default::default(),
        started: std::time::Instant::now(),
    };
    probe.send("PREPARED", "HISTFILE=/dev/null; FSTTY_M2_PID=$$");
    let state = probe.state.clone();
    let nonce = probe.nonce.clone();
    let window = crate::show_window(
        app.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            ssh: Some(probe),
            duration: Some(Duration::from_secs(80)),
            ..Default::default()
        },
    );
    executor.block_on(choices.desktop.shutdown());
    executor.block_on(choices.history.management.shutdown());
    let window_save = executor.block_on(choices.window.shutdown());
    let layout_save = executor.block_on(choices.layout.shutdown());
    let session_save = executor.block_on(choices.sessions.shutdown());
    let prefs_save = executor.block_on(choices.prefs.shutdown());
    let cleanup = executor.block_on(app.shutdown());
    let mut record=String::from("phase\ttransport\tintegration\thistory_rows\tscroll_offset\trow_images\tshape_bytes\traster_bytes\tqueued_bytes\tpeak_queued_bytes\taccepted_bytes\n");
    record.push_str(&state.borrow().records.join("\n"));
    record.push('\n');
    std::fs::write(data.join("ssh-acceptance.tsv"), record)?;
    window?;
    cleanup?;
    window_save?;
    layout_save?;
    session_save?;
    prefs_save?;
    if let Some(error) = &state.borrow().error {
        return Err(error.clone().into());
    }
    check(
        state.borrow().done,
        "real SSH window acceptance did not finish",
    )?;
    check(
        terminal.generation() == generation && Arc::ptr_eq(&screen, &terminal.screen().unwrap()),
        "SSH session/screen/generation changed",
    )?;
    let history = executor.block_on(store.list_command_history(nonce, None))?;
    let commands = history
        .entries
        .iter()
        .filter(|e| e.command.contains("ACTIVE_") || e.command.contains("BACKGROUND_"))
        .count();
    check(
        commands == 2,
        "expected exactly two managed SSH command-history records",
    )?;
    eprintln!(
        "SSH confirmation totals: attempts={}, rejections={}",
        state.borrow().confirmation.attempts(),
        state.borrow().confirmation.rejections()
    );
    println!("Real approved SSH/Broker -> NativeHost -> Workspace -> external SDK channel -> Slint view: {:?} detected/confirmed, 120 active + 120 detached Unicode rows, same server shell PID, directory /tmp, exact idle viewport/selection, detached image/cache release, same SDK session/screen/generation, two isolated SQLite history rows, awaited close. No target/trust/credential overrides, remote files, physical input, UAC or DPI acceptance.", terminal.snapshot().integration_shell);
    Ok(())
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;
    #[test]
    fn pending_confirmation_does_not_flood_or_reinstall() {
        let mut s = Confirmation::default();
        assert_eq!(
            s.next(Status::UserInput, None).unwrap(),
            ConfirmationAction::Request
        );
        s.sent();
        for _ in 0..32 {
            assert_eq!(
                s.next(Status::UserInput, None).unwrap(),
                ConfirmationAction::Wait
            );
        }
        assert_eq!(
            s.next(Status::Installing, None).unwrap(),
            ConfirmationAction::Wait
        );
        assert_eq!(
            s.next(Status::Managed, None).unwrap(),
            ConfirmationAction::Ready
        );
        assert_eq!(s.attempts(), 1);
    }
    #[test]
    fn only_reported_stale_confirmation_requests_a_fresh_dialog() {
        for message in [
            "Shell integration: terminal state changed; return to an idle prompt and confirm again",
            "Shell 集成：终端状态已变化，请回到空闲提示符后重新确认",
            "Shell integration: 终端状态已变化或不支持集成，请回到空闲提示符后重新确认",
        ] {
            let mut s = Confirmation::default();
            s.sent();
            assert_eq!(
                s.next(Status::UserInput, Some(message)).unwrap(),
                ConfirmationAction::Request
            );
            s.sent();
            assert_eq!(
                s.next(Status::UserInput, None).unwrap(),
                ConfirmationAction::Wait
            );
            assert_eq!(
                s.next(Status::Managed, None).unwrap(),
                ConfirmationAction::Ready
            );
            assert_eq!((s.attempts(), s.rejections()), (2, 1));
        }
    }
    #[test]
    fn repeated_rejection_has_a_total_attempt_bound() {
        let mut s = Confirmation::default();
        for n in 1..=3 {
            s.sent();
            let next = s.next(
                Status::UserInput,
                Some("Shell integration: terminal state changed"),
            );
            if n < 3 {
                assert_eq!(next.unwrap(), ConfirmationAction::Request);
            } else {
                assert!(next.is_err());
            }
        }
        assert_eq!((s.attempts(), s.rejections()), (3, 3));
    }
    #[test]
    fn installation_and_other_failures_never_request_a_retry() {
        for status in [
            Status::AckTimedOut,
            Status::WriteFailed,
            Status::Unsupported,
        ] {
            let mut s = Confirmation::default();
            s.sent();
            assert!(s.next(status, None).is_err());
        }
        let mut s = Confirmation::default();
        s.sent();
        assert!(s
            .next(
                Status::UserInput,
                Some("Shell integration: input queue full")
            )
            .is_err());
        assert_eq!(s.attempts(), 1);
    }
}
