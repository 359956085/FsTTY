//! Application-owned native layout and dormant tab restoration. No SDK work here.
use crate::{
    runtime::{Open, Workspace},
    NativeWindow,
};
use fstty_backend::native::NativeHost;
use fstty_core::{
    appearance::SaveFuture,
    committed::{Controller, Store},
    models::{AppError, LocalSession, WorkspaceSession, WorkspaceSessionGroup},
    workspace_state::{FileColumns, Preferences, Source, Tab},
};
use slint::Model;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
struct Backend(NativeHost);
impl Store<Preferences> for Backend {
    fn save(&self, p: Preferences) -> SaveFuture<'_> {
        Box::pin(self.0.save_native_layout(p))
    }
}
struct State {
    draft: Preferences,
    pending: Option<(Preferences, Instant)>,
    stopping: bool,
}
#[derive(Clone)]
pub struct Runtime {
    control: Controller<Preferences>,
    state: Arc<Mutex<State>>,
    restored: Arc<AtomicBool>,
    load_error: Option<AppError>,
    executor: tokio::runtime::Handle,
}
impl Runtime {
    pub fn new(host: NativeHost, executor: tokio::runtime::Handle) -> Self {
        let (value, load_error) = match host.native_layout() {
            Ok(v) => (v, None),
            Err(e) => (Preferences::default(), Some(e)),
        };
        Self {
            control: Controller::new(value.clone(), Arc::new(Backend(host)), executor.clone()),
            state: Arc::new(Mutex::new(State {
                draft: value,
                pending: None,
                stopping: false,
            })),
            restored: Arc::new(AtomicBool::new(false)),
            load_error,
            executor,
        }
    }
    pub fn error(&self) -> Option<AppError> {
        self.load_error
            .clone()
            .or_else(|| self.control.status().error)
    }
    pub fn saved(&self) -> Preferences {
        self.control.status().value
    }
    pub fn restore(
        &self,
        workspace: &Workspace,
        groups: &[WorkspaceSessionGroup],
    ) -> Result<(), AppError> {
        if self.restored.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let tabs = self.state.lock().unwrap().draft.tabs.clone();
        for tab in tabs {
            if let Some((target, title)) = resolve(&tab, groups) {
                workspace
                    .restore(
                        uuid::Uuid::parse_str(&tab.id)
                            .map_err(|e| AppError::Validation(e.to_string()))?,
                        target,
                        title,
                        tab.last_directory,
                    )
                    .map_err(|e| AppError::Internal(e.to_string()))?;
            }
        }
        let ids = workspace
            .terminals()
            .iter()
            .map(|t| t.id().to_string())
            .collect::<Vec<_>>();
        let mut state = self.state.lock().unwrap();
        let old = state.draft.clone();
        state.draft.retain(|t| ids.contains(&t.id));
        if state.draft != old {
            state.pending = Some((state.draft.clone(), Instant::now()));
        }
        Ok(())
    }
    pub fn apply(&self, ui: &NativeWindow) {
        let p = self.state.lock().unwrap().draft.clone();
        ui.set_left_width(p.left_width as i32);
        ui.set_left_collapsed(p.left_collapsed);
        ui.set_files_width(p.right_width as i32);
        ui.set_history_width(p.history_width as i32);
        ui.set_history_height(p.history_height as i32);
        ui.set_files_name_width(p.file_columns.name as i32);
        ui.set_files_size_width(p.file_columns.size as i32);
        ui.set_files_modified_width(p.file_columns.modified as i32);
        ui.set_files_requested(!p.right_collapsed);
        if let Some(id) = p.active {
            if let Some(i) = ui.get_panes().iter().position(|p| p.key == id.as_str()) {
                ui.set_active_tab(i as i32);
            }
        }
    }
    pub fn observe(&self, ui: &NativeWindow, workspace: &Workspace, force: bool) {
        let tabs = workspace
            .terminals()
            .iter()
            .map(|t| t.restore_reference())
            .collect::<Vec<_>>();
        let active = ui
            .get_panes()
            .row_data(ui.get_active_tab() as usize)
            .map(|t| t.key.to_string())
            .filter(|id| tabs.iter().any(|t| &t.id == id));
        {
            let mut s = self.state.lock().unwrap();
            if s.stopping {
                return;
            }
            let mut next = s.draft.clone();
            next.left_width = ui.get_left_width().clamp(220, 420) as u32;
            next.left_collapsed = ui.get_left_collapsed();
            // A local tab temporarily hides the panel without changing the user's preference.
            next.right_width = ui.get_files_width().clamp(300, 800) as u32;
            next.file_columns = FileColumns {
                name: ui.get_files_name_width() as u32,
                size: ui.get_files_size_width() as u32,
                modified: ui.get_files_modified_width() as u32,
            };
            next.right_collapsed = !ui.get_files_requested();
            next.history_width = ui.get_history_width() as u32;
            next.history_height = ui.get_history_height() as u32;
            next.tabs = tabs;
            next.active = active;
            if next != s.draft {
                s.draft = next.clone();
                s.pending = Some((next, Instant::now() + Duration::from_millis(300)));
            }
            if force {
                if let Some((_, due)) = &mut s.pending {
                    *due = Instant::now();
                }
            }
        }
        let _ = self.submit(false);
    }
    fn submit(&self, force: bool) -> Result<bool, AppError> {
        let mut s = self.state.lock().unwrap();
        if self.control.status().saving {
            return Ok(false);
        }
        let Some((next, due)) = &s.pending else {
            return Ok(false);
        };
        if !force && Instant::now() < *due {
            return Ok(false);
        }
        self.control.save(next.clone())?;
        s.pending = None;
        Ok(true)
    }
    pub async fn flush(&self) -> Result<(), AppError> {
        loop {
            let old = self.control.wait().await;
            let started = self.submit(true)?;
            if !started
                && !self.control.status().saving
                && self.state.lock().unwrap().pending.is_none()
            {
                return old;
            }
        }
    }
    pub fn finish(&self, ui: &NativeWindow, workspace: &Workspace) {
        self.observe(ui, workspace, true);
        let this = self.clone();
        self.executor.spawn(async move {
            let _ = this.flush().await;
        });
    }
    pub async fn shutdown(&self) -> Result<(), AppError> {
        self.state.lock().unwrap().stopping = true;
        let result = self.flush().await;
        self.control.shutdown().await?;
        result
    }
}
pub fn resolve(tab: &Tab, groups: &[WorkspaceSessionGroup]) -> Option<(Open, String)> {
    match &tab.source {
        Source::Ssh(id) => groups
            .iter()
            .flat_map(|g| &g.sessions)
            .find_map(|s| match s {
                WorkspaceSession::Ssh(s) if &s.id == id => {
                    Some((Open::Ssh(id.clone()), s.name.clone()))
                }
                _ => None,
            }),
        Source::Local(id) => groups
            .iter()
            .flat_map(|g| &g.sessions)
            .find_map(|s| match s {
                WorkspaceSession::Local(s) if &s.id == id => {
                    let mut s = s.clone();
                    s.run_as_admin = tab.run_as_admin;
                    let name = s.name.clone();
                    Some((Open::Local(s), name))
                }
                _ => None,
            }),
        Source::Quick(shell) => {
            let name = match shell {
                fstty_core::models::LocalShell::Cmd => "CMD",
                fstty_core::models::LocalShell::Powershell => "PowerShell",
                fstty_core::models::LocalShell::GitBash => "Git Bash",
            }
            .to_string();
            Some((
                Open::Quick(LocalSession {
                    id: tab.id.clone(),
                    name: name.clone(),
                    group: String::new(),
                    tags: vec![],
                    shell: *shell,
                    starting_directory: String::new(),
                    run_as_admin: tab.run_as_admin,
                }),
                name,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn references_use_current_metadata_keep_admin_snapshot_and_skip_deleted() {
        let session = LocalSession {
            id: "saved".into(),
            name: "renamed".into(),
            group: "g".into(),
            tags: vec![],
            shell: fstty_core::models::LocalShell::Powershell,
            starting_directory: "C:/current".into(),
            run_as_admin: false,
        };
        let groups = vec![WorkspaceSessionGroup {
            name: "g".into(),
            sessions: vec![WorkspaceSession::Local(session)],
        }];
        let mut t = Tab {
            id: uuid::Uuid::new_v4().to_string(),
            source: Source::Local("saved".into()),
            run_as_admin: true,
            last_directory: Some("C:/previous".into()),
        };
        let (Open::Local(s), name) = resolve(&t, &groups).unwrap() else {
            panic!()
        };
        assert_eq!(name, "renamed");
        assert_eq!(s.starting_directory, "C:/current");
        assert!(s.run_as_admin);
        t.source = Source::Local("deleted".into());
        assert!(resolve(&t, &groups).is_none());
        t.source = Source::Ssh("deleted".into());
        assert!(resolve(&t, &groups).is_none());
        t.source = Source::Quick(fstty_core::models::LocalShell::Cmd);
        assert!(matches!(resolve(&t, &[]), Some((Open::Quick(_), _))));
    }
    struct Fake {
        gate: tokio::sync::Semaphore,
        fail: AtomicBool,
        calls: Mutex<Vec<Preferences>>,
    }
    impl Store<Preferences> for Fake {
        fn save(&self, p: Preferences) -> SaveFuture<'_> {
            Box::pin(async move {
                self.calls.lock().unwrap().push(p);
                self.gate.acquire().await.unwrap().forget();
                if self.fail.swap(false, Ordering::SeqCst) {
                    Err(AppError::Persistence("fixture".into()))
                } else {
                    Ok(())
                }
            })
        }
    }
    #[tokio::test]
    async fn failed_old_write_does_not_drop_latest_snapshot_or_other_store() {
        let f = Arc::new(Fake {
            gate: tokio::sync::Semaphore::new(0),
            fail: AtomicBool::new(true),
            calls: Mutex::new(vec![]),
        });
        let p = Preferences::default();
        let r = Runtime {
            control: Controller::new(p.clone(), f.clone(), tokio::runtime::Handle::current()),
            state: Arc::new(Mutex::new(State {
                draft: p.clone(),
                pending: None,
                stopping: false,
            })),
            restored: Arc::new(AtomicBool::new(false)),
            load_error: None,
            executor: tokio::runtime::Handle::current(),
        };
        let mut a = p.clone();
        a.left_width = 320;
        r.state.lock().unwrap().pending = Some((a, Instant::now()));
        r.submit(true).unwrap();
        let mut b = p;
        b.left_width = 400;
        b.left_collapsed = true;
        b.tabs.push(Tab {
            id: uuid::Uuid::new_v4().to_string(),
            source: Source::Ssh("saved".into()),
            run_as_admin: false,
            last_directory: Some("/home/latest 中文".into()),
        });
        r.state.lock().unwrap().pending = Some((b.clone(), Instant::now()));
        let rr = r.clone();
        let task = tokio::spawn(async move { rr.shutdown().await });
        f.gate.add_permits(2);
        task.await.unwrap().unwrap();
        assert_eq!(r.saved(), b);
        assert_eq!(f.calls.lock().unwrap().len(), 2);
    }
}
