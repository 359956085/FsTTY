use super::*;
use fstty_core::TerminalOutputSender;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::time::{timeout, Duration};

struct FakeHost {
    local_token: Option<String>,
    remote: Option<RemoteMetadata>,
    outputs: Mutex<HashMap<String, TerminalOutputSender>>,
    open_gate: watch::Sender<bool>,
    close_gate: watch::Sender<bool>,
    write_gate: watch::Sender<bool>,
    record_gate: watch::Sender<bool>,
    recording: AtomicUsize,
    opening: AtomicUsize,
    closes: AtomicUsize,
    shutdowns: AtomicUsize,
    writing: Arc<AtomicUsize>,
    fail_close: AtomicBool,
    fail_write: AtomicBool,
    fail_record: AtomicBool,
    writes: Mutex<Vec<Vec<u8>>>,
    commands: Mutex<Vec<String>>,
    errors: Mutex<Vec<String>>,
}
impl Default for FakeHost {
    fn default() -> Self {
        Self {
            local_token: None,
            remote: None,
            outputs: Default::default(),
            open_gate: watch::channel(true).0,
            close_gate: watch::channel(true).0,
            write_gate: watch::channel(true).0,
            record_gate: watch::channel(true).0,
            recording: AtomicUsize::new(0),
            opening: AtomicUsize::new(0),
            closes: AtomicUsize::new(0),
            shutdowns: AtomicUsize::new(0),
            writing: Default::default(),
            fail_close: AtomicBool::new(false),
            fail_write: AtomicBool::new(false),
            fail_record: AtomicBool::new(false),
            writes: Default::default(),
            commands: Default::default(),
            errors: Default::default(),
        }
    }
}
async fn gate(sender: &watch::Sender<bool>) {
    let mut receiver = sender.subscribe();
    while !*receiver.borrow_and_update() {
        receiver.changed().await.unwrap();
    }
}
struct Writing(Arc<AtomicUsize>);
impl Drop for Writing {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
#[async_trait]
impl Host for FakeHost {
    fn report_terminal_error(&self, _: Uuid, message: &str) {
        self.errors.lock().unwrap().push(message.into());
    }
    async fn open(&self, _: Open, id: Uuid, output: TerminalOutputSender) -> io::Result<Opened> {
        self.opening.fetch_add(1, Ordering::SeqCst);
        gate(&self.open_gate).await;
        self.outputs.lock().unwrap().insert(id.to_string(), output);
        Ok(Opened {
            remote: self.remote.clone(),
            connection: id.to_string(),
            title: "fixture".into(),
            local_token: self.local_token.clone(),
            local: self.local_token.is_some(),
        })
    }
    async fn write(&self, _: &str, bytes: Vec<u8>) -> io::Result<()> {
        self.writing.fetch_add(1, Ordering::SeqCst);
        let _guard = Writing(self.writing.clone());
        gate(&self.write_gate).await;
        if self.fail_write.load(Ordering::SeqCst) {
            return Err(io::Error::other("fixture write failure"));
        }
        self.writes.lock().unwrap().push(bytes);
        Ok(())
    }
    async fn resize(&self, _: &str, _: TerminalSize) -> io::Result<()> {
        Ok(())
    }
    async fn close(&self, id: &str) -> io::Result<()> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        gate(&self.close_gate).await;
        self.outputs.lock().unwrap().remove(id);
        if self.fail_close.load(Ordering::SeqCst) {
            Err(io::Error::other("fixture close error"))
        } else {
            Ok(())
        }
    }
    async fn shutdown(&self) {
        self.shutdowns.fetch_add(1, Ordering::SeqCst);
        self.open_gate.send_replace(true);
    }
    async fn record_command(&self, command: String) -> io::Result<()> {
        self.recording.fetch_add(1, Ordering::SeqCst);
        gate(&self.record_gate).await;
        if self.fail_record.load(Ordering::SeqCst) {
            return Err(io::Error::other("fixture history write error"));
        }
        self.commands.lock().unwrap().push(command);
        Ok(())
    }
}
fn workspace(host: &Arc<FakeHost>, clipboard: bool) -> Workspace {
    Workspace::new(host.clone(), tokio::runtime::Handle::current(), clipboard)
}
async fn eventually(mut ready: impl FnMut() -> bool) {
    timeout(Duration::from_secs(3), async {
        while !ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn running(workspace: &Workspace) -> TerminalHandle {
    let terminal = workspace.start(Open::Ssh("fixture".into())).unwrap();
    eventually(|| terminal.snapshot().phase == Phase::Running).await;
    terminal
}
fn output(host: &FakeHost, terminal: &TerminalHandle) -> TerminalOutputSender {
    host.outputs.lock().unwrap()[&terminal.id().to_string()].clone()
}

#[tokio::test]
async fn protocol_and_history_continue_without_a_view_or_ui_event_consumer() {
    let host = Arc::new(FakeHost::default());
    let workspace = workspace(&host, false);
    let terminal = running(&workspace).await;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    // Overrun the old UI-driven event queue repeatedly, without creating a view.
    let bytes = (0..400)
        .map(|i| format!("\x1b]0;title-{i}\x07"))
        .collect::<String>();
    output(&host, &terminal)
        .data(bytes.as_bytes())
        .await
        .unwrap();
    output(&host,&terminal).data(b"\x1b]7;file://localhost/home/background\x07\x1b]633;B\x07\x1b]633;E;echo background\x07\x1b]633;C\x07ready").await.unwrap();
    eventually(|| host.commands.lock().unwrap().as_slice() == ["echo background"]).await;
    assert_eq!(terminal.snapshot().title, "title-399");
    assert_eq!(
        terminal.snapshot().directory.as_deref(),
        Some("/home/background")
    );
    screen
        .lock()
        .unwrap()
        .detach(slint_term_core::HistoryPool::shared());
    output(&host, &terminal)
        .data(b" while hidden")
        .await
        .unwrap();
    eventually(|| {
        screen
            .lock()
            .unwrap()
            .row(0)
            .iter()
            .map(|c| c.text.clone())
            .collect::<String>()
            .contains("while hidden")
    })
    .await;
    screen.lock().unwrap().attach();
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    workspace.shutdown().await.unwrap();
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn close_during_open_reclaims_late_connection_without_publishing_a_screen() {
    let host = Arc::new(FakeHost::default());
    host.open_gate.send_replace(false);
    let workspace = workspace(&host, false);
    let terminal = workspace.start(Open::Ssh("fixture".into())).unwrap();
    eventually(|| host.opening.load(Ordering::SeqCst) == 1).await;
    workspace.close_tab(terminal.id());
    host.open_gate.send_replace(true);
    terminal.closed().await.unwrap();
    assert!(terminal.screen().is_none());
    assert_eq!(terminal.snapshot().phase, Phase::Closed);
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
    workspace.shutdown().await.unwrap();
}
#[tokio::test]
async fn completion_waits_for_one_cleanup_survives_cancelled_observer_and_keeps_error() {
    let host = Arc::new(FakeHost::default());
    host.close_gate.send_replace(false);
    host.fail_close.store(true, Ordering::SeqCst);
    let workspace = workspace(&host, false);
    let terminal = running(&workspace).await;
    terminal.request_close();
    terminal.request_close();
    eventually(|| host.closes.load(Ordering::SeqCst) == 1).await;
    assert!(timeout(Duration::from_millis(20), terminal.closed())
        .await
        .is_err());
    host.close_gate.send_replace(true);
    assert!(terminal
        .closed()
        .await
        .unwrap_err()
        .to_string()
        .contains("fixture close error"));
    assert!(terminal.closed().await.is_err());
    assert_eq!(
        host.errors.lock().unwrap().as_slice(),
        ["fixture close error"]
    );
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
    assert!(workspace.shutdown().await.is_err());
}
#[tokio::test]
async fn close_unblocks_saturated_input_and_rejects_stale_view_input() {
    let host = Arc::new(FakeHost::default());
    host.write_gate.send_replace(false);
    let workspace = workspace(&host, false);
    let terminal = running(&workspace).await;
    terminal
        .try_input(TerminalInput::Write(vec![0, 255, 27, 91, 77, 128]))
        .unwrap();
    eventually(|| host.writing.load(Ordering::SeqCst) == 1).await;
    for _ in 0..128 {
        let _ = terminal.try_input(TerminalInput::Write(vec![42]));
    }
    terminal.request_close();
    timeout(Duration::from_secs(2), terminal.closed())
        .await
        .unwrap()
        .unwrap();
    assert!(terminal.try_input(TerminalInput::Write(vec![1])).is_err());
    assert_eq!(host.writing.load(Ordering::SeqCst), 0);
    assert!(host.writes.lock().unwrap().is_empty());
    workspace.shutdown().await.unwrap();
}
#[tokio::test]
async fn clipboard_policy_and_generation_are_enforced_without_affecting_output() {
    for allowed in [false, true] {
        let host = Arc::new(FakeHost::default());
        let workspace = workspace(&host, allowed);
        let terminal = running(&workspace).await;
        let mut events = terminal.subscribe_view();
        {
            let screen = terminal.screen().unwrap();
            let mut screen = screen.lock().unwrap();
            screen.attach();
            screen.set_active(true);
        }
        output(&host, &terminal)
            .data(b"\x1b]52;c;aGVsbG8=\x07\x1b]0;processed\x07")
            .await
            .unwrap();
        eventually(|| terminal.snapshot().title == "processed").await;
        if allowed {
            let ViewEvent::Clipboard {
                generation, text, ..
            } = timeout(Duration::from_secs(1), events.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(Some(generation), terminal.generation());
            assert_eq!(text, "hello");
        } else {
            assert!(events.try_recv().is_err());
        }
        workspace.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn shutdown_cancels_pending_opens_rejects_new_work_and_is_shared() {
    let host = Arc::new(FakeHost::default());
    host.open_gate.send_replace(false);
    let workspace = workspace(&host, false);
    let terminal = workspace.start(Open::Ssh("fixture".into())).unwrap();
    eventually(|| host.opening.load(Ordering::SeqCst) == 1).await;
    let (a, b) = tokio::join!(workspace.shutdown(), workspace.shutdown());
    a.unwrap();
    b.unwrap();
    terminal.closed().await.unwrap();
    assert!(workspace.start(Open::Ssh("late".into())).is_err());
    assert_eq!(host.shutdowns.load(Ordering::SeqCst), 1);
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn natural_exit_retains_status_and_cleans_transport_without_a_view() {
    let host = Arc::new(FakeHost::default());
    let workspace = workspace(&host, false);
    let terminal = running(&workspace).await;
    output(&host, &terminal)
        .send(TerminalOutput::Exited(Some(23)))
        .await
        .unwrap();
    terminal.closed().await.unwrap();
    assert_eq!(terminal.snapshot().phase, Phase::Exited(Some(23)));
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
    workspace.shutdown().await.unwrap();
}

#[tokio::test]
async fn tab_order_survives_view_recreation_and_hidden_closing_tabs_are_still_drained() {
    let host = Arc::new(FakeHost::default());
    let workspace = workspace(&host, false);
    let first = running(&workspace).await;
    let middle = running(&workspace).await;
    let last = running(&workspace).await;
    assert_eq!(
        workspace
            .terminals()
            .iter()
            .map(TerminalHandle::id)
            .collect::<Vec<_>>(),
        vec![first.id(), middle.id(), last.id()]
    );
    host.close_gate.send_replace(false);
    workspace.close_tab(middle.id());
    assert_eq!(
        workspace
            .terminals()
            .iter()
            .map(TerminalHandle::id)
            .collect::<Vec<_>>(),
        vec![first.id(), last.id()]
    );
    let app = workspace.clone();
    let close = tokio::spawn(async move { app.shutdown().await });
    eventually(|| host.closes.load(Ordering::SeqCst) == 3).await;
    assert!(!close.is_finished());
    host.close_gate.send_replace(true);
    close.await.unwrap().unwrap();
    assert!(workspace.terminals().is_empty());
}
#[tokio::test]
async fn raw_input_is_ordered_and_never_converted_to_text() {
    let host = Arc::new(FakeHost::default());
    let workspace = workspace(&host, false);
    let terminal = running(&workspace).await;
    let first = vec![0, 255, 27, 91, 77, 0x80, 0x81];
    let second = b"\x1b[200~\xe4\xb8\xad\x1b[201~".to_vec();
    terminal
        .input(TerminalInput::Write(first.clone()))
        .await
        .unwrap();
    terminal
        .input(TerminalInput::Write(second.clone()))
        .await
        .unwrap();
    eventually(|| host.writes.lock().unwrap().len() == 2).await;
    assert_eq!(*host.writes.lock().unwrap(), vec![first, second]);
    workspace.shutdown().await.unwrap();
}

#[tokio::test]
async fn continuous_protocol_output_does_not_starve_input_or_close() {
    let host = Arc::new(FakeHost::default());
    let workspace = workspace(&host, false);
    let terminal = running(&workspace).await;
    let sender = output(&host, &terminal);
    let flood = tokio::spawn(async move {
        let bytes = b"\x1b]0;busy\x07".repeat(1000);
        loop {
            if sender.data(&bytes).await.is_err() {
                break;
            }
        }
    });
    eventually(|| terminal.snapshot().title == "busy").await;
    terminal
        .input(TerminalInput::Write(b"input-during-output".to_vec()))
        .await
        .unwrap();
    eventually(|| !host.writes.lock().unwrap().is_empty()).await;
    terminal.request_close();
    timeout(Duration::from_secs(2), terminal.closed())
        .await
        .unwrap()
        .unwrap();
    flood.abort();
    let _ = flood.await;
    workspace.shutdown().await.unwrap();
}

#[tokio::test]
async fn palette_is_ready_before_first_packet_and_updates_without_a_view() {
    let host = Arc::new(FakeHost::default());
    let workspace = workspace(&host, false);
    workspace.set_palette(Palette {
        ansi: [0; 16],
        foreground: 0xabcdef,
        background: 0x123456,
        cursor: 0xffffff,
    });
    let terminal = running(&workspace).await;
    output(&host, &terminal)
        .data(b"\x1b]11;?\x07")
        .await
        .unwrap();
    eventually(|| !host.writes.lock().unwrap().is_empty()).await;
    assert!(String::from_utf8_lossy(&host.writes.lock().unwrap()[0]).contains("rgb:1212/3434/5656"));
    host.writes.lock().unwrap().clear();
    workspace.set_palette(Palette {
        ansi: [0; 16],
        foreground: 0xabcdef,
        background: 0x654321,
        cursor: 0xffffff,
    });
    output(&host, &terminal)
        .data(b"\x1b]11;?\x07")
        .await
        .unwrap();
    eventually(|| !host.writes.lock().unwrap().is_empty()).await;
    assert!(String::from_utf8_lossy(&host.writes.lock().unwrap()[0]).contains("rgb:6565/4343/2121"));
    workspace.shutdown().await.unwrap();
}

#[tokio::test]
async fn source_disconnect_keeps_other_session_and_removes_only_confirmed_source_tabs() {
    let host = Arc::new(FakeHost::default());
    let workspace = workspace(&host, false);
    let first = running(&workspace).await;
    let second = running(&workspace).await;
    let other = workspace.start(Open::Ssh("unrelated".into())).unwrap();
    eventually(|| other.snapshot().phase == Phase::Running).await;
    let screen = other.screen().unwrap();
    let generation = other.generation();
    workspace
        .disconnect_source("ssh:fixture", false)
        .await
        .unwrap();
    assert!(first.closed().await.is_ok());
    assert!(second.closed().await.is_ok());
    assert_eq!(workspace.terminals().len(), 3);
    assert_eq!(other.snapshot().phase, Phase::Running);
    assert!(Arc::ptr_eq(&screen, &other.screen().unwrap()));
    assert_eq!(generation, other.generation());
    workspace
        .disconnect_source("ssh:fixture", true)
        .await
        .unwrap();
    assert_eq!(
        workspace
            .terminals()
            .iter()
            .map(TerminalHandle::id)
            .collect::<Vec<_>>(),
        [other.id()]
    );
    assert_eq!(host.closes.load(Ordering::SeqCst), 2);
    workspace.shutdown().await.unwrap();
    assert_eq!(host.closes.load(Ordering::SeqCst), 3);
}
#[tokio::test]
async fn repeated_source_disconnect_waits_for_the_same_workers() {
    let host = Arc::new(FakeHost::default());
    let workspace = workspace(&host, false);
    let _first = running(&workspace).await;
    let _second = running(&workspace).await;
    host.close_gate.send_replace(false);
    let app = workspace.clone();
    let task = tokio::spawn(async move { app.disconnect_source("ssh:fixture", true).await });
    eventually(|| host.closes.load(Ordering::SeqCst) == 2).await;
    assert!(!task.is_finished());
    assert!(timeout(
        Duration::from_millis(10),
        workspace.disconnect_source("ssh:fixture", true)
    )
    .await
    .is_err());
    host.close_gate.send_replace(true);
    task.await.unwrap().unwrap();
    assert!(workspace.terminals().is_empty());
    assert_eq!(host.closes.load(Ordering::SeqCst), 2);
    workspace.shutdown().await.unwrap();
}

#[tokio::test]
async fn group_disconnect_signals_all_sources_before_waiting_and_retains_other_screen() {
    let host = Arc::new(FakeHost::default());
    let workspace = workspace(&host, false);
    let first = running(&workspace).await;
    let second = workspace.start(Open::Ssh("second".into())).unwrap();
    let other = workspace.start(Open::Ssh("other".into())).unwrap();
    eventually(|| {
        second.snapshot().phase == Phase::Running && other.snapshot().phase == Phase::Running
    })
    .await;
    let screen = other.screen().unwrap();
    let generation = other.generation();
    host.close_gate.send_replace(false);
    let app = workspace.clone();
    let close = tokio::spawn(async move {
        app.disconnect_sources(&["ssh:fixture".into(), "ssh:second".into()], true)
            .await
    });
    eventually(|| host.closes.load(Ordering::SeqCst) == 2).await;
    assert!(!close.is_finished());
    assert_eq!(other.snapshot().phase, Phase::Running);
    host.close_gate.send_replace(true);
    close.await.unwrap().unwrap();
    first.closed().await.unwrap();
    second.closed().await.unwrap();
    assert_eq!(
        workspace
            .terminals()
            .iter()
            .map(TerminalHandle::id)
            .collect::<Vec<_>>(),
        [other.id()]
    );
    assert!(Arc::ptr_eq(&screen, &other.screen().unwrap()));
    assert_eq!(generation, other.generation());
    workspace.shutdown().await.unwrap();
}

#[tokio::test]
async fn batch_close_signals_every_worker_before_waiting_and_keeps_other_tab() {
    let host = Arc::new(FakeHost::default());
    let w = workspace(&host, false);
    let a = running(&w).await;
    let b = running(&w).await;
    let other = running(&w).await;
    let screen = other.screen().unwrap();
    host.close_gate.send_replace(false);
    w.close_tabs(&[a.id(), b.id()]);
    eventually(|| host.closes.load(Ordering::SeqCst) == 2).await;
    assert_eq!(
        w.terminals()
            .iter()
            .map(TerminalHandle::id)
            .collect::<Vec<_>>(),
        [other.id()]
    );
    assert!(!a.accepts_input());
    assert!(!b.accepts_input());
    assert!(Arc::ptr_eq(&screen, &other.screen().unwrap()));
    host.close_gate.send_replace(true);
    a.closed().await.unwrap();
    b.closed().await.unwrap();
    w.shutdown().await.unwrap();
}
#[tokio::test]
async fn reconnect_keeps_tab_key_changes_generation_and_rejects_old_handle_input() {
    let host = Arc::new(FakeHost::default());
    let w = workspace(&host, false);
    let old = running(&w).await;
    let other = running(&w).await;
    let generation = old.generation();
    let screen = other.screen().unwrap();
    assert!(w.reconnect(old.id()).is_err());
    old.request_close();
    old.closed().await.unwrap();
    w.reconnect(old.id()).unwrap();
    assert!(w.reconnect(old.id()).is_err());
    eventually(|| {
        w.terminals().iter().any(|t| {
            t.id() == old.id() && !t.same_instance(&old) && t.snapshot().phase == Phase::Running
        })
    })
    .await;
    let new = w.terminals()[0].clone();
    assert_eq!(new.id(), old.id());
    assert_ne!(new.generation(), generation);
    assert!(!w.close_if_current(&old, &[old.id(), other.id()]));
    assert!(new.accepts_input());
    assert!(other.accepts_input());
    assert!(old
        .try_input(TerminalInput::Write(b"stale".to_vec()))
        .is_err());
    new.input(TerminalInput::Write(b"new generation".to_vec()))
        .await
        .unwrap();
    assert_eq!(
        host.writes.lock().unwrap().as_slice(),
        [b"new generation".to_vec()]
    );
    assert!(Arc::ptr_eq(&screen, &other.screen().unwrap()));
    w.shutdown().await.unwrap();
}
#[tokio::test]
async fn close_or_shutdown_cancels_pending_reconnect_before_new_transport_is_opened() {
    for shutdown in [false, true] {
        let host = Arc::new(FakeHost::default());
        let w = workspace(&host, false);
        let old = running(&w).await;
        host.close_gate.send_replace(false);
        old.request_close();
        eventually(|| host.closes.load(Ordering::SeqCst) == 1).await;
        old.0.snapshot.send_modify(|s| s.phase = Phase::Closed);
        w.reconnect(old.id()).unwrap();
        assert!(old.restarting());
        if shutdown {
            let app = w.clone();
            let task = tokio::spawn(async move { app.shutdown().await });
            eventually(|| w.registry.lock().unwrap().stopping).await;
            host.close_gate.send_replace(true);
            task.await.unwrap().unwrap();
        } else {
            w.close_tab(old.id());
            host.close_gate.send_replace(true);
            old.closed().await.unwrap();
        }
        eventually(|| !old.restarting()).await;
        assert_eq!(host.opening.load(Ordering::SeqCst), 1);
        assert!(w.terminals().is_empty());
        if !shutdown {
            w.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn history_insertion_is_validated_and_never_executes_or_closes_on_invalid_input() {
    let host = Arc::new(FakeHost::default());
    let app = workspace(&host, false);
    let t = running(&app).await;
    t.input(TerminalInput::History("echo 中文".into()))
        .await
        .unwrap();
    assert_eq!(
        host.writes.lock().unwrap().as_slice(),
        ["\x15echo 中文".as_bytes()]
    );
    for command in ["", "echo a\r", "echo a\n", "echo a\x1b", &"x".repeat(65537)] {
        assert!(t
            .input(TerminalInput::History(command.into()))
            .await
            .is_err());
    }
    assert!(t.accepts_input());
    assert_eq!(host.writes.lock().unwrap().len(), 1);
    app.shutdown().await.unwrap();
}
#[tokio::test]
async fn local_history_requires_authenticated_clear_binding_and_rechecks_after_execute() {
    let token = Uuid::new_v4().to_string();
    let host = Arc::new(FakeHost {
        local_token: Some(token.clone()),
        ..Default::default()
    });
    let app = workspace(&host, false);
    let t = running(&app).await;
    assert!(t
        .input(TerminalInput::History("echo test".into()))
        .await
        .is_err());
    output(&host, &t)
        .data(b"\x1b]777;fstty-global:wrong:input:clear\x07")
        .await
        .unwrap();
    tokio::task::yield_now().await;
    assert!(!t.snapshot().local_history_clear);
    output(&host, &t)
        .data(format!("\x1b]777;fstty-global:{token}:input:clear\x07").as_bytes())
        .await
        .unwrap();
    eventually(|| t.snapshot().local_history_clear).await;
    assert!(t
        .input(TerminalInput::History("echo test".into()))
        .await
        .is_err());
    #[cfg(feature = "sdk-next")]
    {
        output(&host, &t)
            .data(format!("\x1b]777;fstty-global:{token}:clear-control\x07").as_bytes())
            .await
            .unwrap();
        eventually(|| t.snapshot().local_history_control).await;
        t.input(TerminalInput::History("echo test".into()))
            .await
            .unwrap();
        assert_eq!(host.writes.lock().unwrap()[0], b"\x18\x19echo test");
    }
    output(&host, &t)
        .data(format!("\x1b]777;fstty-global:{token}:execute\x07").as_bytes())
        .await
        .unwrap();
    eventually(|| !t.snapshot().local_history_clear).await;
    assert!(t
        .input(TerminalInput::History("echo blocked".into()))
        .await
        .is_err());
    assert_eq!(
        host.writes.lock().unwrap().len(),
        usize::from(cfg!(feature = "sdk-next"))
    );
    assert!(t.accepts_input());
    app.shutdown().await.unwrap();
}

#[cfg(feature = "sdk-next")]
fn remote_host(shell: fstty_core::models::ShellName) -> Arc<FakeHost> {
    Arc::new(FakeHost {
        remote: Some(RemoteMetadata {
            home_path: "/home/中文".into(),
            shell_name: Some(shell),
        }),
        ..Default::default()
    })
}
#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn remote_hooks_wait_for_real_protocol_readiness_and_keep_one_chain_while_detached() {
    use fstty_core::{models::ShellName, remote_shell::Status};
    for shell in [ShellName::Bash, ShellName::Zsh] {
        let host = remote_host(shell);
        let app = workspace(&host, false);
        let t = running(&app).await;
        let out = output(&host, &t);
        assert_eq!(t.snapshot().directory.as_deref(), Some("/home/中文"));
        assert_eq!(t.snapshot().remote_shell, Status::Waiting);
        out.data(b"banner $ ").await.unwrap();
        eventually(|| {
            t.screen()
                .unwrap()
                .lock()
                .unwrap()
                .row(0)
                .iter()
                .any(|c| c.text == "$")
        })
        .await;
        assert!(host.writes.lock().unwrap().is_empty());
        out.data(b"\x1b]133;A\x07\x1b]133;B\x07").await.unwrap();
        eventually(|| host.writes.lock().unwrap().len() == 1).await;
        let hook = String::from_utf8(host.writes.lock().unwrap()[0].clone()).unwrap();
        let token = hook.split("fstty-ready:").nth(1).unwrap()[..32].to_owned();
        assert!(hook.contains(&format!("__fstty_cwd_{}", &token[..16])));
        assert_eq!(t.snapshot().remote_shell, Status::Installing);
        out.data(b"\x1b]777;fstty-ready:wrong\x07").await.unwrap();
        let ack = format!("\x1b]777;fstty-ready:{token}\x07");
        out.data(&ack.as_bytes()[..12]).await.unwrap();
        out.data(&ack.as_bytes()[12..]).await.unwrap();
        eventually(|| t.snapshot().remote_shell == Status::Managed).await;
        let screen = t.screen().unwrap();
        let generation = t.generation();
        screen
            .lock()
            .unwrap()
            .detach(slint_term_core::HistoryPool::shared());
        out.data(format!("\x1b]777;fstty-cwd:{token}:/srv/中文\x07\x1b]777;fstty-command:wrong:ZWNobyBvaw==\x07\x1b]777;fstty-command:{token}:ZWNobyBvaw==\x07\x1b]777;fstty-command:{token}:ZWNobyBkdXA=\x07\x1b]633;B\x07\x1b]633;E;echo duplicate\x07\x1b]633;C\x07").as_bytes()).await.unwrap();
        eventually(|| host.commands.lock().unwrap().as_slice() == ["echo ok"]).await;
        assert_eq!(t.snapshot().directory.as_deref(), Some("/srv/中文"));
        screen.lock().unwrap().attach();
        out.data(b"\x1b]133;B\x07").await.unwrap();
        out.data(format!("\x1b]777;fstty-cwd:{token}:/srv/next\x07").as_bytes())
            .await
            .unwrap();
        eventually(|| t.snapshot().directory.as_deref() == Some("/srv/next")).await;
        assert_eq!(host.writes.lock().unwrap().len(), 1);
        assert_eq!(t.generation(), generation);
        assert!(Arc::ptr_eq(&screen, &t.screen().unwrap()));
        app.shutdown().await.unwrap();
    }
}
#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn native_detection_foreground_and_user_input_prevent_late_remote_injection() {
    use fstty_core::{models::ShellName, remote_shell::Status};
    for mode in 0..3 {
        let host = remote_host(ShellName::Bash);
        let app = workspace(&host, false);
        let t = running(&app).await;
        let out = output(&host, &t);
        let expected = match mode {
            0 => {
                t.input(TerminalInput::Write(b"echo user\r".to_vec()))
                    .await
                    .unwrap();
                Status::UserInput
            }
            1 => {
                out.data(b"\x1b[?1049hVIM\x1b]133;B\x07").await.unwrap();
                Status::Foreground
            }
            _ => {
                out.data(b"\x1b]633;B\x07").await.unwrap();
                Status::Native
            }
        };
        eventually(|| t.snapshot().remote_shell == expected).await;
        out.data(b"\x1b[?1049l\x1b]133;B\x07\x1b]7;file://localhost/safe\x07")
            .await
            .unwrap();
        eventually(|| t.snapshot().directory.as_deref() == Some("/safe")).await;
        assert_eq!(host.writes.lock().unwrap().len(), usize::from(mode == 0));
        assert_eq!(t.snapshot().remote_shell, expected);
        assert_eq!(t.snapshot().phase, Phase::Running);
        app.shutdown().await.unwrap();
    }
}
#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn closing_during_a_blocked_hook_write_waits_for_cleanup_without_late_retry() {
    use fstty_core::models::ShellName;
    let host = remote_host(ShellName::Bash);
    let app = workspace(&host, false);
    let t = running(&app).await;
    host.write_gate.send_replace(false);
    output(&host, &t).data(b"\x1b]133;B\x07").await.unwrap();
    eventually(|| host.writing.load(Ordering::SeqCst) == 1).await;
    t.request_close();
    timeout(Duration::from_secs(3), t.closed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(t.snapshot().phase, Phase::Closed);
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
    assert!(host.writes.lock().unwrap().is_empty());
    assert_eq!(host.writing.load(Ordering::SeqCst), 0);
    app.shutdown().await.unwrap();
}

#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn remote_reconnect_gets_a_fresh_token_and_rejects_old_ack_and_old_input() {
    use fstty_core::{models::ShellName, remote_shell::Status};
    let host = remote_host(ShellName::Bash);
    let app = workspace(&host, false);
    let old = running(&app).await;
    output(&host, &old).data(b"\x1b]133;B\x07").await.unwrap();
    eventually(|| host.writes.lock().unwrap().len() == 1).await;
    let token = String::from_utf8(host.writes.lock().unwrap()[0].clone())
        .unwrap()
        .split("fstty-ready:")
        .nth(1)
        .unwrap()[..32]
        .to_owned();
    old.request_close();
    old.closed().await.unwrap();
    app.reconnect(old.id()).unwrap();
    eventually(|| app.terminals()[0].snapshot().phase == Phase::Running).await;
    let new = app.terminals()[0].clone();
    assert_ne!(old.generation(), new.generation());
    let out = output(&host, &new);
    out.data(format!("\x1b]777;fstty-ready:{token}\x07\x1b]777;fstty-command:{token}:ZWNobyBvbGQ=\x07\x1b]133;B\x07").as_bytes()).await.unwrap();
    eventually(|| host.writes.lock().unwrap().len() == 2).await;
    let next = String::from_utf8(host.writes.lock().unwrap()[1].clone())
        .unwrap()
        .split("fstty-ready:")
        .nth(1)
        .unwrap()[..32]
        .to_owned();
    assert_ne!(token, next);
    assert_eq!(new.snapshot().remote_shell, Status::Installing);
    assert!(host.commands.lock().unwrap().is_empty());
    assert!(old
        .try_input(TerminalInput::Write(b"stale".to_vec()))
        .is_err());
    out.data(format!("\x1b]777;fstty-ready:{next}\x07").as_bytes())
        .await
        .unwrap();
    eventually(|| new.snapshot().remote_shell == Status::Managed).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn slow_history_write_does_not_block_terminal_input_or_close_and_exit_drains_it() {
    let host = Arc::new(FakeHost::default());
    host.record_gate.send_replace(false);
    let app = workspace(&host, false);
    let terminal = running(&app).await;
    output(&host, &terminal)
        .data(b"\x1b]633;B\x07\x1b]633;E;echo queued\x07\x1b]633;C\x07")
        .await
        .unwrap();
    eventually(|| host.recording.load(Ordering::SeqCst) == 1).await;
    timeout(
        Duration::from_secs(3),
        terminal.input(TerminalInput::Write(b"input".to_vec())),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(host.writes.lock().unwrap().as_slice(), [b"input".to_vec()]);
    app.close_tab(terminal.id());
    timeout(Duration::from_secs(3), terminal.closed())
        .await
        .unwrap()
        .unwrap();
    let copy = app.clone();
    let shutdown = tokio::spawn(async move { copy.shutdown().await });
    assert!(timeout(Duration::from_millis(30), app.shutdown())
        .await
        .is_err());
    assert!(!shutdown.is_finished());
    host.record_gate.send_replace(true);
    shutdown.await.unwrap().unwrap();
    assert_eq!(host.commands.lock().unwrap().as_slice(), ["echo queued"]);
    assert_eq!(host.shutdowns.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn full_history_queue_remains_close_interruptible_and_flushes_accepted_records() {
    let host = Arc::new(FakeHost::default());
    host.record_gate.send_replace(false);
    let app = workspace(&host, false);
    let terminal = running(&app).await;
    let records = (0..1000)
        .map(|i| format!("\x1b]633;B\x07\x1b]633;E;echo {i}\x07\x1b]633;C\x07"))
        .collect::<String>();
    output(&host, &terminal)
        .data(records.as_bytes())
        .await
        .unwrap();
    eventually(|| app.history_writer.full()).await;
    app.close_tab(terminal.id());
    timeout(Duration::from_secs(3), terminal.closed())
        .await
        .unwrap()
        .unwrap();
    host.record_gate.send_replace(true);
    app.shutdown().await.unwrap();
    assert_eq!(host.commands.lock().unwrap().len(), 129);
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn restored_tabs_do_not_open_hosts_and_only_explicit_start_creates_a_new_generation() {
    let host = Arc::new(FakeHost::default());
    let app = workspace(&host, false);
    let id = Uuid::new_v4();
    let a = app
        .restore(
            id,
            Open::Ssh("saved".into()),
            "saved SSH".into(),
            Some("/home/old folder".into()),
        )
        .unwrap();
    let b = app
        .restore(
            Uuid::new_v4(),
            Open::Ssh("other".into()),
            "other".into(),
            None,
        )
        .unwrap();
    assert_eq!(a.snapshot().phase, Phase::Restored);
    assert!(a.snapshot().directory.is_none());
    assert_eq!(
        a.snapshot().previous_directory.as_deref(),
        Some("/home/old folder")
    );
    assert_eq!(
        a.restore_reference().last_directory.as_deref(),
        Some("/home/old folder")
    );
    assert!(a.screen().is_none());
    assert!(a.generation().is_none());
    assert!(!a.accepts_input());
    assert_eq!(host.opening.load(Ordering::SeqCst), 0);
    assert!(a
        .input(TerminalInput::Write(b"late".to_vec()))
        .await
        .is_err());
    app.close_tab(b.id());
    b.closed().await.unwrap();
    assert_eq!(host.closes.load(Ordering::SeqCst), 0);
    app.reconnect(id).unwrap();
    assert!(app.reconnect(id).is_err());
    eventually(|| {
        app.terminals()
            .iter()
            .any(|t| t.id() == id && t.snapshot().phase == Phase::Running)
    })
    .await;
    let running = app.terminals().into_iter().find(|t| t.id() == id).unwrap();
    assert!(!a.same_instance(&running));
    assert!(running.generation().is_some());
    assert!(running.snapshot().directory.is_none());
    assert!(running.snapshot().previous_directory.is_none());
    assert!(host.writes.lock().unwrap().is_empty());
    output(&host, &running)
        .data(b"\x1b]7;file://localhost/home/new%20folder\x07")
        .await
        .unwrap();
    eventually(|| running.snapshot().directory.as_deref() == Some("/home/new folder")).await;
    assert_eq!(
        running.restore_reference().last_directory.as_deref(),
        Some("/home/new folder")
    );
    assert_eq!(
        a.snapshot().previous_directory.as_deref(),
        Some("/home/old folder")
    );
    assert_eq!(host.opening.load(Ordering::SeqCst), 1);
    assert_eq!(a.snapshot().phase, Phase::Restored);
    assert!(!a.accepts_input());
    app.shutdown().await.unwrap();
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn oversized_directory_events_cannot_poison_layout_and_invalid_restore_does_not_open_host() {
    let host = Arc::new(FakeHost::default());
    let app = workspace(&host, false);
    for directory in [
        "relative".to_string(),
        "/bad\npath".into(),
        format!("/{}", "a".repeat(4096)),
    ] {
        assert!(app
            .restore(
                Uuid::new_v4(),
                Open::Ssh("saved".into()),
                "SSH".into(),
                Some(directory)
            )
            .is_err());
    }
    assert!(app.terminals().is_empty());
    assert_eq!(host.opening.load(Ordering::SeqCst), 0);
    let t = running(&app).await;
    output(&host, &t)
        .data(b"\x1b]7;file://localhost/home/good\x07")
        .await
        .unwrap();
    eventually(|| t.snapshot().directory.as_deref() == Some("/home/good")).await;
    let message = format!(
        "\x1b]7;file://localhost/{}\x07\x1b]0;after-invalid-directory\x07",
        "a".repeat(4096)
    );
    output(&host, &t).data(message.as_bytes()).await.unwrap();
    eventually(|| t.snapshot().title == "after-invalid-directory").await;
    assert_eq!(t.snapshot().directory.as_deref(), Some("/home/good"));
    assert_eq!(
        t.restore_reference().last_directory.as_deref(),
        Some("/home/good")
    );
    assert!(host.writes.lock().unwrap().is_empty());
    app.shutdown().await.unwrap();
}

#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn unmarked_remote_shell_needs_explicit_confirmation_and_runs_one_authenticated_hook() {
    use fstty_core::{models::ShellName, remote_shell::Status};
    for shell in [ShellName::Bash, ShellName::Zsh] {
        let host = remote_host(shell);
        let app = workspace(&host, false);
        let t = running(&app).await;
        let out = output(&host, &t);
        out.data(b"plain prompt $ \x1b]0;unmarked\x07")
            .await
            .unwrap();
        eventually(|| t.snapshot().title == "unmarked").await;
        assert!(host.writes.lock().unwrap().is_empty());
        assert!(
            !t.screen()
                .unwrap()
                .lock()
                .unwrap()
                .shell_state()
                .prompt_ready
        );
        let ticket = t.integration_ticket().unwrap();
        let old = ticket.clone();
        let generation = t.generation();
        let screen = t.screen().unwrap();
        t.input(TerminalInput::ConfirmIntegration(ticket))
            .await
            .unwrap();
        assert_eq!(host.writes.lock().unwrap().len(), 1);
        assert!(t
            .input(TerminalInput::ConfirmIntegration(old))
            .await
            .is_err());
        let hook = String::from_utf8(host.writes.lock().unwrap()[0].clone()).unwrap();
        let token = &hook.split("fstty-ready:").nth(1).unwrap()[..32];
        assert_eq!(t.snapshot().remote_shell, Status::Installing);
        assert!(t.integration_ticket().is_none());
        out.data(b"\x1b]777;fstty-ready:wrong\x07").await.unwrap();
        out.data(
            format!(
                "\x1b]777;fstty-ready:{token}\x07\x1b]777;fstty-cwd:{token}:/home/manual 中文\x07"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        eventually(|| {
            t.snapshot().remote_shell == Status::Managed
                && t.snapshot().directory.as_deref() == Some("/home/manual 中文")
        })
        .await;
        assert!(t.integration_ticket().is_none());
        assert_eq!(host.writes.lock().unwrap().len(), 1);
        assert_eq!(t.generation(), generation);
        assert!(Arc::ptr_eq(&screen, &t.screen().unwrap()));
        app.shutdown().await.unwrap();
    }
}
#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn stale_manual_confirmations_reject_input_output_view_expiry_foreground_native_and_closed_targets(
) {
    use fstty_core::models::ShellName;
    for mode in 0..8 {
        let host = remote_host(ShellName::Bash);
        let app = workspace(&host, false);
        let t = running(&app).await;
        let mut ticket = t.integration_ticket().unwrap();
        match mode {
            0 => {
                t.input(TerminalInput::Write(b"user input".to_vec()))
                    .await
                    .unwrap();
            }
            1 => {
                output(&host, &t)
                    .data(b"background output\x1b]0;changed\x07")
                    .await
                    .unwrap();
                eventually(|| t.snapshot().title == "changed").await;
            }
            2 => {
                t.screen().unwrap().lock().unwrap().attach();
            }
            3 => {
                ticket.created -= Duration::from_secs(31);
            }
            4 => {
                output(&host, &t)
                    .data(b"\x1b[?1049hforeground")
                    .await
                    .unwrap();
                eventually(|| t.screen().unwrap().lock().unwrap().alternate()).await;
            }
            5 => {
                output(&host, &t).data(b"\x1b]633;B\x07").await.unwrap();
                eventually(|| {
                    t.snapshot().remote_shell == fstty_core::remote_shell::Status::Native
                })
                .await;
            }
            6 => {
                t.request_close();
                t.closed().await.unwrap();
            }
            _ => {
                t.request_close();
                t.closed().await.unwrap();
                app.reconnect(t.id()).unwrap();
                eventually(|| {
                    app.terminals()
                        .iter()
                        .any(|a| a.snapshot().phase == Phase::Running && !a.same_instance(&t))
                })
                .await;
            }
        }
        assert!(!t.integration_is_current(&ticket), "mode {mode}");
        assert!(
            t.input(TerminalInput::ConfirmIntegration(ticket))
                .await
                .is_err(),
            "mode {mode}"
        );
        assert_eq!(host.writes.lock().unwrap().len(), usize::from(mode == 0));
        app.shutdown().await.unwrap();
    }
}
#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn manual_hook_write_remains_close_interruptible_without_retries() {
    use fstty_core::models::ShellName;
    let host = remote_host(ShellName::Bash);
    let app = workspace(&host, false);
    let t = running(&app).await;
    let ticket = t.integration_ticket().unwrap();
    host.write_gate.send_replace(false);
    let clone = t.clone();
    let request =
        tokio::spawn(async move { clone.input(TerminalInput::ConfirmIntegration(ticket)).await });
    eventually(|| host.writing.load(Ordering::SeqCst) == 1).await;
    t.request_close();
    timeout(Duration::from_secs(2), t.closed())
        .await
        .unwrap()
        .unwrap();
    // Session::write may acknowledge queue acceptance before Host I/O finishes.
    let _queue_acceptance = request.await.unwrap();
    assert_eq!(host.writing.load(Ordering::SeqCst), 0);
    assert_eq!(t.snapshot().phase, Phase::Closed);
    assert!(host.writes.lock().unwrap().is_empty());
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
    app.shutdown().await.unwrap();
}

#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn attached_runtime_history_keeps_its_default_budget_lease() {
    let host = Arc::new(FakeHost::default());
    let app = workspace(&host, false);
    let t = running(&app).await;
    let screen = t.screen().unwrap();
    screen.lock().unwrap().attach();
    output(&host, &t)
        .data(format!("{}\x1b]0;budget-default-done\x07", "line\r\n".repeat(200)).as_bytes())
        .await
        .unwrap();
    eventually(|| t.snapshot().title == "budget-default-done").await;
    let output = t.output_stats().unwrap();
    assert!(output.accepted_bytes > 0 && output.peak_queued_bytes > 0);
    let bytes = screen.lock().unwrap().history_bytes();
    assert!(bytes > 0 && bytes <= 32 << 20);
    screen
        .lock()
        .unwrap()
        .detach(slint_term_core::HistoryPool::shared());
    screen.lock().unwrap().attach();
    assert_eq!(screen.lock().unwrap().history_bytes(), bytes);
    assert_eq!(
        t.output_stats().unwrap().accepted_bytes,
        output.accepted_bytes
    );
    app.shutdown().await.unwrap();
    assert_eq!(t.output_stats().unwrap().queued_bytes, 0);
}
#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn active_history_truncation_reports_without_replacing_the_terminal_or_transport() {
    let host = Arc::new(FakeHost::default());
    let app = workspace(&host, false);
    let t = running(&app).await;
    let generation = t.generation();
    let screen = t.screen().unwrap();
    let pool = slint_term_core::HistoryPool::new(8 << 10, 16 << 10);
    {
        let mut s = screen.lock().unwrap();
        s.set_history_pool(pool.clone());
        s.attach();
    }
    output(&host, &t)
        .data(
            format!(
                "{}\x1b]0;budget-trim-done\x07\x1b[6n",
                "line\r\n".repeat(250)
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    eventually(|| {
        t.snapshot().title == "budget-trim-done"
            && t.snapshot().issue.as_deref() == Some("终端历史已按内存预算裁剪")
    })
    .await;
    eventually(|| !host.writes.lock().unwrap().is_empty()).await;
    assert!(screen.lock().unwrap().history_bytes() <= 8 << 10);
    assert!(screen.lock().unwrap().history_lines() < 220);
    assert_eq!(
        pool.reserved_bytes(),
        screen.lock().unwrap().history_bytes()
    );
    t.input(TerminalInput::Write(b"after trim\r".to_vec()))
        .await
        .unwrap();
    eventually(|| {
        host.writes
            .lock()
            .unwrap()
            .iter()
            .any(|b| b == b"after trim\r")
    })
    .await;
    assert!(Arc::ptr_eq(&screen, &t.screen().unwrap()));
    assert_eq!(t.generation(), generation);
    assert_eq!(host.opening.load(Ordering::SeqCst), 1);
    app.shutdown().await.unwrap();
    drop(screen);
    drop(t);
    drop(app);
    eventually(|| pool.reserved_bytes() == 0).await;
}

#[cfg(feature = "sdk-next")]
mod endurance;

mod history_failure;

mod input_close;

mod natural_close;

// The native SSH fixture must check actual metadata before allocating an SDK session.
#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn ssh_fixture_rejection_waits_for_cleanup_without_a_parser_or_hook() {
    use fstty_core::models::ShellName;
    for actual in [None, Some(ShellName::Bash)] {
        let host = Arc::new(FakeHost {
            remote: Some(RemoteMetadata {
                home_path: "/fixture".into(),
                shell_name: actual,
            }),
            ..Default::default()
        });
        host.close_gate.send_replace(false);
        let checked = crate::ssh_probe::CheckedShellHost {
            host: host.clone(),
            session: "approved".into(),
            expected: ShellName::Zsh,
        };
        let app = Workspace::new(Arc::new(checked), tokio::runtime::Handle::current(), false);
        let terminal = app.start(Open::Ssh("approved".into())).unwrap();
        eventually(|| host.closes.load(Ordering::SeqCst) == 1).await;
        assert!(terminal.screen().is_none());
        assert!(terminal.generation().is_none());
        assert!(host.writes.lock().unwrap().is_empty());
        assert!(timeout(Duration::from_millis(20), terminal.closed())
            .await
            .is_err());
        host.close_gate.send_replace(true);
        assert!(terminal
            .closed()
            .await
            .unwrap_err()
            .to_string()
            .contains("expected Zsh"));
        assert!(app.shutdown().await.is_err());
        assert!(host.outputs.lock().unwrap().is_empty());
        assert_eq!(host.closes.load(Ordering::SeqCst), 1);
    }
}
#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn ssh_fixture_changed_target_is_rejected_before_the_host_opens() {
    let host = Arc::new(FakeHost::default());
    let checked = crate::ssh_probe::CheckedShellHost {
        host: host.clone(),
        session: "approved".into(),
        expected: fstty_core::models::ShellName::Bash,
    };
    let app = Workspace::new(Arc::new(checked), tokio::runtime::Handle::current(), false);
    let terminal = app.start(Open::Ssh("other".into())).unwrap();
    assert!(terminal
        .closed()
        .await
        .unwrap_err()
        .to_string()
        .contains("target changed"));
    assert!(app.shutdown().await.is_err());
    assert_eq!(host.opening.load(Ordering::SeqCst), 0);
    assert_eq!(host.closes.load(Ordering::SeqCst), 0);
    assert!(terminal.screen().is_none());
}
#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn ssh_fixture_matching_bash_and_zsh_keep_real_metadata_and_byte_io() {
    use fstty_core::models::ShellName;
    for expected in [ShellName::Bash, ShellName::Zsh] {
        let host = Arc::new(FakeHost {
            remote: Some(RemoteMetadata {
                home_path: "/fixture".into(),
                shell_name: Some(expected),
            }),
            ..Default::default()
        });
        let checked = crate::ssh_probe::CheckedShellHost {
            host: host.clone(),
            session: "approved".into(),
            expected,
        };
        let app = Workspace::new(Arc::new(checked), tokio::runtime::Handle::current(), false);
        let terminal = app.start(Open::Ssh("approved".into())).unwrap();
        eventually(|| terminal.snapshot().phase == Phase::Running).await;
        assert_eq!(terminal.snapshot().integration_shell, Some(expected));
        assert!(terminal.screen().is_some());
        terminal
            .input(TerminalInput::Write(vec![0, 255, 27]))
            .await
            .unwrap();
        eventually(|| !host.writes.lock().unwrap().is_empty()).await;
        assert_eq!(host.writes.lock().unwrap()[0], [0, 255, 27]);
        app.close_tab(terminal.id());
        terminal.closed().await.unwrap();
        app.shutdown().await.unwrap();
        assert_eq!(host.closes.load(Ordering::SeqCst), 1);
    }
}
#[cfg(feature = "sdk-next")]
#[tokio::test]
async fn ssh_fixture_preserves_cleanup_failure_alongside_shell_mismatch() {
    let host = Arc::new(FakeHost::default());
    host.fail_close.store(true, Ordering::SeqCst);
    let checked = crate::ssh_probe::CheckedShellHost {
        host: host.clone(),
        session: "approved".into(),
        expected: fstty_core::models::ShellName::Bash,
    };
    let app = Workspace::new(Arc::new(checked), tokio::runtime::Handle::current(), false);
    let terminal = app.start(Open::Ssh("approved".into())).unwrap();
    let error = terminal.closed().await.unwrap_err().to_string();
    assert!(error.contains("expected Bash"));
    assert!(error.contains("cleanup failed: fixture close error"));
    assert!(terminal.screen().is_none());
    assert!(app.shutdown().await.is_err());
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn file_connection_is_an_immutable_live_ssh_target_and_is_hidden_on_close() {
    let host = Arc::new(FakeHost {
        remote: Some(RemoteMetadata {
            home_path: "/home/fixture".into(),
            shell_name: None,
        }),
        ..Default::default()
    });
    let app = Workspace::new(host, tokio::runtime::Handle::current(), false);
    let t = app
        .restore(
            Uuid::new_v4(),
            Open::Ssh("saved-profile".into()),
            "dormant".into(),
            None,
        )
        .unwrap();
    assert!(t.file_connection().is_none());
    app.reconnect(t.id()).unwrap();
    eventually(|| {
        app.terminals().iter().any(|live| {
            live.id() == t.id()
                && !live.same_instance(&t)
                && live.snapshot().phase == Phase::Running
        })
    })
    .await;
    assert!(t.file_connection().is_none());
    let t = app
        .terminals()
        .into_iter()
        .find(|live| live.id() == t.id())
        .unwrap();
    let c = t.file_connection().unwrap();
    assert_eq!(c.target.tab, t.id());
    assert_eq!(Some(c.target.generation), t.generation());
    assert_eq!(c.target.connection, t.id().to_string());
    assert_ne!(c.target.connection, "saved-profile");
    assert_eq!(c.home, "/home/fixture");
    t.0.snapshot
        .send_modify(|s| s.directory = Some("/tmp".into()));
    assert_eq!(t.file_connection(), Some(c));
    t.request_close();
    assert!(t.file_connection().is_none());
    t.closed().await.unwrap();
    app.shutdown().await.unwrap();
}
#[tokio::test]
async fn local_terminal_never_exposes_a_remote_file_connection() {
    let host = Arc::new(FakeHost {
        local_token: Some("local".into()),
        remote: Some(RemoteMetadata {
            home_path: "/fake".into(),
            shell_name: None,
        }),
        ..Default::default()
    });
    let app = Workspace::new(host, tokio::runtime::Handle::current(), false);
    let t = app
        .start(crate::local(crate::LocalShell::Cmd, false))
        .unwrap();
    eventually(|| t.snapshot().phase == Phase::Running).await;
    assert!(t.file_connection().is_none());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn changing_remote_clipboard_policy_updates_running_and_new_sessions_without_rebuilding() {
    let host = Arc::new(FakeHost::default());
    let workspace = workspace(&host, true);
    let terminal = running(&workspace).await;
    let screen = terminal.screen().unwrap();
    {
        let mut s = screen.lock().unwrap();
        s.attach();
        s.set_active(true);
    }
    let generation = terminal.generation();
    let mut events = terminal.subscribe_view();
    for (index, allow) in [false, true, false].into_iter().enumerate() {
        workspace.set_remote_clipboard(allow);
        assert_eq!(workspace.remote_clipboard_allowed(), allow);
        let bytes = format!("\x1b]52;c;aGVsbG8=\x07\x1b]0;policy-{index}\x07");
        output(&host, &terminal)
            .data(bytes.as_bytes())
            .await
            .unwrap();
        eventually(|| terminal.snapshot().title == format!("policy-{index}")).await;
        if allow {
            let event = timeout(Duration::from_secs(1), events.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(event,ViewEvent::Clipboard{text,..}if text=="hello"));
        } else {
            assert!(events.try_recv().is_err());
        }
        assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
        assert_eq!(generation, terminal.generation());
    }
    workspace.shutdown().await.unwrap();
}
#[tokio::test]
async fn delayed_open_uses_latest_remote_clipboard_policy() {
    let host = Arc::new(FakeHost::default());
    host.open_gate.send_replace(false);
    let workspace = workspace(&host, true);
    let terminal = workspace.start(Open::Ssh("delayed".into())).unwrap();
    eventually(|| host.opening.load(Ordering::SeqCst) == 1).await;
    workspace.set_remote_clipboard(false);
    host.open_gate.send_replace(true);
    eventually(|| terminal.snapshot().phase == Phase::Running).await;
    let mut events = terminal.subscribe_view();
    {
        let s = terminal.screen().unwrap();
        let mut s = s.lock().unwrap();
        s.attach();
        s.set_active(true);
    }
    output(&host, &terminal)
        .data(b"\x1b]52;c;aGVsbG8=\x07\x1b]0;blocked\x07")
        .await
        .unwrap();
    eventually(|| terminal.snapshot().title == "blocked").await;
    assert!(events.try_recv().is_err());
    workspace.shutdown().await.unwrap();
}
