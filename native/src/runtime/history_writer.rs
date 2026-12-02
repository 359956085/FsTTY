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
    worker: Mutex<Option<JoinHandle<io::Result<()>>>>,
    closing: fstty_core::CloseCoordinator,
    #[cfg(test)]
    submitting: std::sync::atomic::AtomicUsize,
}
impl Writer {
    pub(super) fn new(host: Arc<dyn Host>, executor: &tokio::runtime::Handle) -> Arc<Self> {
        let (sender, mut receiver) = mpsc::channel::<Option<Record>>(128);
        let worker = executor.spawn(async move {
            let mut failed = 0usize;
            while let Some(Some(record)) = receiver.recv().await {
                if let Err(error) = host.record_command(record.command).await {
                    failed = failed.saturating_add(1);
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
            if failed == 0 {
                Ok(())
            } else {
                Err(io::Error::other(format!(
                    "failed to persist {failed} record(s)"
                )))
            }
        });
        Arc::new(Self {
            sender,
            worker: Mutex::new(Some(worker)),
            closing: Default::default(),
            #[cfg(test)]
            submitting: Default::default(),
        })
    }
    pub(super) async fn submit(
        &self,
        command: String,
        terminal: &TerminalHandle,
    ) -> io::Result<()> {
        #[cfg(test)]
        let _submission = {
            self.submitting
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Submission(&self.submitting)
        };
        self.sender
            .send(Some(Record {
                command,
                terminal: Arc::downgrade(&terminal.0),
            }))
            .await
            .map_err(|_| io::Error::other("Command history writer stopped"))
    }
    // Called only after all terminal workers have stopped submitting. Per-tab close
    // never waits for SQLite; shutdown attempts every accepted record and retains failures.
    // A later successful write cannot repair an earlier dropped record.
    pub(super) async fn finish(self: &Arc<Self>) -> io::Result<()> {
        let writer = self.clone();
        self.closing
            .close(async move {
                let send = writer.sender.send(None).await;
                let worker = writer.worker.lock().unwrap().take();
                if let Some(worker) = worker {
                    worker.await.map_err(io::Error::other)??;
                }
                send.map_err(|_| io::Error::other("Command history writer stopped"))
            })
            .await
    }
    #[cfg(test)]
    pub(super) fn blocked(&self) -> bool {
        self.full() && self.submitting.load(std::sync::atomic::Ordering::SeqCst) > 0
    }
    #[cfg(test)]
    pub(super) fn full(&self) -> bool {
        self.sender.capacity() == 0
    }
}

#[cfg(test)]
struct Submission<'a>(&'a std::sync::atomic::AtomicUsize);
#[cfg(test)]
impl Drop for Submission<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}
