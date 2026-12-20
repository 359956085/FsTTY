//! Application-owned shared GUI file jobs. Workers and cleanup remain in the backend.
pub mod local_drop;
mod progress;
pub use progress::JobView;
pub const MAX_UPLOAD_ROOTS: usize = 256;
use crate::{
    models::{AppError, TransferConflictDecision, TransferJobSummary},
    remote_browser::Target,
};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
pub type FutureResult<'a, T> = Pin<Box<dyn Future<Output = Result<T, AppError>> + Send + 'a>>;
#[derive(Clone, Debug)]
pub enum Operation {
    Permissions {
        paths: Vec<String>,
        recursive: bool,
        file_patch: crate::models::PermissionPatch,
        directory_patch: crate::models::PermissionPatch,
    },
    Upload {
        directory: String,
        paths: Vec<String>,
    },
    Download {
        remote_path: String,
        local_path: String,
    },
    DownloadBatch {
        remote_paths: Vec<String>,
        local_directory: String,
    },
}
pub trait Store: Send + Sync + 'static {
    fn start(
        &self,
        target: Target,
        operation: Operation,
    ) -> FutureResult<'_, watch::Receiver<TransferJobSummary>>;
    fn acknowledge(&self, job: String) -> FutureResult<'_, ()>;
    fn control(
        &self,
        job: String,
        decision: Option<(String, TransferConflictDecision)>,
    ) -> FutureResult<'_, ()>;
}
pub struct Start {
    updates: watch::Receiver<Option<Result<TransferJobSummary, AppError>>>,
}
impl Start {
    pub fn result(&self) -> Option<Result<TransferJobSummary, AppError>> {
        self.updates.borrow().clone()
    }
    pub async fn wait(&mut self) -> Result<TransferJobSummary, AppError> {
        loop {
            let value = self.updates.borrow_and_update().clone();
            if let Some(result) = value {
                return result;
            }
            self.updates.changed().await.map_err(|_| {
                AppError::Internal(
                    "File job startup observer closed / 文件任务启动观察已关闭".into(),
                )
            })?;
        }
    }
}
struct Job {
    target: Target,
    updates: watch::Receiver<TransferJobSummary>,
    rate: progress::Rate,
    single_download: bool,
    refresh_due: bool,
    refresh_on_finish: bool,
    acknowledged: bool,
    busy: bool,
    error: Option<String>,
}
impl Job {
    fn take_refresh(&mut self) -> bool {
        if self.refresh_on_finish && self.updates.borrow().state.is_terminal() {
            self.refresh_on_finish = false;
            self.refresh_due = true;
        }
        std::mem::take(&mut self.refresh_due)
    }
}
#[derive(Default)]
struct State {
    jobs: HashMap<uuid::Uuid, Job>,
    starting: HashSet<uuid::Uuid>,
    reserved: HashSet<uuid::Uuid>,
}
/// A short GUI mutation shares the same per-tab admission gate as transfers.
/// The application worker holds this until its actual I/O future finishes.
pub struct Reservation {
    state: Arc<Mutex<State>>,
    tab: uuid::Uuid,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        self.state.lock().unwrap().reserved.remove(&self.tab);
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
    pub fn available(&self, target: &Target) -> bool {
        let s = self.state.lock().unwrap();
        !s.reserved.contains(&target.tab)
            && !s.starting.contains(&target.tab)
            && s.jobs
                .get(&target.tab)
                .is_none_or(|j| j.target != *target || j.updates.borrow().state.is_terminal())
    }
    pub fn reserve(&self, target: &Target) -> Result<Reservation, AppError> {
        let mut s = self.state.lock().unwrap();
        if s.reserved.contains(&target.tab)
            || s.starting.contains(&target.tab)
            || s.jobs
                .get(&target.tab)
                .is_some_and(|j| j.target == *target && !j.updates.borrow().state.is_terminal())
        {
            return Err(AppError::Busy(
                "This tab already has a file operation / 当前标签已有文件操作".into(),
            ));
        }
        s.reserved.insert(target.tab);
        Ok(Reservation {
            state: self.state.clone(),
            tab: target.tab,
        })
    }
    pub fn begin(&self, target: Target, operation: Operation) -> Result<Start, AppError> {
        let mut s = self.state.lock().unwrap();
        if s.reserved.contains(&target.tab)
            || s.starting.contains(&target.tab)
            || s.jobs
                .get(&target.tab)
                .is_some_and(|j| j.target == target && !j.updates.borrow().state.is_terminal())
        {
            return Err(AppError::Busy(
                "This tab already has a file job / 当前标签已有文件任务".into(),
            ));
        }
        let previous = s
            .jobs
            .get(&target.tab)
            .filter(|j| j.target == target && !j.acknowledged)
            .map(|j| j.updates.borrow().job_id.clone());
        s.starting.insert(target.tab);
        drop(s);
        let (tx, rx) = watch::channel(None);
        let store = self.store.clone();
        let state = self.state.clone();
        self.executor.spawn(async move {
            let single_download = matches!(operation, Operation::Download { .. });
            let refresh_on_finish = matches!(
                operation,
                Operation::Upload { .. } | Operation::Permissions { .. }
            );
            let result = async {
                if let Some(id) = previous {
                    store.acknowledge(id).await?;
                    // Admission stays exclusive until start finishes. Keep the old
                    // summary on failure but never acknowledge a removed worker twice.
                    if let Some(old) = state.lock().unwrap().jobs.get_mut(&target.tab) {
                        old.acknowledged = true;
                    }
                }
                store.start(target.clone(), operation).await
            }
            .await;
            let mut s = state.lock().unwrap();
            s.starting.remove(&target.tab);
            let result = match result {
                Ok(updates) => {
                    let summary = updates.borrow().clone();
                    // The browser can claim changes while acknowledgement or startup
                    // is pending. Carry only what remains at the actual handoff.
                    let refresh_due = s
                        .jobs
                        .get_mut(&target.tab)
                        .filter(|old| old.target == target)
                        .is_some_and(Job::take_refresh);
                    s.jobs.insert(
                        target.tab,
                        Job {
                            target,
                            updates,
                            rate: Default::default(),
                            single_download,
                            refresh_due,
                            refresh_on_finish,
                            acknowledged: false,
                            busy: false,
                            error: None,
                        },
                    );
                    Ok(summary)
                }
                Err(e) => Err(e),
            };
            drop(s);
            tx.send_replace(Some(result));
        });
        Ok(Start { updates: rx })
    }
    /// Claimed by the retained directory browser, not by a particular window.
    /// Even failed/cancelled workers may have committed some remote changes.
    pub fn take_remote_refresh(&self, target: &Target) -> bool {
        let mut state = self.state.lock().unwrap();
        state
            .jobs
            .get_mut(&target.tab)
            .filter(|job| &job.target == target)
            .is_some_and(Job::take_refresh)
    }
    pub fn single_download(&self, target: &Target) -> bool {
        self.state
            .lock()
            .unwrap()
            .jobs
            .get(&target.tab)
            .is_some_and(|j| &j.target == target && j.single_download)
    }
    /// Read the summary, controls and byte counters from the same worker generation.
    pub fn view(&self, target: &Target) -> Option<JobView> {
        let mut s = self.state.lock().unwrap();
        let starting = s.starting.contains(&target.tab);
        let j = s
            .jobs
            .get_mut(&target.tab)
            .filter(|j| &j.target == target)?;
        let summary = j.updates.borrow().clone();
        Some(JobView {
            fraction: progress::fraction(&summary),
            bytes_per_second: j.rate.sample(&summary, std::time::Instant::now()),
            summary,
            single_download: j.single_download,
            busy: starting || j.busy,
            error: j.error.clone(),
        })
    }
    pub fn job(&self, target: &Target) -> Option<(TransferJobSummary, bool, Option<String>)> {
        let s = self.state.lock().unwrap();
        s.jobs
            .get(&target.tab)
            .filter(|j| &j.target == target)
            .map(|j| {
                (
                    j.updates.borrow().clone(),
                    j.busy || s.starting.contains(&target.tab),
                    j.error.clone(),
                )
            })
    }
    pub fn prune(&self, live: &[uuid::Uuid]) {
        let mut s = self.state.lock().unwrap();
        let old = s
            .jobs
            .iter()
            .filter(|(id, j)| {
                !live.contains(id)
                    && !s.starting.contains(id)
                    && j.updates.borrow().state.is_terminal()
            })
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        let ids = old
            .into_iter()
            .filter_map(|id| {
                s.jobs
                    .remove(&id)
                    .filter(|j| !j.acknowledged)
                    .map(|j| j.updates.borrow().job_id.clone())
            })
            .collect::<Vec<_>>();
        drop(s);
        for id in ids {
            let store = self.store.clone();
            self.executor.spawn(async move {
                let _ = store.acknowledge(id).await;
            });
        }
    }
    pub fn control(
        &self,
        target: &Target,
        job_id: &str,
        conflict_id: Option<&str>,
        decision: Option<TransferConflictDecision>,
    ) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.starting.contains(&target.tab) {
            return false;
        }
        let Some(j) = s.jobs.get_mut(&target.tab).filter(|j| &j.target == target) else {
            return false;
        };
        let snapshot = j.updates.borrow().clone();
        if j.busy || snapshot.job_id != job_id || snapshot.state.is_terminal() {
            return false;
        }
        let decision = match decision {
            Some(d) => {
                let Some(id) = snapshot.conflict_id else {
                    return false;
                };
                if snapshot.state != crate::models::TransferJobState::WaitingForConflict
                    || id.is_empty()
                    || Some(id.as_str()) != conflict_id
                {
                    return false;
                }
                Some((id, d))
            }
            None => None,
        };
        j.busy = true;
        j.error = None;
        let target = target.clone();
        let id = job_id.to_owned();
        drop(s);
        let weak = Arc::downgrade(&self.state);
        let store = self.store.clone();
        self.executor.spawn(async move {
            let result = store.control(id.clone(), decision).await;
            let Some(state) = weak.upgrade() else { return };
            let mut s = state.lock().unwrap();
            if let Some(j) = s
                .jobs
                .get_mut(&target.tab)
                .filter(|j| j.target == target && j.updates.borrow().job_id == id)
            {
                j.busy = false;
                j.error = result.err().map(|e| e.to_string());
            }
        });
        true
    }
}

#[cfg(test)]
mod tests;
