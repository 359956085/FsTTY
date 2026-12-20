//! GUI permission drafts. Reads and jobs stay in FsTTY, not the terminal SDK.
use crate::{
    file_tasks::{self, FutureResult},
    models::{AppError, FileKind, PermissionPatch, RemotePermissionEntry},
    remote_browser::Target,
};
use std::sync::{Arc, Mutex};
pub trait Store: Send + Sync + 'static {
    fn read(
        &self,
        target: Target,
        paths: Vec<String>,
    ) -> FutureResult<'_, Vec<RemotePermissionEntry>>;
}
#[derive(Clone, Default)]
pub struct Draft {
    pub patch: PermissionPatch,
    pub octal: String,
    pub invalid: bool,
}
impl Draft {
    pub fn bit(&self, entries: &[RemotePermissionEntry], kind: FileKind, bit: u32) -> Option<bool> {
        if self.patch.mask & bit != 0 {
            return Some(self.patch.value & bit != 0);
        }
        let modes = entries.iter().filter(|e| e.kind == kind).map(|e| e.mode);
        let mut value = None;
        for mode in modes {
            let next = mode.map(|v| v & bit != 0)?;
            if value.is_some_and(|v| v != next) {
                return None;
            }
            value = Some(next);
        }
        value
    }
    pub fn common(&self, entries: &[RemotePermissionEntry], kind: FileKind) -> Option<String> {
        let mut mode = 0;
        for bit in [0o400, 0o200, 0o100, 0o40, 0o20, 0o10, 4, 2, 1] {
            if self.bit(entries, kind, bit)? {
                mode |= bit
            }
        }
        Some(format!("{mode:03o}"))
    }
    fn edit_octal(&mut self, text: String) {
        self.octal = text;
        self.invalid = !self.octal.is_empty()
            && (self.octal.len() != 3 || !self.octal.bytes().all(|b| (b'0'..=b'7').contains(&b)));
        if self.octal.is_empty() {
            self.patch = PermissionPatch::default()
        } else if !self.invalid {
            self.patch = PermissionPatch {
                mask: 0o777,
                value: u32::from_str_radix(&self.octal, 8).expect("validated octal"),
            }
        }
    }
    fn edit_bit(&mut self, bit: u32, on: bool) {
        self.octal.clear();
        self.invalid = false;
        self.patch.mask |= bit;
        if on {
            self.patch.value |= bit
        } else {
            self.patch.value &= !bit
        }
    }
    fn changed(&self, entries: &[RemotePermissionEntry], kind: FileKind, recursive: bool) -> bool {
        !self.invalid
            && self.patch.mask != 0
            && (recursive
                || entries.iter().any(|e| {
                    e.kind == kind
                        && e.mode
                            .is_none_or(|m| (m ^ self.patch.value) & self.patch.mask != 0)
                }))
    }
}
#[derive(Clone, Default)]
pub struct Status {
    pub revision: u64,
    pub open: bool,
    pub loading: bool,
    pub submitting: bool,
    pub target: Option<Target>,
    pub paths: Vec<String>,
    pub entries: Vec<RemotePermissionEntry>,
    pub recursive: bool,
    pub files: Draft,
    pub directories: Draft,
    pub error: Option<String>,
}
impl Status {
    pub fn has_directories(&self) -> bool {
        self.entries.iter().any(|e| e.kind == FileKind::Folder)
    }
    pub fn can_apply(&self) -> bool {
        self.open
            && !self.loading
            && !self.submitting
            && !self.entries.is_empty()
            && !self.files.invalid
            && !self.directories.invalid
            && (self
                .files
                .changed(&self.entries, FileKind::File, self.recursive)
                || self
                    .directories
                    .changed(&self.entries, FileKind::Folder, self.recursive))
    }
}
#[derive(Default)]
struct State {
    epoch: u64,
    status: Status,
}
#[derive(Clone)]
pub struct Controller {
    state: Arc<Mutex<State>>,
    store: Arc<dyn Store>,
    tasks: file_tasks::Controller,
    executor: tokio::runtime::Handle,
}
impl Controller {
    pub fn new(
        store: Arc<dyn Store>,
        tasks: file_tasks::Controller,
        executor: tokio::runtime::Handle,
    ) -> Self {
        Self {
            state: Default::default(),
            store,
            tasks,
            executor,
        }
    }
    pub fn status(&self) -> Status {
        self.state.lock().unwrap().status.clone()
    }
    pub fn open(&self, target: Target, paths: Vec<String>) -> Result<(), AppError> {
        if paths.is_empty()
            || paths.len() > 256
            || paths
                .iter()
                .any(|p| !p.starts_with('/') || p.len() > 4096 || p.chars().any(char::is_control))
        {
            return Err(AppError::Validation(
                "Invalid permission paths / 权限路径无效".into(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        let paths = paths
            .into_iter()
            .filter(|p| seen.insert(p.clone()))
            .collect();
        let mut s = self.state.lock().unwrap();
        if s.status.open || !self.tasks.available(&target) {
            return Err(AppError::Busy(
                "File operation already active / 文件操作正在进行".into(),
            ));
        }
        s.epoch += 1;
        let revision = s.status.revision + 1;
        s.status = Status {
            open: true,
            target: Some(target),
            paths,
            revision,
            ..Default::default()
        };
        drop(s);
        self.reload();
        Ok(())
    }
    pub fn reload(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        if !s.status.open || s.status.submitting || s.status.loading {
            return false;
        }
        s.epoch += 1;
        let epoch = s.epoch;
        let target = s.status.target.clone().unwrap();
        let paths = s.status.paths.clone();
        s.status.loading = true;
        s.status.entries.clear();
        s.status.files = Draft::default();
        s.status.directories = Draft::default();
        s.status.recursive = false;
        s.status.error = None;
        s.status.revision += 1;
        drop(s);
        let weak = Arc::downgrade(&self.state);
        let store = self.store.clone();
        self.executor.spawn(async move {
            let result = store.read(target, paths.clone()).await;
            let Some(state) = weak.upgrade() else { return };
            let mut s = state.lock().unwrap();
            if s.epoch != epoch || !s.status.open {
                return;
            }
            s.status.loading = false;
            s.status.revision += 1;
            match result {
                Ok(entries)
                    if entries.len() == paths.len()
                        && entries.iter().zip(&paths).all(|(e, p)| &e.path == p) =>
                {
                    s.status.entries = entries
                }
                Ok(_) => {
                    s.status.error =
                        Some("Permission read returned different items / 权限读取结果不匹配".into())
                }
                Err(e) => s.status.error = Some(e.to_string()),
            }
        });
        true
    }
    pub fn close(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.status.submitting {
            return false;
        }
        s.epoch += 1;
        s.status.open = false;
        s.status.revision += 1;
        true
    }
    pub fn bind(&self, live: Option<&Target>) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.status.open && s.status.target.as_ref() != live {
            s.epoch += 1;
            s.status.open = false;
            s.status.revision += 1;
            return false;
        }
        true
    }
    pub fn recursive(&self, on: bool) {
        let mut s = self.state.lock().unwrap();
        if editable(&s) && s.status.has_directories() && s.status.recursive != on {
            s.status.recursive = on;
            s.status.files = Draft::default();
            s.status.directories = Draft::default();
            s.status.revision += 1
        }
    }
    pub fn bit(&self, folder: bool, bit: u32, on: bool) {
        if ![0o400, 0o200, 0o100, 0o40, 0o20, 0o10, 4, 2, 1].contains(&bit) {
            return;
        }
        let mut s = self.state.lock().unwrap();
        if editable(&s) {
            draft(&mut s.status, folder).edit_bit(bit, on);
            s.status.revision += 1
        }
    }
    pub fn octal(&self, folder: bool, text: String) {
        let mut s = self.state.lock().unwrap();
        if editable(&s) {
            draft(&mut s.status, folder).edit_octal(text);
            s.status.revision += 1
        }
    }
    pub fn reset(&self, folder: bool) {
        let mut s = self.state.lock().unwrap();
        if editable(&s) {
            *draft(&mut s.status, folder) = Draft::default();
            s.status.revision += 1
        }
    }
    pub fn submit(&self, live: &Target) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.status.target.as_ref() != Some(live) || !s.status.can_apply() {
            return false;
        }
        let op = file_tasks::Operation::Permissions {
            paths: s.status.paths.clone(),
            recursive: s.status.recursive,
            file_patch: s.status.files.patch,
            directory_patch: s.status.directories.patch,
        };
        let mut start = match self.tasks.begin(live.clone(), op) {
            Ok(v) => v,
            Err(e) => {
                s.status.error = Some(e.to_string());
                s.status.revision += 1;
                return false;
            }
        };
        s.status.submitting = true;
        s.status.error = None;
        s.status.revision += 1;
        let epoch = s.epoch;
        drop(s);
        let weak = Arc::downgrade(&self.state);
        self.executor.spawn(async move {
            let result = start.wait().await;
            let Some(state) = weak.upgrade() else { return };
            let mut s = state.lock().unwrap();
            if s.epoch != epoch || !s.status.open {
                return;
            }
            s.status.submitting = false;
            s.status.revision += 1;
            match result {
                Ok(_) => s.status.open = false,
                Err(e) => s.status.error = Some(e.to_string()),
            }
        });
        true
    }
}
fn editable(s: &State) -> bool {
    s.status.open && !s.status.loading && !s.status.submitting && !s.status.entries.is_empty()
}
fn draft(s: &mut Status, folder: bool) -> &mut Draft {
    if folder {
        &mut s.directories
    } else {
        &mut s.files
    }
}
#[cfg(test)]
mod tests;
