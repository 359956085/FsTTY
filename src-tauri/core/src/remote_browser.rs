//! Read-only GUI directory state. FsTTY owns connection identity and SFTP; no SDK or UI types.
pub mod drag;
pub mod navigation;
pub mod selection;
use crate::models::{AppError, FileEntry};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

/// An immutable selection snapshot. Tab reuse or reconnect must create a new target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub tab: Uuid,
    pub generation: u64,
    pub connection: String,
}
#[derive(Clone, Debug)]
pub struct Directory {
    /// Normalized absolute POSIX path returned by the existing SFTP service.
    pub path: String,
    pub entries: Vec<FileEntry>,
}
pub type DirectoryFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Directory, AppError>> + Send + 'a>>;
pub trait Store: Send + Sync + 'static {
    fn list(&self, target: Target, path: String) -> DirectoryFuture<'_>;
}
#[derive(Clone, Default)]
pub struct Status {
    pub revision: u64,
    pub target: Option<Target>,
    /// Failed navigation leaves the last successful directory and its rows together.
    pub directory: Option<Arc<Directory>>,
    pub pending_path: Option<String>,
    /// Keep a failed first navigation retryable even before a directory has loaded.
    pub requested_path: Option<String>,
    pub error: Option<AppError>,
}
impl Status {
    pub fn busy(&self) -> bool {
        self.pending_path.is_some()
    }
}
struct Request {
    sequence: u64,
    target: Target,
    path: String,
}
#[derive(Default)]
struct State {
    sequence: u64,
    worker_running: bool,
    reported_directory: Option<String>,
    queued: Option<Request>,
    refresh_after_read: bool,
    status: Status,
}
impl State {
    fn invalidate(&mut self) {
        self.sequence += 1;
        self.queued = None;
        self.refresh_after_read = false;
        self.status.pending_path = None;
    }
}
#[derive(Clone)]
pub struct Controller {
    state: Arc<Mutex<State>>,
    store: Arc<dyn Store>,
    executor: tokio::runtime::Handle,
}
impl Controller {
    pub fn new(store: Arc<dyn Store>, executor: tokio::runtime::Handle) -> Self {
        Self {
            state: Default::default(),
            store,
            executor,
        }
    }
    pub fn revision(&self) -> u64 {
        self.state.lock().unwrap().status.revision
    }
    pub fn status(&self) -> Status {
        self.state.lock().unwrap().status.clone()
    }
    /// Repeated UI synchronization must not reload the same target or reset its directory.
    pub fn bind(&self, target: Target, initial_path: String) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.status.target.as_ref() == Some(&target) {
            return false;
        }
        s.invalidate();
        s.status.target = Some(target.clone());
        s.reported_directory = None;
        s.status.directory = None;
        s.status.error = None;
        self.request(&mut s, target, initial_path);
        true
    }
    /// Collapsing/destroying a browser or losing its connection invalidates pending results.
    /// Discard queued reads and invalidate results. Let an in-flight SFTP read close its handle.
    /// Transfer/permission workers and the connection are untouched.
    pub fn clear(&self) {
        let mut s = self.state.lock().unwrap();
        s.invalidate();
        s.reported_directory = None;
        s.status = Status {
            revision: s.status.revision + 1,
            ..Default::default()
        };
    }
    /// Actions carry the identity captured by the displayed rows, never just a current index.
    pub fn navigate(&self, expected: &Target, path: String) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.status.target.as_ref() != Some(expected) {
            return false;
        }
        self.request(&mut s, expected.clone(), path);
        true
    }
    /// Follow a newly reported live terminal directory, never a remembered prior-process hint.
    /// A repeated report must not undo manual browsing or retry failed SFTP on every UI frame.
    pub fn report_directory(&self, expected: &Target, path: &str) -> bool {
        if !crate::workspace_state::valid_directory(path, false) {
            return false;
        }
        let mut s = self.state.lock().unwrap();
        if s.status.target.as_ref() != Some(expected)
            || s.reported_directory.as_deref() == Some(path)
        {
            return false;
        }
        s.reported_directory = Some(path.into());
        if s.status.requested_path.as_deref() == Some(path) {
            return false;
        }
        self.request(&mut s, expected.clone(), path.into());
        true
    }
    pub fn refresh(&self, expected: &Target) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.status.target.as_ref() != Some(expected) {
            return false;
        }
        let Some(path) = s.status.requested_path.clone() else {
            return false;
        };
        self.request(&mut s, expected.clone(), path);
        true
    }
    /// A finished remote write must not retry failed navigation or override
    /// a newer path. A queued read already sees the change when it starts.
    pub fn refresh_after_change(&self, expected: &Target) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.status.target.as_ref() != Some(expected) || s.status.error.is_some() {
            return false;
        }
        if s.status.busy() {
            s.refresh_after_read = s.queued.is_none();
            return true;
        }
        let Some(path) = s.status.directory.as_ref().map(|d| d.path.clone()) else {
            return false;
        };
        self.request(&mut s, expected.clone(), path);
        true
    }
    fn request(&self, s: &mut State, target: Target, path: String) {
        s.invalidate();
        s.status.pending_path = Some(path.clone());
        s.status.requested_path = Some(path.clone());
        s.status.error = None;
        s.status.revision += 1;
        s.queued = Some(Request {
            sequence: s.sequence,
            target,
            path,
        });
        if s.worker_running {
            return;
        }
        s.worker_running = true;
        // One read plus one latest request. Never abort SFTP read_dir after OPENDIR:
        // the service must finish its CLOSE even if the UI goes away mid-request.
        let weak = Arc::downgrade(&self.state);
        let store = self.store.clone();
        self.executor.spawn(async move {
            loop {
                let request = {
                    let Some(state) = weak.upgrade() else { return };
                    let mut s = state.lock().unwrap();
                    let Some(request) = s.queued.take() else {
                        s.worker_running = false;
                        return;
                    };
                    request
                };
                let result = store
                    .list(request.target.clone(), request.path.clone())
                    .await;
                // No strong state/Controller is held across the read. The last view owner
                // can disappear; the current read drains, and no queued read is started.
                let Some(state) = weak.upgrade() else { return };
                let mut s = state.lock().unwrap();
                if s.sequence == request.sequence
                    && s.status.target.as_ref() == Some(&request.target)
                {
                    // Drain the original read before refreshing. Keep the last
                    // committed rows until the fresh snapshot is available.
                    if std::mem::take(&mut s.refresh_after_read) && result.is_ok() {
                        s.queued = Some(request);
                        continue;
                    }
                    s.status.pending_path = None;
                    s.status.revision += 1;
                    match result {
                        Ok(directory) => s.status.directory = Some(Arc::new(directory)),
                        Err(error) => s.status.error = Some(error),
                    }
                }
            }
        });
    }
}
#[cfg(test)]
mod tests;
