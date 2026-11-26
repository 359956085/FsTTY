//! Controlled Git Bash/ConPTY substitution. This is not an SSH-server acceptance test.
use crate::{
    local,
    runtime::{Host, Open, Opened, RemoteMetadata, TerminalInput, Workspace},
    LocalShell, NativeHost,
};
use fstty_core::{models::ShellName, remote_shell::Status, TerminalOutputSender};
use slint_term_core::TerminalSize;
use slint_term_transport::async_trait;
use std::{
    collections::VecDeque,
    io,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
pub(super) struct ShellHost {
    transport: NativeHost,
    store: NativeHost,
    id: Mutex<Option<String>>,
    hooks: AtomicUsize,
    commands: Mutex<Vec<String>>,
    inputs: Mutex<Vec<Vec<u8>>>,
    trace: Arc<Mutex<Trace>>,
    relay: Mutex<Option<tokio::task::JoinHandle<()>>>,
}
struct Trace {
    started: std::time::Instant,
    sequence: u64,
    events: VecDeque<(u64, u128, String, usize, Vec<u8>)>,
}
impl Default for Trace {
    fn default() -> Self {
        Self {
            started: std::time::Instant::now(),
            sequence: 0,
            events: VecDeque::new(),
        }
    }
}
impl Trace {
    fn record(&mut self, kind: &str, data: &[u8]) {
        self.sequence += 1;
        if self.events.len() == 512 {
            self.events.pop_front();
        }
        self.events.push_back((
            self.sequence,
            self.started.elapsed().as_micros(),
            kind.into(),
            data.len(),
            data[..data.len().min(4096)].to_vec(),
        ));
    }
    fn text(&self) -> String {
        use std::fmt::Write;
        let mut out = format!(
            "# seq\tmicroseconds\tkind\toriginal_bytes\thex_prefix(max4096); retained={} of {}\n",
            self.events.len(),
            self.sequence
        );
        for (seq, time, kind, len, data) in &self.events {
            write!(&mut out, "{seq}\t{time}\t{kind}\t{len}\t").unwrap();
            for byte in data {
                write!(&mut out, "{byte:02x}").unwrap();
            }
            out.push('\n');
        }
        out
    }
}
impl ShellHost {
    pub(super) fn fixture(store: &NativeHost, data: &std::path::Path) -> Arc<Self> {
        Arc::new(Self {
            transport: store.with_isolated_data(data.join("controlled-host")),
            store: store.clone(),
            id: Mutex::new(None),
            hooks: AtomicUsize::new(0),
            commands: Mutex::new(vec![]),
            inputs: Mutex::new(vec![]),
            trace: Default::default(),
            relay: Default::default(),
        })
    }
    pub(super) fn save_trace(&self, data: &std::path::Path) -> io::Result<()> {
        std::fs::write(
            data.join("fixture-shell-io.tsv"),
            self.trace.lock().unwrap().text(),
        )
    }
    pub(super) fn connection_id(&self) -> String {
        self.id.lock().unwrap().clone().expect("fixture opened")
    }
    pub(super) async fn accepted_inputs(&self) -> io::Result<Vec<String>> {
        let mut all = vec![];
        let mut cursor = None;
        loop {
            let page = self
                .transport
                .list_command_history("FSTTY_INPUT_".into(), cursor)
                .await
                .map_err(io::Error::other)?;
            all.extend(page.entries.into_iter().map(|e| e.command));
            if !page.has_more {
                return Ok(all);
            }
            cursor = page.older_cursor;
            if cursor.is_none() {
                return Err(io::Error::other("missing history cursor"));
            }
        }
    }
    pub(super) fn input_trace(&self) -> Vec<Vec<u8>> {
        self.inputs.lock().unwrap().clone()
    }
    pub(super) fn hook_count(&self) -> usize {
        self.hooks.load(Ordering::SeqCst)
    }
}
#[async_trait]
impl Host for ShellHost {
    fn report_terminal_error(&self, _: uuid::Uuid, message: &str) {
        self.store
            .report_terminal_error("controlled-shell", message);
    }
    async fn open(
        &self,
        _: Open,
        runtime: uuid::Uuid,
        output: TerminalOutputSender,
    ) -> io::Result<Opened> {
        let Open::Quick(session) = local(LocalShell::GitBash, false) else {
            unreachable!()
        };
        let (tee, mut receiver) = fstty_core::terminal_channel();
        let trace = self.trace.clone();
        *self.relay.lock().unwrap() = Some(tokio::spawn(async move {
            while let Some(message) = receiver.recv().await {
                if let fstty_core::TerminalOutput::Data(bytes) = &message {
                    trace.lock().unwrap().record("out", bytes);
                }
                let ended = !matches!(message, fstty_core::TerminalOutput::Data(_));
                if output.send(message).await.is_err() || ended {
                    break;
                }
            }
        }));
        let c = self
            .transport
            .open_local(session, runtime.to_string(), tee)
            .await
            .map_err(io::Error::other)?;
        let local_token = c.local.as_ref().and_then(|l| {
            l.highlight
                .as_ref()
                .map(|i| i.token.clone())
                .or_else(|| l.history.as_ref().map(|i| i.token.clone()))
                .or_else(|| l.commands.as_ref().map(|i| i.token.clone()))
        });
        *self.id.lock().unwrap() = Some(c.connection_id.clone());
        Ok(Opened {
            connection: c.connection_id,
            title: "Controlled Bash".into(),
            local_token,
            local: false,
            remote: Some(RemoteMetadata {
                home_path: "/".into(),
                shell_name: Some(ShellName::Bash),
            }),
        })
    }
    async fn write(&self, id: &str, bytes: Vec<u8>) -> io::Result<()> {
        self.trace.lock().unwrap().record("in", &bytes);
        {
            let mut inputs = self.inputs.lock().unwrap();
            if inputs.len() < 128 {
                inputs.push(bytes.clone());
            }
        }
        if bytes
            .windows(b"__fstty_cwd_".len())
            .any(|w| w == b"__fstty_cwd_")
        {
            self.hooks.fetch_add(1, Ordering::SeqCst);
        }
        self.transport
            .write(id, bytes)
            .await
            .map_err(io::Error::other)
    }
    async fn resize(&self, id: &str, size: TerminalSize) -> io::Result<()> {
        self.trace
            .lock()
            .unwrap()
            .record(&format!("resize:{}:{}", size.cols(), size.rows()), &[]);
        self.transport
            .resize(id, size.cols().into(), size.rows().into())
            .await
            .map_err(io::Error::other)
    }
    async fn close(&self, id: &str) -> io::Result<()> {
        self.transport.close(id).await.map_err(io::Error::other)
    }
    async fn shutdown(&self) {
        self.transport.shutdown().await;
        let relay = self.relay.lock().unwrap().take();
        if let Some(mut relay) = relay {
            if tokio::time::timeout(Duration::from_millis(500), &mut relay)
                .await
                .is_err()
            {
                relay.abort();
                let _ = relay.await;
            }
        }
    }
    async fn record_command(&self, command: String) -> io::Result<()> {
        self.commands.lock().unwrap().push(command.clone());
        self.store
            .record_remote_command(command)
            .await
            .map_err(io::Error::other)
    }
}
async fn until(mut f: impl FnMut() -> bool) -> io::Result<()> {
    tokio::time::timeout(Duration::from_secs(15), async {
        while !f() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .map_err(io::Error::other)
}
pub async fn run(
    store: &NativeHost,
    executor: tokio::runtime::Handle,
) -> Result<(), Box<dyn std::error::Error>> {
    let data = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|a| a[0] == "--data-dir")
        .map(|a| PathBuf::from(&a[1]))
        .unwrap();
    let host = ShellHost::fixture(store, &data);
    let app = Workspace::new(host.clone(), executor, false);
    let terminal = app.start(Open::Ssh("controlled-bash".into()))?;
    let result = async {
        crate::wait_running(&terminal).await?;
        until(|| terminal.snapshot().local_history_control).await?;
        assert_eq!(host.hooks.load(Ordering::SeqCst), 0);
        assert_eq!(terminal.snapshot().remote_shell, Status::Waiting);
        // The harness owns this Bash process. Production never synthesizes readiness from prompt text.
        let id = host.id.lock().unwrap().clone().unwrap();
        let mut ready = br"printf '\033]133;B\007'".to_vec();
        ready.push(b'\r');
        host.transport
            .write(&id, ready)
            .await
            .map_err(io::Error::other)?;
        until(|| terminal.snapshot().remote_shell == Status::Managed).await?;
        assert_eq!(host.hooks.load(Ordering::SeqCst), 1);
        let target = data.join("remote directory 中文");
        std::fs::create_dir_all(&target)?;
        let windows = std::fs::canonicalize(&target)?
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches("//?/")
            .to_owned();
        let destination = format!("/{}/{}", windows[..1].to_lowercase(), &windows[3..]);
        let quoted = destination.replace('\'', "'\\''");
        let command = format!("cd -- '{quoted}'; echo FSTTY_CONTROLLED_REMOTE_OK");
        terminal
            .input(TerminalInput::Write(format!("{command}\r").into_bytes()))
            .await?;
        crate::wait_text(&terminal, "FSTTY_CONTROLLED_REMOTE_OK").await?;
        until(|| {
            terminal.snapshot().directory.as_deref() == Some(destination.as_str())
                && host.commands.lock().unwrap().contains(&command)
        })
        .await?;
        let mut layout = fstty_core::workspace_state::Preferences::default();
        layout.tabs.push(terminal.restore_reference());
        layout.active = Some(terminal.id().to_string());
        store.save_native_layout(layout).await?;
        let saved = store.native_layout()?;
        assert_eq!(
            saved.tabs[0].last_directory.as_deref(),
            Some(destination.as_str())
        );
        let history = store
            .list_command_history("FSTTY_CONTROLLED_REMOTE_OK".into(), None)
            .await?;
        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.entries[0].command, command);
        assert!(host
            .commands
            .lock()
            .unwrap()
            .iter()
            .all(|c| !c.contains("__fstty_cwd_") && !c.contains("fstty-ready:")));
        let screen = terminal.screen().unwrap();
        let generation = terminal.generation();
        screen
            .lock()
            .unwrap()
            .detach(slint_term_core::HistoryPool::shared());
        terminal
            .input(TerminalInput::Write(
                b"echo FSTTY_CONTROLLED_HIDDEN\r".to_vec(),
            ))
            .await?;
        crate::wait_text(&terminal, "FSTTY_CONTROLLED_HIDDEN").await?;
        until(|| {
            host.commands
                .lock()
                .unwrap()
                .iter()
                .any(|s| s == "echo FSTTY_CONTROLLED_HIDDEN")
        })
        .await?;
        screen.lock().unwrap().attach();
        assert_eq!(terminal.generation(), generation);
        assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
        assert_eq!(host.hooks.load(Ordering::SeqCst), 1);
        Ok::<_, Box<dyn std::error::Error>>(())
    }
    .await;
    let cleanup = app.shutdown().await;
    result?;
    cleanup?;
    println!("controlled Shell: actual Git Bash/ConPTY with separate local-history store; explicit fixture prompt marker; one managed hook; authenticated ready ack; Chinese/space directory persisted in independent layout data; actual command persisted once; hook filtered; output and history without a view; same screen/generation and no reinjection. This is a local transport substitute, not SSH/Broker/UAC acceptance.");
    Ok(())
}

#[cfg(test)]
mod trace_tests {
    use super::Trace;
    #[test]
    fn diagnostic_trace_is_bounded_and_keeps_total_lengths() {
        let mut trace = Trace::default();
        for _ in 0..513 {
            trace.record("out", &vec![0x65; 4097]);
        }
        assert_eq!(trace.sequence, 513);
        assert_eq!(trace.events.len(), 512);
        let first = trace.events.front().unwrap();
        assert_eq!(first.0, 2);
        assert_eq!(first.3, 4097);
        assert_eq!(first.4, vec![0x65; 4096]);
        assert!(trace.text().starts_with(
            "# seq\tmicroseconds\tkind\toriginal_bytes\thex_prefix(max4096); retained=512 of 513\n"
        ));
    }
    #[test]
    fn diagnostic_trace_preserves_binary_bytes_and_event_order() {
        let mut trace = Trace::default();
        trace.record("in", &[0, 0x80, 0xff, 13]);
        trace.record("resize:64:31", &[]);
        trace.record("out", b"e");
        let text = trace.text();
        let rows = text
            .lines()
            .skip(1)
            .map(|r| r.split('\t').collect::<Vec<_>>())
            .collect::<Vec<_>>();
        assert_eq!(&rows[0][2..], &["in", "4", "0080ff0d"]);
        assert_eq!(&rows[1][2..], &["resize:64:31", "0", ""]);
        assert_eq!(&rows[2][2..], &["out", "1", "65"]);
        assert!(rows
            .windows(2)
            .all(|p| p[0][1].parse::<u128>().unwrap() <= p[1][1].parse::<u128>().unwrap()));
    }
}
