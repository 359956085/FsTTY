//! FsTTY history persistence is independent of transport and view lifetimes.
use super::{Host, TerminalHandle, TerminalState};
use std::{
    io,
    sync::{Arc, Mutex, Weak},
};
use tokio::{sync::mpsc, task::JoinHandle};

struct Record {
    command: String,
    terminal: Weak<TerminalState>,
}
pub(super) struct Writer {
    sender: mpsc::Sender<Option<Record>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    closing: fstty_core::CloseCoordinator,
}
impl Writer {
    pub(super) fn new(host: Arc<dyn Host>, executor: &tokio::runtime::Handle) -> Arc<Self> {
        let (sender, mut receiver) = mpsc::channel::<Option<Record>>(128);
        let worker = executor.spawn(async move {
            while let Some(Some(record)) = receiver.recv().await {
                if let Err(error) = host.record_command(record.command).await {
                    if let Some(terminal) = record.terminal.upgrade() {
                        host.report_terminal_error(terminal.id, &error.to_string());
                        terminal
                            .snapshot
                            .send_modify(|s| s.issue = Some(error.to_string()));
                    } else {
                        host.report_terminal_error(uuid::Uuid::nil(), &error.to_string());
                    }
                }
            }
        });
        Arc::new(Self {
            sender,
            worker: Mutex::new(Some(worker)),
            closing: Default::default(),
        })
    }
    pub(super) async fn submit(
        &self,
        command: String,
        terminal: &TerminalHandle,
    ) -> io::Result<()> {
        self.sender
            .send(Some(Record {
                command,
                terminal: Arc::downgrade(&terminal.0),
            }))
            .await
            .map_err(|_| io::Error::other("Command history writer stopped"))
    }
    // Called only after all terminal workers have stopped submitting. Per-tab close
    // never waits for SQLite; application shutdown drains every accepted record.
    pub(super) async fn finish(self: &Arc<Self>) -> io::Result<()> {
        let writer = self.clone();
        self.closing
            .close(async move {
                let send = writer.sender.send(None).await;
                let worker = writer.worker.lock().unwrap().take();
                if let Some(worker) = worker {
                    worker.await.map_err(io::Error::other)?;
                }
                send.map_err(|_| io::Error::other("Command history writer stopped"))
            })
            .await
    }
    #[cfg(test)]
    pub(super) fn full(&self) -> bool {
        self.sender.capacity() == 0
    }
}
