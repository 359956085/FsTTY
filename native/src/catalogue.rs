//! Window-side list adapter. Stable targets and preferences belong to the application.
use crate::{local, runtime::Open, NativeWindow, SessionRow};
use fstty_backend::native::{NativeHost, WorkspaceSessionGroup};
use fstty_core::{
    appearance::SaveFuture,
    catalogue::{
        interaction::{Direction, Geometry, Gesture, GroupInfo},
        preferences::Preferences,
        Catalogue, LaunchKeyGate, Row, Target,
    },
    committed::{Controller, Store},
    font_input::Modifiers,
    models::AppError,
};
use slint::{ComponentHandle, Model, VecModel};
use std::{cell::RefCell, rc::Rc, sync::Arc};
struct HostStore(NativeHost);
impl Store<Preferences> for HostStore {
    fn save(&self, value: Preferences) -> SaveFuture<'_> {
        Box::pin(self.0.save_workspace_preferences(value))
    }
}
pub type CredentialStores = (
    Arc<dyn fstty_core::credential_management::Store>,
    Arc<dyn fstty_core::session_editor::Store>,
);
struct DesktopPlatform(NativeHost);
impl fstty_core::desktop_actions::Platform for DesktopPlatform {
    fn perform(
        &self,
        request: fstty_core::desktop_actions::Request,
    ) -> fstty_core::desktop_actions::ResultFuture<'_> {
        Box::pin(self.0.desktop_action(request))
    }
}
pub struct Runtime {
    pub installation: Option<Rc<crate::installation::Runtime>>,
    pub updates: Option<Rc<crate::updates::Runtime>>,
    pub window: crate::window_preferences::Runtime,
    pub layout: crate::workspace_state::Runtime,
    pub history: crate::history::Runtime,
    pub files: crate::files::Runtime,
    pub devices: fstty_core::device_panel::Controller,
    pub general: fstty_core::general_settings::Controller,
    pub startup: fstty_core::startup::Controller,
    pub mcp_permissions: fstty_core::mcp_permissions::Controller,
    pub agent_setup: fstty_core::agent_setup::Controller,
    pub mcp_transport: fstty_core::mcp_transport::Controller,
    pub policy_files: fstty_core::policy_files::Controller,
    pub credentials: fstty_core::credential_management::Controller,
    credential_revision: std::cell::Cell<u64>,
    pub desktop: fstty_core::desktop_actions::Controller,
    catalogue: RefCell<Catalogue>,
    pub sessions: fstty_core::session_editor::Controller,
    metadata_revision: std::cell::Cell<u64>,
    prune_pending: std::cell::Cell<bool>,
    rename_pending: RefCell<Option<(String, String)>>,
    metadata_error: RefCell<Option<String>>,
    pub prefs: Controller<Preferences>,
    load_error: Option<String>,
    state: RefCell<State>,
}
#[derive(Default)]
struct State {
    query: String,
    favorites: bool,
    rows: Vec<Row>,
    revision: Option<u64>,
    english: bool,
}
impl Runtime {
    pub fn installing_update(&self) -> bool {
        self.updates
            .as_ref()
            .is_some_and(|updates| updates.installing())
    }

    pub fn refresh_credentials(&self) {
        let s = self.credentials.status();
        if !s.busy
            && s.mutation_revision != self.credential_revision.get()
            && !self.sessions.status().busy
            && self
                .sessions
                .submit(fstty_core::session_editor::Action::Refresh)
                .is_ok()
        {
            self.credential_revision.set(s.mutation_revision);
        }
    }
    fn available(&self) -> bool {
        let s = self.sessions.status();
        !s.busy && !s.stale && !self.desktop.status().busy && self.metadata_error.borrow().is_none()
    }
    #[cfg(feature = "sdk-next")]
    pub fn new(
        host: &NativeHost,
        groups: Vec<WorkspaceSessionGroup>,
        executor: tokio::runtime::Handle,
        workspace: crate::runtime::Workspace,
        platform: Option<Arc<dyn fstty_core::desktop_actions::Platform>>,
    ) -> Result<Rc<Self>, AppError> {
        Self::new_with_credentials(host, groups, executor, workspace, platform, None, None)
    }
    pub fn new_with_credentials(
        host: &NativeHost,
        groups: Vec<WorkspaceSessionGroup>,
        executor: tokio::runtime::Handle,
        workspace: crate::runtime::Workspace,
        platform: Option<Arc<dyn fstty_core::desktop_actions::Platform>>,
        credential_stores: Option<CredentialStores>,
        startup: Option<Arc<dyn fstty_core::startup::Platform>>,
    ) -> Result<Rc<Self>, AppError> {
        let (prefs, load_error) = match host.workspace_preferences() {
            Ok(p) => (p, None),
            Err(e) => (Preferences::default(), Some(e.to_string())),
        };
        let (credential_store, session_store): CredentialStores =
            credential_stores.unwrap_or_else(|| {
                (
                    Arc::new(host.clone()),
                    Arc::new(crate::session_editor::Backend {
                        host: host.clone(),
                        workspace,
                    }),
                )
            });
        let sessions = fstty_core::session_editor::Controller::new(
            groups.clone(),
            session_store,
            executor.clone(),
        );
        let desktop = fstty_core::desktop_actions::Controller::new(
            platform.unwrap_or_else(|| Arc::new(DesktopPlatform(host.clone()))),
            executor.clone(),
        );
        Ok(Rc::new(Self {
            installation: crate::installation::Runtime::installed(host, executor.clone()),
            updates: crate::updates::Runtime::installed(host, executor.clone()),
            window: crate::window_preferences::Runtime::new(host.clone(), executor.clone()),
            layout: crate::workspace_state::Runtime::new(host.clone(), executor.clone()),
            history: crate::history::Runtime::new(host.clone(), executor.clone()),
            files: crate::files::Runtime::new(
                Arc::new(host.clone()),
                Arc::new(host.clone()),
                Arc::new(host.clone()),
                Arc::new(host.clone()),
                Arc::new(host.clone()),
                executor.clone(),
            ),
            devices: fstty_core::device_panel::Controller::new(
                Arc::new(host.clone()),
                executor.clone(),
            ),
            credentials: fstty_core::credential_management::Controller::new(
                credential_store,
                executor.clone(),
            ),
            credential_revision: Default::default(),
            agent_setup: fstty_core::agent_setup::Controller::new(
                Arc::new(host.clone()),
                executor.clone(),
                host.agent_prompt(),
            ),
            mcp_transport: fstty_core::mcp_transport::Controller::new(
                Arc::new(host.clone()),
                executor.clone(),
            ),
            policy_files: fstty_core::policy_files::Controller::new(
                Arc::new(host.clone()),
                executor.clone(),
            ),
            mcp_permissions: fstty_core::mcp_permissions::Controller::new(
                Arc::new(host.clone()),
                executor.clone(),
            ),
            startup: fstty_core::startup::Controller::new(
                startup.unwrap_or_else(|| Arc::new(host.clone())),
                executor.clone(),
            ),
            general: fstty_core::general_settings::Controller::new(
                fstty_core::general_settings::Values::from(&host.settings()?),
                Arc::new(host.clone()),
                executor.clone(),
            ),
            desktop,
            catalogue: RefCell::new(Catalogue::new(groups)?),
            sessions,
            metadata_revision: std::cell::Cell::new(0),
            prune_pending: Default::default(),
            rename_pending: Default::default(),
            metadata_error: Default::default(),
            prefs: Controller::new(prefs, Arc::new(HostStore(host.clone())), executor),
            load_error,
            state: RefCell::new(State::default()),
        }))
    }
}
#[derive(Clone)]
pub struct Ui {
    runtime: Rc<Runtime>,
    open: Rc<dyn Fn(Open)>,
    gate: Rc<RefCell<LaunchKeyGate>>,
    model: Rc<VecModel<SessionRow>>,
    gesture: Rc<RefCell<Gesture>>,
    epoch: Rc<std::cell::Cell<u64>>,
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        runtime: Rc<Runtime>,
        english: bool,
        open: Rc<dyn Fn(Open)>,
        blur: Rc<dyn Fn()>,
    ) -> Self {
        let this = Self {
            runtime,
            open,
            gate: Default::default(),
            model: Default::default(),
            gesture: Default::default(),
            epoch: Default::default(),
        };
        ui.set_list_rows(this.model.clone().into());
        this.runtime.state.borrow_mut().english = english;
        this.runtime.state.borrow_mut().revision = None;
        ui.set_list_query(this.runtime.state.borrow().query.clone().into());
        ui.set_list_favorites(this.runtime.state.borrow().favorites);
        this.sync(ui);
        let state = this.clone();
        let weak = ui.as_weak();
        ui.on_list_query_change(move |query| {
            if let Some(ui) = weak.upgrade() {
                state.runtime.state.borrow_mut().query = query.into();
                state.runtime.state.borrow_mut().revision = None;
                state.sync(&ui);
            }
        });
        let state = this.clone();
        let weak = ui.as_weak();
        ui.on_list_filter_change(move |favorites| {
            if let Some(ui) = weak.upgrade() {
                state.runtime.state.borrow_mut().favorites = favorites;
                state.runtime.state.borrow_mut().revision = None;
                state.sync(&ui);
            }
        });
        let state = this.clone();
        let weak = ui.as_weak();
        ui.on_list_activate(move |key| {
            if let Some(ui) = weak.upgrade() {
                state.activate(&ui, &key);
            }
        });
        let state = this.clone();
        let weak = ui.as_weak();
        ui.on_list_toggle(move |key, group| {
            if let Some(ui) = weak.upgrade() {
                state.toggle(&ui, &key, group);
            }
        });
        let next = this.clone();
        ui.on_list_allow_click(move || !next.gesture.borrow().suppressed());
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_list_navigate(move |direction| {
            if let Some(ui) = weak.upgrade() {
                next.navigate(&ui, direction);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_list_drag_event(move |stage, key, x, y| {
            if let Some(ui) = weak.upgrade() {
                next.drag_event(&ui, stage, &key, x, y);
            }
        });
        ui.on_list_blur_terminal(move || blur());
        this
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let sessions = self.runtime.sessions.status();
        if sessions.revision != self.runtime.metadata_revision.get() {
            match Catalogue::new((*sessions.groups).clone()) {
                Ok(c) => {
                    *self.runtime.catalogue.borrow_mut() = c;
                    self.runtime.metadata_revision.set(sessions.revision);
                    if let Some(rename) = sessions
                        .completed
                        .as_ref()
                        .and_then(|c| c.change.as_ref())
                        .and_then(|c| c.renamed_group.clone())
                    {
                        *self.runtime.rename_pending.borrow_mut() = Some(rename);
                    }
                    if sessions
                        .completed
                        .as_ref()
                        .and_then(|c| c.change.as_ref())
                        .is_some_and(|c| c.deleted)
                    {
                        self.runtime.prune_pending.set(true);
                    }
                    self.runtime.state.borrow_mut().revision = None;
                    *self.runtime.metadata_error.borrow_mut() = None;
                }
                Err(e) => {
                    *self.runtime.metadata_error.borrow_mut() = Some(e.to_string());
                }
            }
        }
        let mut prefs = self.runtime.prefs.status();
        if (self.runtime.prune_pending.get() || self.runtime.rename_pending.borrow().is_some())
            && !prefs.saving
            && !sessions.busy
            && self.runtime.load_error.is_none()
        {
            self.runtime.prune_pending.set(false);
            let mapped = self.runtime.rename_pending.borrow_mut().take().map_or_else(
                || prefs.value.clone(),
                |(old, new)| prefs.value.renamed_group(&old, &new),
            );
            let next = self.runtime.catalogue.borrow().prune_preferences(&mapped);
            if next != prefs.value {
                if let Err(error) = self.runtime.prefs.save(next) {
                    ui.set_list_error(error.to_string().into());
                }
                prefs = self.runtime.prefs.status();
            }
        }
        ui.set_list_locked(
            prefs.saving || self.runtime.load_error.is_some() || sessions.busy || sessions.stale,
        );
        {
            let mut state = self.runtime.state.borrow_mut();
            if state.english != ui.get_settings_english() {
                state.english = ui.get_settings_english();
                state.revision = None;
            }
        }
        let english = self.runtime.state.borrow().english;
        let issue = self
            .runtime
            .load_error
            .clone()
            .or_else(|| prefs.error.as_ref().map(ToString::to_string))
            .or_else(|| sessions.error.as_ref().map(ToString::to_string))
            .or_else(|| self.runtime.metadata_error.borrow().clone());
        ui.set_list_error(
            issue
                .map(|error| {
                    format!(
                        "{}: {error}",
                        if english {
                            "Workspace preferences"
                        } else {
                            "工作区偏好"
                        }
                    )
                })
                .unwrap_or_default()
                .into(),
        );
        if !self.drag_allowed(ui) {
            self.cancel_drag(ui);
        }
        if !self.gesture.borrow().active() {
            ui.set_list_drag_source("".into());
            ui.set_list_drop_key("".into());
        }
        let mut state = self.runtime.state.borrow_mut();
        if state.revision == Some(prefs.revision) {
            return;
        }
        self.gesture.borrow_mut().cancel();
        self.epoch.set(self.epoch.get().wrapping_add(1));
        ui.set_list_drag_source("".into());
        ui.set_list_drop_key("".into());
        state.revision = Some(prefs.revision);
        state.rows = self.runtime.catalogue.borrow().rows(
            &state.query,
            state.favorites,
            &prefs.value,
            state.english,
        );
        if !state
            .rows
            .iter()
            .any(|r| r.key == ui.get_list_selected().as_str())
        {
            ui.set_list_selected("".into());
            ui.invoke_clear_list_focus();
        }
        // Apply structural differences in place, preserving existing row components and focus.
        for (index, row) in state.rows.iter().enumerate() {
            if self
                .model
                .row_data(index)
                .is_some_and(|old| old.key.as_str() != row.key)
            {
                if let Some(found) = (index + 1..self.model.row_count())
                    .find(|i| self.model.row_data(*i).unwrap().key.as_str() == row.key)
                {
                    for _ in index..found {
                        self.model.remove(index);
                    }
                }
            }
            let next = SessionRow {
                key: row.key.clone().into(),
                name: row.name.clone().into(),
                description: row.description.clone().into(),
                header: row.header,
                collapsed: row.collapsed,
                favorite: row.favorite,
                count: row.count as i32,
                kind: crate::session_identity::catalogue_kind(
                    self.runtime
                        .catalogue
                        .borrow()
                        .target(&row.key, &state.rows)
                        .as_ref(),
                ),
            };
            if self
                .model
                .row_data(index)
                .is_some_and(|old| old.key == next.key)
            {
                self.model.set_row_data(index, next);
            } else {
                self.model.insert(index, next);
            }
        }
        while self.model.row_count() > state.rows.len() {
            self.model.remove(self.model.row_count() - 1);
        }
    }
    pub fn activate(&self, ui: &NativeWindow, key: &str) {
        if (ui.get_editor_open() || ui.get_group_open())
            || (ui.get_context_open() || (ui.get_work_menu_open() || ui.get_history_open()))
            || ui.get_settings_open()
            || !self.runtime.available()
        {
            return;
        }
        if self
            .runtime
            .state
            .borrow()
            .rows
            .iter()
            .any(|r| r.key == key && r.header)
        {
            self.toggle(ui, key, true);
            return;
        }
        let target = {
            let state = self.runtime.state.borrow();
            self.runtime.catalogue.borrow().target(key, &state.rows)
        };
        if let Some(target) = target {
            (self.open)(match target {
                Target::Ssh(id) => Open::Ssh(id),
                Target::Local(s) => Open::Local(s),
                Target::Quick(shell, admin) => local(shell, admin),
            });
            ui.invoke_focus_terminal();
        }
    }
    fn toggle(&self, ui: &NativeWindow, key: &str, group: bool) {
        if self.runtime.load_error.is_some() || !self.runtime.available() {
            return;
        }
        if !self
            .runtime
            .state
            .borrow()
            .rows
            .iter()
            .any(|r| r.key == key && r.header == group)
        {
            return;
        }
        let next = self
            .runtime
            .catalogue
            .borrow()
            .prune_preferences(&self.runtime.prefs.status().value)
            .toggled(key, group);
        if let Err(e) = next.and_then(|value| self.runtime.prefs.save(value)) {
            ui.set_list_error(e.to_string().into());
        }
        self.sync(ui);
    }
    pub fn source(&self, key: &str) -> Option<fstty_backend::native::WorkspaceSession> {
        self.runtime
            .catalogue
            .borrow()
            .source(key, &self.runtime.state.borrow().rows)
    }
    pub fn target(&self, key: &str) -> Option<Target> {
        if !self.runtime.available() {
            return None;
        }
        self.runtime
            .catalogue
            .borrow()
            .target(key, &self.runtime.state.borrow().rows)
    }
    pub fn launch_as(&self, ui: &NativeWindow, key: &str, admin: bool) {
        if (ui.get_editor_open() || ui.get_group_open())
            || (ui.get_context_open() || (ui.get_work_menu_open() || ui.get_history_open()))
            || ui.get_settings_open()
        {
            return;
        }
        if let Some(target) = self.target(key) {
            match target {
                Target::Local(mut session) => {
                    session.run_as_admin = admin;
                    (self.open)(Open::Local(session));
                }
                Target::Quick(shell, _) => {
                    (self.open)(local(shell, admin));
                }
                _ => return,
            }
            ui.invoke_focus_terminal();
        }
    }
    pub fn group(&self, key: &str) -> Option<GroupInfo> {
        if !self.runtime.available() {
            return None;
        }
        self.runtime
            .catalogue
            .borrow()
            .group(key, &self.runtime.state.borrow().rows)
    }
    pub fn visible(&self, key: &str) -> bool {
        self.runtime
            .state
            .borrow()
            .rows
            .iter()
            .any(|r| r.key == key)
    }
    pub fn neighbors(&self, key: &str) -> Vec<String> {
        let state = self.runtime.state.borrow();
        let Some(index) = state.rows.iter().position(|r| r.key == key) else {
            return vec![];
        };
        let header = state.rows[index].header;
        state.rows[index + 1..]
            .iter()
            .chain(state.rows[..index].iter().rev())
            .filter(|r| !header || r.header)
            .map(|r| r.key.clone())
            .collect()
    }
    fn geometry(ui: &NativeWindow) -> Geometry {
        Geometry {
            x: ui.get_list_view_x(),
            y: ui.get_list_view_y(),
            width: ui.get_list_view_width(),
            height: ui.get_list_view_height(),
            content_y: ui.get_list_content_y(),
            header: ui.get_list_header_height(),
            entry: ui.get_list_entry_height(),
            gap: ui.get_list_row_gap(),
        }
    }
    pub fn row_geometry(&self, ui: &NativeWindow, key: &str) -> Option<(f32, f32)> {
        Self::geometry(ui).row(&self.runtime.state.borrow().rows, key)
    }
    pub fn navigate(&self, ui: &NativeWindow, direction: i32) {
        if ui.get_settings_open()
            || (ui.get_editor_open() || ui.get_group_open())
            || (ui.get_context_open() || (ui.get_work_menu_open() || ui.get_history_open()))
            || !self.runtime.available()
        {
            return;
        }
        let direction = match direction {
            0 => Direction::Up,
            1 => Direction::Down,
            2 => Direction::Home,
            3 => Direction::End,
            4 => Direction::Left,
            5 => Direction::Right,
            _ => return,
        };
        self.cancel_drag(ui);
        let navigation = {
            let state = self.runtime.state.borrow();
            self.runtime.catalogue.borrow().navigation(
                &state.rows,
                &ui.get_list_selected(),
                direction,
            )
        };
        if let Some(navigation) = navigation {
            ui.set_list_selected(navigation.key.clone().into());
            ui.invoke_focus_list();
            if navigation.fold.is_some() {
                self.toggle(ui, &navigation.key, true);
            }
            if let Some((top, height)) = self.row_geometry(ui, &navigation.key) {
                let g = Self::geometry(ui);
                let mut scroll = ui.get_list_scroll_y();
                if top < g.y {
                    scroll += g.y - top;
                } else if top + height > g.y + g.height {
                    scroll -= top + height - g.y - g.height;
                }
                let min = -(ui.get_list_content_height() - g.height).max(0.);
                ui.set_list_scroll_y(scroll.clamp(min, 0.));
            }
        }
    }
    fn drag_allowed(&self, ui: &NativeWindow) -> bool {
        let state = self.runtime.state.borrow();
        state.query.trim().is_empty()
            && !state.favorites
            && self.runtime.available()
            && !self.runtime.prefs.status().saving
            && !ui.get_settings_open()
            && !(ui.get_editor_open() || ui.get_group_open())
            && !(ui.get_context_open() || (ui.get_work_menu_open() || ui.get_history_open()))
    }
    pub fn cancel_drag(&self, ui: &NativeWindow) {
        self.gesture.borrow_mut().cancel();
        ui.set_list_drag_source("".into());
        ui.set_list_drop_key("".into());
    }
    pub fn drag_event(&self, ui: &NativeWindow, stage: i32, key: &str, x: f32, y: f32) {
        let epoch = self.epoch.get();
        if stage == 0 {
            let allowed = self.drag_allowed(ui)
                && self
                    .runtime
                    .catalogue
                    .borrow()
                    .draggable(key, &self.runtime.state.borrow().rows);
            self.gesture
                .borrow_mut()
                .begin(key.into(), x, y, epoch, allowed);
            if self.visible(key) {
                ui.set_list_selected(key.into());
                ui.invoke_focus_list();
            }
            return;
        }
        if !self.drag_allowed(ui) {
            self.cancel_drag(ui);
            return;
        }
        if stage == 3 {
            self.cancel_drag(ui);
            return;
        }
        if stage == 1 {
            let source = self
                .gesture
                .borrow_mut()
                .motion(x, y, epoch)
                .map(str::to_owned);
            if let Some(source) = source {
                ui.set_list_drag_source(source.clone().into());
                let state = self.runtime.state.borrow();
                if let Some((target, after)) = Self::geometry(ui).hit(&state.rows, x, y) {
                    if self
                        .runtime
                        .catalogue
                        .borrow()
                        .drop_action(&source, &target, after, &state.rows)
                        .is_some()
                    {
                        ui.set_list_drop_key(target.clone().into());
                        ui.set_list_drop_edge(
                            if !source.starts_with("group:") && target.starts_with("group:") {
                                2
                            } else {
                                i32::from(after)
                            },
                        );
                        return;
                    }
                }
                ui.set_list_drop_key("".into());
            }
        } else if stage == 2 {
            let source = self.gesture.borrow_mut().release(epoch);
            ui.set_list_drag_source("".into());
            ui.set_list_drop_key("".into());
            let action = source.and_then(|source| {
                let state = self.runtime.state.borrow();
                let (target, after) = Self::geometry(ui).hit(&state.rows, x, y)?;
                self.runtime
                    .catalogue
                    .borrow()
                    .drop_action(&source, &target, after, &state.rows)
            });
            if let Some(action) = action {
                if let Err(error) = self.runtime.sessions.submit(action) {
                    ui.set_list_error(error.to_string().into());
                }
            }
        }
    }
    pub fn reset_keys(&self) {
        self.gesture.borrow_mut().cancel();
        self.gate.borrow_mut().reset();
    }
    pub fn key(
        &self,
        ui: &NativeWindow,
        code: &str,
        m: Modifiers,
        repeat: bool,
        composing: bool,
    ) -> bool {
        if code == "Escape" && self.gesture.borrow().active() {
            self.cancel_drag(ui);
            return true;
        }
        let selected = ui.get_list_selected();
        let focused = !ui.get_settings_open()
            && !(ui.get_editor_open() || ui.get_group_open())
            && !(ui.get_context_open() || (ui.get_work_menu_open() || ui.get_history_open()))
            && ui.get_list_row_focused()
            && !selected.is_empty();
        if focused && !m.ctrl && !m.alt && !m.meta {
            let navigation = match code {
                "ArrowUp" => Some(0),
                "ArrowDown" => Some(1),
                "Home" => Some(2),
                "End" => Some(3),
                "ArrowLeft" => Some(4),
                "ArrowRight" => Some(5),
                _ => None,
            };
            if let Some(direction) = navigation {
                if !composing {
                    self.navigate(ui, direction);
                }
                return true;
            }
            if !repeat && !composing && matches!(code, "Enter" | "NumpadEnter" | "Space") {
                self.gesture.borrow_mut().clear_suppression();
            }
        }
        let (consume, launch) = self
            .gate
            .borrow_mut()
            .key(code, m, repeat, composing, focused);
        if launch {
            self.activate(ui, &selected);
        }
        consume
    }
}
