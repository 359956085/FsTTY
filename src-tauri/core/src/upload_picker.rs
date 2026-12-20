//! Application-owned local mixed picker and upload observation. No UI or transport implementation.
pub use crate::file_tasks::FutureResult;
use crate::file_tasks::MAX_UPLOAD_ROOTS;
use crate::{
    models::{FileEntry, FileKind, LocalUploadDirectory, LocalUploadEntry, LocalUploadLocations},
    remote_browser::Target,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
pub trait Store: Send + Sync + 'static {
    fn locations(&self) -> FutureResult<'_, LocalUploadLocations>;
    fn list(&self, path: String) -> FutureResult<'_, LocalUploadDirectory>;
}
#[derive(Clone, Default)]
pub struct Status {
    pub revision: u64,
    pub row_token: u64,
    pub requested_path: Option<String>,
    pub open: bool,
    pub target: Option<Target>,
    pub remote: String,
    pub loading: bool,
    pub submitting: bool,
    pub locations: Vec<crate::models::LocalUploadLocation>,
    pub directory: Option<Arc<LocalUploadDirectory>>,
    pub selected: Vec<LocalUploadEntry>,
    pub error: Option<String>,
}
enum Navigation {
    Initial(u64, u64),
    Path,
    Folder { token: u64, double_click: bool },
}

#[derive(Default)]
struct State {
    status: Status,
    epoch: u64,
    request: u64,
    last_path: Option<String>,
    read_error: Option<String>,
    anchor: Option<String>,
    folder_click: Option<FolderClick>,
}

// The first ordinary click must take effect immediately. Keep the pre-click
// roots until we know whether this was the start of a folder double click.
struct FolderClick {
    path: String,
    before: Vec<LocalUploadEntry>,
}
fn limit_error() -> String {
    format!("At most {MAX_UPLOAD_ROOTS} roots / 最多选择 {MAX_UPLOAD_ROOTS} 项")
}

fn selectable(entry: &LocalUploadEntry) -> bool {
    matches!(entry.kind, FileKind::File | FileKind::Folder)
}

impl State {
    fn snapshot(&self) -> Status {
        let mut status = self.status.clone();
        // Editing the basket can clear a selection error, but it cannot
        // make a failed directory read succeed.
        if status.error.is_none() && !status.submitting {
            status.error.clone_from(&self.read_error);
        }
        status
    }

    fn active_directory(&self, token: u64) -> Option<Arc<LocalUploadDirectory>> {
        let status = &self.status;
        if !status.open || status.loading || status.submitting || status.row_token != token {
            return None;
        }
        status.directory.clone()
    }

    fn apply_selection(&mut self, entries: Vec<LocalUploadEntry>, folder: Option<&str>) -> bool {
        self.folder_click = None;
        let next = compact(entries);
        self.status.revision += 1;
        if next.len() > MAX_UPLOAD_ROOTS {
            self.status.error = Some(limit_error());
            return false;
        }
        let before = std::mem::replace(&mut self.status.selected, next);
        self.folder_click = folder.map(|path| FolderClick {
            path: path.into(),
            before,
        });
        self.status.error = None;
        true
    }

    fn dismiss(&mut self) {
        self.epoch += 1;
        self.request += 1;
        self.anchor = None;
        self.folder_click = None;
        self.read_error = None;
        self.status = Status {
            revision: self.status.revision + 1,
            target: self.status.target.take(),
            ..Default::default()
        };
    }
}

#[derive(Clone)]
pub struct Controller {
    state: Arc<Mutex<State>>,
    store: Arc<dyn Store>,
    executor: tokio::runtime::Handle,
    pub tasks: crate::file_tasks::Controller,
}
impl Controller {
    pub fn new(
        store: Arc<dyn Store>,
        tasks: crate::file_tasks::Controller,
        executor: tokio::runtime::Handle,
    ) -> Self {
        Self {
            state: Default::default(),
            tasks,
            store,
            executor,
        }
    }
    pub fn status(&self) -> Status {
        self.state.lock().unwrap().snapshot()
    }
    pub fn status_since(&self, revision: Option<u64>) -> Option<Status> {
        let s = self.state.lock().unwrap();
        (Some(s.status.revision) != revision).then(|| s.snapshot())
    }
    pub fn open(&self, target: Target, remote: String) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.status.open || !self.tasks.available(&target) {
            return false;
        }
        s.epoch += 1;
        s.request += 1;
        s.anchor = None;
        let epoch = s.epoch;
        let request = s.request;
        s.status = Status {
            revision: s.status.revision + 1,
            open: true,
            target: Some(target),
            remote,
            loading: true,
            ..Default::default()
        };
        drop(s);
        let weak = Arc::downgrade(&self.state);
        let store = self.store.clone();
        let executor = self.executor.clone();
        let tasks = self.tasks.clone();
        self.executor.spawn(async move {
            let result = store.locations().await;
            let Some(state) = weak.upgrade() else { return };
            let mut s = state.lock().unwrap();
            if s.epoch != epoch || !s.status.open {
                return;
            }
            match result {
                Ok(locations) => {
                    s.status.locations = locations.locations;
                    s.status.revision += 1;
                    if s.request != request {
                        return;
                    }
                    let path = s.last_path.clone().or(locations.initial_path);
                    s.status.loading = false;
                    if let Some(path) = path {
                        drop(s);
                        Controller {
                            state,
                            store,
                            executor,
                            tasks,
                        }
                        .navigate_at(path, Navigation::Initial(epoch, request));
                    } else {
                        s.status.error =
                            Some("Local home directory unavailable / 本地主目录不可用".into());
                    }
                }
                Err(e) => {
                    if s.request == request {
                        s.status.loading = false;
                        s.status.error = Some(e.to_string());
                        s.status.revision += 1;
                    }
                }
            }
        });
        true
    }
    pub fn navigate(&self, path: String) -> bool {
        self.navigate_at(path, Navigation::Path)
    }
    pub fn enter_folder(&self, path: String, token: u64, double_click: bool) -> bool {
        self.navigate_at(
            path,
            Navigation::Folder {
                token,
                double_click,
            },
        )
    }
    fn navigate_at(&self, path: String, source: Navigation) -> bool {
        let mut s = self.state.lock().unwrap();
        if !s.status.open || s.status.submitting {
            return false;
        }
        match source {
            Navigation::Initial(epoch, request) if (epoch, request) != (s.epoch, s.request) => {
                return false
            }
            Navigation::Folder {
                token,
                double_click,
            } => {
                if !s.active_directory(token).is_some_and(|d| {
                    d.entries
                        .iter()
                        .any(|e| e.path == path && e.kind == FileKind::Folder)
                }) {
                    return false;
                }
                // A single click replaced siblings and compacted descendants.
                // Undo both effects for browsing. Enter keeps explicit checks.
                if double_click {
                    if let Some(click) = s.folder_click.take().filter(|click| click.path == path) {
                        s.status.selected = click.before;
                    }
                    let folder = key(&path);
                    s.status.selected.retain(|e| key(&e.path) != folder);
                    s.anchor = None;
                }
            }
            _ => {}
        }
        s.folder_click = None;
        s.request += 1;
        let request = s.request;
        let epoch = s.epoch;
        s.read_error = None;
        s.status.requested_path = Some(path.clone());
        s.status.row_token = request;
        s.status.loading = true;
        s.status.error = None;
        s.status.revision += 1;
        drop(s);
        let weak = Arc::downgrade(&self.state);
        let store = self.store.clone();
        self.executor.spawn(async move {
            let result = store.list(path).await;
            let Some(state) = weak.upgrade() else { return };
            let mut s = state.lock().unwrap();
            if s.epoch != epoch || s.request != request || !s.status.open {
                return;
            }
            s.request += 1;
            s.status.row_token = s.request;
            s.status.loading = false;
            s.status.revision += 1;
            match result {
                Ok(d) => {
                    if s.status
                        .directory
                        .as_ref()
                        .is_none_or(|prev| prev.path != d.path)
                        || s.anchor.as_ref().is_some_and(|anchor| {
                            !d.entries.iter().any(|e| &e.path == anchor && selectable(e))
                        })
                    {
                        s.anchor = None;
                    }
                    s.last_path = Some(d.path.clone());
                    s.status.directory = Some(Arc::new(d));
                }
                Err(e) => s.read_error = Some(e.to_string()),
            }
        });
        true
    }
    pub fn close(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.status.submitting {
            return false;
        }
        s.dismiss();
        true
    }
    pub fn invalidate(&self, live: Option<&Target>) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.status.open && s.status.target.as_ref() != live {
            s.dismiss();
            true
        } else {
            false
        }
    }
    /// A read can finish before the view renders its rows. Input still belongs
    /// to the rendered directory, never to a newer one waiting to be displayed.
    pub fn directory_for_input(&self, token: u64) -> Option<Arc<LocalUploadDirectory>> {
        self.state.lock().unwrap().active_directory(token)
    }

    /// Ctrl navigation changes only the view's focus. As in the remote list,
    /// the first such move seeds Shift selection until an explicit pick replaces it.
    pub fn focus_only(&self, path: &str, token: u64) -> bool {
        let mut s = self.state.lock().unwrap();
        let Some(d) = s.active_directory(token) else {
            return false;
        };
        if !d.entries.iter().any(|e| e.path == path && selectable(e)) {
            return false;
        }
        s.folder_click = None;
        if s.anchor.is_none() {
            s.anchor = Some(path.into());
        }
        true
    }

    pub fn select_all(&self, token: u64) -> bool {
        let mut s = self.state.lock().unwrap();
        let Some(d) = s.active_directory(token) else {
            return false;
        };
        let mut next = s.status.selected.clone();
        next.extend(d.entries.iter().filter(|e| selectable(e)).cloned());
        if s.apply_selection(next, None) {
            s.anchor = None;
        }
        true
    }
    pub fn select(&self, path: &str, token: u64, ctrl: bool, shift: bool) -> bool {
        let mut s = self.state.lock().unwrap();
        let Some(d) = s.active_directory(token) else {
            return false;
        };
        let Some(index) = d
            .entries
            .iter()
            .position(|e| e.path == path && selectable(e))
        else {
            return false;
        };
        let mut next = s.status.selected.clone();
        if !ctrl && !next.is_empty() {
            let visible: HashSet<_> = d.entries.iter().map(|e| key(&e.path)).collect();
            next.retain(|e| !visible.contains(&key(&e.path)));
        }
        let anchor = s
            .anchor
            .as_ref()
            .filter(|_| shift)
            .and_then(|p| d.entries.iter().position(|e| &e.path == p));
        if let Some(a) = anchor {
            next.extend(
                d.entries[a.min(index)..=a.max(index)]
                    .iter()
                    .filter(|e| selectable(e))
                    .cloned(),
            );
        } else {
            let selected = key(path);
            if let Some(i) = next.iter().position(|e| key(&e.path) == selected) {
                next.remove(i);
            } else {
                next.push(d.entries[index].clone());
            }
        }
        let folder = (!ctrl && !shift && d.entries[index].kind == FileKind::Folder).then_some(path);
        if s.apply_selection(next, folder) && anchor.is_none() {
            s.anchor = Some(path.into());
        }
        true
    }
    pub fn remove(&self, path: Option<&str>) {
        let mut s = self.state.lock().unwrap();
        if !s.status.open || s.status.submitting {
            return;
        }
        s.folder_click = None;
        if s.status.error.as_ref().is_some_and(|e| e == &limit_error()) {
            s.status.error = None;
        }
        if let Some(p) = path {
            let removed = key(p);
            s.status.selected.retain(|e| key(&e.path) != removed)
        } else {
            s.status.selected.clear();
            s.anchor = None
        }
        s.status.revision += 1;
    }
    pub fn submit(&self, live: &Target) -> bool {
        let mut s = self.state.lock().unwrap();
        if !s.status.open
            || s.status.loading
            || s.status.submitting
            || s.status.target.as_ref() != Some(live)
            || s.status.selected.is_empty()
        {
            return false;
        }
        let target = live.clone();
        let epoch = s.epoch;
        let operation = crate::file_tasks::Operation::Upload {
            directory: s.status.remote.clone(),
            paths: s.status.selected.iter().map(|e| e.path.clone()).collect(),
        };
        let mut start = match self.tasks.begin(target, operation) {
            Ok(v) => v,
            Err(e) => {
                s.status.error = Some(e.to_string());
                s.status.revision += 1;
                return false;
            }
        };
        s.folder_click = None;
        s.status.submitting = true;
        s.status.error = None;
        s.status.revision += 1;
        drop(s);
        let weak = Arc::downgrade(&self.state);
        self.executor.spawn(async move {
            let result = start.wait().await;
            let Some(state) = weak.upgrade() else { return };
            let mut s = state.lock().unwrap();
            if s.epoch != epoch {
                return;
            }
            match result {
                Ok(_) => s.dismiss(),
                Err(e) => {
                    s.status.submitting = false;
                    s.status.error = Some(e.to_string());
                    s.status.revision += 1;
                }
            }
        });
        true
    }
}
pub fn key(path: &str) -> String {
    let s = path.replace('\\', "/");
    let s = s.trim_end_matches('/');
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s.into()
    }
}
pub fn compact(entries: Vec<LocalUploadEntry>) -> Vec<LocalUploadEntry> {
    let mut keyed: Vec<_> = entries.into_iter().map(|e| (key(&e.path), e)).collect();
    keyed.sort_by_key(|(k, _)| k.len());
    let mut seen = HashMap::new();
    let mut result = Vec::new();
    for (k, e) in keyed {
        // Shorter ancestors precede children. Only test complete path components.
        if seen.contains_key(&k)
            || k.match_indices('/')
                .any(|(i, _)| seen.get(&k[..i]) == Some(&true))
        {
            continue;
        }
        seen.insert(k, e.kind == FileKind::Folder);
        result.push(e);
    }
    result
}
pub fn selection_row(e: &LocalUploadEntry) -> FileEntry {
    FileEntry {
        name: e.name.clone(),
        path: e.path.clone(),
        kind: e.kind,
        size: e.size,
        modified_at: e.modified_at,
        permissions: String::new(),
        owner: String::new(),
        group: String::new(),
    }
}
#[cfg(test)]
mod tests;
