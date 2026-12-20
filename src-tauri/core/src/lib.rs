//! UI-independent contracts shared by the native desktop and existing service adapters.
pub mod appearance;
pub mod file_tasks;
pub mod font_input;
pub mod history;
pub mod history_management;
pub mod mcp_command_policy;
pub mod models;
pub mod native_lifecycle;
pub mod remote_browser;
pub mod remote_shell;
pub mod settings_service;
pub mod shortcuts;
pub mod upload_picker;
pub mod window_preferences;

use std::{future::Future, io, sync::Arc};
use tokio::sync::{mpsc, watch};

pub const TERMINAL_FRAME_BYTES: usize = 16 * 1024;
pub const TERMINAL_QUEUE_FRAMES: usize = 64;

#[derive(Debug)]
pub enum TerminalOutput {
    Data(Vec<u8>),
    Exited(Option<u32>),
    Error(String),
}

#[derive(Clone)]
pub struct TerminalOutputSender(mpsc::Sender<TerminalOutput>);

pub fn terminal_channel() -> (TerminalOutputSender, mpsc::Receiver<TerminalOutput>) {
    let (sender, receiver) = mpsc::channel(TERMINAL_QUEUE_FRAMES);
    (TerminalOutputSender(sender), receiver)
}

impl TerminalOutputSender {
    pub async fn data(&self, bytes: &[u8]) -> io::Result<()> {
        for chunk in bytes.chunks(TERMINAL_FRAME_BYTES) {
            self.send(TerminalOutput::Data(chunk.to_vec())).await?;
        }
        Ok(())
    }

    pub async fn send(&self, event: TerminalOutput) -> io::Result<()> {
        self.0
            .send(event)
            .await
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

type CloseResult = Result<(), Arc<io::Error>>;

/// One driver per connection. All observers wait on the same cleanup result.
#[derive(Clone, Default)]
pub struct CloseCoordinator {
    state: Arc<tokio::sync::Mutex<Option<watch::Receiver<Option<CloseResult>>>>>,
}

struct Completion(watch::Sender<Option<CloseResult>>);
impl Drop for Completion {
    fn drop(&mut self) {
        if self.0.borrow().is_none() {
            self.0.send_replace(Some(Err(Arc::new(io::Error::other(
                "connection cleanup interrupted",
            )))));
        }
    }
}

impl CloseCoordinator {
    pub async fn close(
        &self,
        cleanup: impl Future<Output = io::Result<()>> + Send + 'static,
    ) -> io::Result<()> {
        let mut result = {
            let mut state = self.state.lock().await;
            state
                .get_or_insert_with(|| {
                    let (sender, receiver) = watch::channel(None);
                    tokio::spawn(async move {
                        let completion = Completion(sender);
                        completion
                            .0
                            .send_replace(Some(cleanup.await.map_err(Arc::new)));
                    });
                    receiver
                })
                .clone()
        };
        loop {
            if let Some(done) = result.borrow_and_update().clone() {
                return done.map_err(|error| io::Error::new(error.kind(), error));
            }
            result
                .changed()
                .await
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::time::{timeout, Duration};

    #[tokio::test]
    async fn output_is_binary_ordered_and_bounded() {
        let (sender, mut receiver) = terminal_channel();
        let bytes = [0, 255, 27, 0xc3, 0xa9].repeat(256 * 1024);
        let expected = bytes.clone();
        let task = tokio::spawn(async move { sender.data(&bytes).await });
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        let mut actual = Vec::new();
        while let Some(TerminalOutput::Data(data)) = receiver.recv().await {
            assert!(data.len() <= TERMINAL_FRAME_BYTES);
            actual.extend(data);
        }
        task.await.unwrap().unwrap();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn close_driver_survives_cancelled_waiter_and_reports_same_error() {
        let coordinator = CloseCoordinator::default();
        let count = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(tokio::sync::Notify::new());
        let gate = release.clone();
        let calls = count.clone();
        assert!(timeout(
            Duration::from_millis(20),
            coordinator.close(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                gate.notified().await;
                Err(io::ErrorKind::PermissionDenied.into())
            })
        )
        .await
        .is_err());
        release.notify_one();
        let error = coordinator
            .close(async { panic!("second driver must not execute") })
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }
}

pub mod catalogue;
pub mod committed;

pub mod session_editor;

pub mod desktop_actions;
pub mod download;

pub mod workspace_actions;

pub mod workspace_state;

pub mod permission_editor;

pub mod device_panel;

pub mod general_settings;

pub mod credential_management;

pub mod about;

pub mod startup;

pub mod mcp_permissions;

pub mod policy_editor;
pub mod policy_files;

pub mod mcp_transport;

pub mod agent_setup;
pub mod file_edit;
