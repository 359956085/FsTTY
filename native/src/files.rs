//! Native GUI file browser. FsTTY keeps connection and per-tab state; SDK only renders terminals.
use crate::{
    runtime::{FileConnection, Workspace},
    FileBreadcrumb, FileRow, NativeWindow, TabView,
};
use fstty_core::{
    desktop_actions,
    font_input::Modifiers,
    models::{FileEntry, FileKind},
    remote_browser::{selection::Selection, Controller, Store, Target},
};
use slint::{ComponentHandle, Model, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};
use uuid::Uuid;
mod download;
mod drag;
mod edit;
pub(crate) mod local_drop;
mod menu;
mod permissions;
mod tasks;
mod upload;
#[derive(Clone, Copy, Debug)]
enum RowMove {
    First,
    Last,
    Up(usize),
    Down(usize),
}
impl RowMove {
    fn key(code: &str, page_rows: i32) -> Option<Self> {
        let page = page_rows.max(1) as usize;
        match code {
            "Home" => Some(Self::First),
            "End" => Some(Self::Last),
            "ArrowUp" => Some(Self::Up(1)),
            "ArrowDown" => Some(Self::Down(1)),
            "PageUp" => Some(Self::Up(page)),
            "PageDown" => Some(Self::Down(page)),
            _ => None,
        }
    }
    fn index(self, current: Option<usize>, len: usize) -> Option<usize> {
        let last = len.checked_sub(1)?;
        let next = match self {
            Self::First => 0,
            Self::Last => last,
            Self::Up(rows) => current.unwrap_or(0).saturating_sub(rows),
            // With no focused row, the first PageDown ends on the first page.
            Self::Down(rows) => current.map_or(rows - 1, |i| i.saturating_add(rows)),
        };
        Some(next.min(last))
    }
}

struct Browser {
    connection: FileConnection,
    control: Controller,
    selection: Selection,
    offset: (f32, f32),
    displayed_path: Option<String>,
    result_focus: Option<(String, u64)>,
}
#[derive(Clone)]
pub struct Runtime {
    store: Arc<dyn Store>,
    executor: tokio::runtime::Handle,
    browsers: Rc<RefCell<HashMap<Uuid, Browser>>>,
    pub(crate) drag_focused: Rc<dyn Fn(&NativeWindow) -> bool>,
    download: Rc<RefCell<download::State>>,
    task_starts: Rc<RefCell<Vec<(Target, fstty_core::file_tasks::Start)>>>,
    pub uploads: fstty_core::upload_picker::Controller,
    pub tasks: fstty_core::file_tasks::Controller,
    pub permissions: fstty_core::permission_editor::Controller,
    pub edits: fstty_core::file_edit::Controller,
}
impl Runtime {
    pub fn new(
        store: Arc<dyn Store>,
        uploads: Arc<dyn fstty_core::upload_picker::Store>,
        task_store: Arc<dyn fstty_core::file_tasks::Store>,
        permission_store: Arc<dyn fstty_core::permission_editor::Store>,
        edit_store: Arc<dyn fstty_core::file_edit::Store>,
        executor: tokio::runtime::Handle,
    ) -> Self {
        let tasks = fstty_core::file_tasks::Controller::new(task_store, executor.clone());
        Self {
            edits: fstty_core::file_edit::Controller::new(
                edit_store,
                tasks.clone(),
                executor.clone(),
            ),
            permissions: fstty_core::permission_editor::Controller::new(
                permission_store,
                tasks.clone(),
                executor.clone(),
            ),
            download: Default::default(),
            task_starts: Default::default(),
            tasks: tasks.clone(),
            uploads: fstty_core::upload_picker::Controller::new(uploads, tasks, executor.clone()),
            store,
            executor,
            browsers: Default::default(),
            drag_focused: Rc::new(drag::window_focused),
        }
    }
    // A completed native chooser may still be awaiting its UI-thread handoff.
    pub fn choosing_download(&self) -> bool {
        !self.download.borrow().idle()
    }
    fn browser(&self, connection: &FileConnection) -> Controller {
        let mut all = self.browsers.borrow_mut();
        let b = all.entry(connection.target.tab).or_insert_with(|| Browser {
            connection: connection.clone(),
            control: Controller::new(self.store.clone(), self.executor.clone()),
            selection: Selection::default(),
            offset: (0., 0.),
            displayed_path: None,
            result_focus: None,
        });
        if b.connection != *connection {
            b.connection = connection.clone();
            b.selection.clear();
            b.offset = (0., 0.);
            b.displayed_path = None;
            b.result_focus = None;
        }
        b.control
            .bind(connection.target.clone(), connection.home.clone());
        b.control.clone()
    }
}
#[derive(Default)]
struct State {
    target: Option<Target>,
    revision: Option<u64>,
    token: u64,
    english: bool,
    selection_revision: Option<u64>,
    path_focused: bool,
}
#[derive(Clone)]
pub struct Ui {
    runtime: Runtime,
    workspace: Workspace,
    tabs: Rc<RefCell<Vec<TabView>>>,
    state: Rc<RefCell<State>>,
    model: Rc<VecModel<FileRow>>,
    breadcrumbs: Rc<VecModel<FileBreadcrumb>>,
    desktop: desktop_actions::Controller,
    menu: Rc<RefCell<menu::State>>,
    upload: Rc<RefCell<upload::State>>,
    download: Rc<RefCell<download::State>>,
    permission_revision: Rc<Cell<(u64, bool)>>,
    edit_state: Rc<RefCell<edit::State>>,
    local_batch: Rc<RefCell<fstty_core::file_tasks::local_drop::Batch>>,
    drag: Rc<RefCell<drag::State>>,
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        runtime: Runtime,
        workspace: Workspace,
        tabs: Rc<RefCell<Vec<TabView>>>,
        desktop: desktop_actions::Controller,
    ) -> Self {
        let model = Rc::new(VecModel::default());
        ui.set_files_rows(model.clone().into());
        let breadcrumbs = Rc::new(VecModel::default());
        ui.set_files_breadcrumbs(breadcrumbs.clone().into());
        let this = Self {
            download: runtime.download.clone(),
            runtime,
            workspace,
            tabs,
            state: Default::default(),
            model,
            breadcrumbs,
            desktop,
            menu: Default::default(),
            upload: Default::default(),
            permission_revision: Rc::new(Cell::new((u64::MAX, false))),
            edit_state: Default::default(),
            local_batch: Default::default(),
            drag: Default::default(),
        };
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_blur(move || {
            if weak.upgrade().is_some() {
                next.blur();
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_toggle(move || {
            if let Some(ui) = weak.upgrade() {
                next.toggle(&ui);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_breadcrumb(move |path, token| {
            if let Some(ui) = weak.upgrade() {
                next.breadcrumb(&ui, path.as_str(), token.as_str());
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_navigate(move |p| {
            if let Some(ui) = weak.upgrade() {
                next.navigate(&ui, p.to_string());
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_home(move || {
            if let Some(ui) = weak.upgrade() {
                if let Some(c) = next.current(&ui) {
                    next.navigate(&ui, c.home);
                }
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_parent(move || {
            if let Some(ui) = weak.upgrade() {
                next.parent(&ui);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_refresh(move || {
            if let Some(ui) = weak.upgrade() {
                if let Some((c, b)) = next.valid(&ui) {
                    b.refresh(&c.target);
                }
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_row_action(move |p, t, a| {
            if let Some(ui) = weak.upgrade() {
                next.row(&ui, p.as_str(), t.as_str(), a);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_move(move |d| {
            if let Some(ui) = weak.upgrade() {
                next.move_row(&ui, d);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_select(move |p, t, ctrl, shift| {
            if let Some(ui) = weak.upgrade() {
                next.pick(&ui, p.as_str(), t.as_str(), ctrl, shift, false);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_files_clear(move || {
            if let Some(ui) = weak.upgrade() {
                next.select_all(&ui, false);
            }
        });
        this.install_drag(ui);
        this.install_menu(ui);
        this.install_upload(ui);
        this.install_permissions(ui);
        this.install_edit(ui);
        this
    }
    fn current(&self, ui: &NativeWindow) -> Option<FileConnection> {
        let t = self
            .tabs
            .borrow()
            .get(ui.get_active_tab() as usize)?
            .terminal
            .clone();
        if !self
            .workspace
            .terminals()
            .iter()
            .any(|live| live.same_instance(&t))
        {
            return None;
        }
        t.file_connection()
    }
    fn blocked(ui: &NativeWindow) -> bool {
        crate::input_state::blocked(ui, crate::input_state::Owner::Files)
    }
    fn valid(&self, ui: &NativeWindow) -> Option<(FileConnection, Controller)> {
        if !ui.get_files_open() || Self::blocked(ui) {
            return None;
        }
        let c = self.current(ui)?;
        if self.state.borrow().target.as_ref() != Some(&c.target) {
            return None;
        }
        let b = self.runtime.browser(&c);
        Some((c, b))
    }
    fn blur(&self) {
        for t in self.tabs.borrow().iter() {
            if let Some(b) = &t.binding {
                b.borrow_mut().focus(false);
            }
        }
    }
    fn remember_scroll(&self, ui: &NativeWindow) {
        if let Some(t) = self.state.borrow().target.as_ref() {
            if let Some(b) = self.runtime.browsers.borrow_mut().get_mut(&t.tab) {
                b.offset = (ui.get_files_scroll_x(), ui.get_files_scroll_y());
            }
        }
    }
    fn toggle(&self, ui: &NativeWindow) {
        if Self::blocked(ui) {
            return;
        }
        if ui.get_files_open() {
            self.remember_scroll(ui);
            ui.set_files_requested(false);
            ui.set_files_open(false);
            ui.invoke_focus_terminal();
        } else if self.current(ui).is_some() {
            ui.set_files_requested(true);
            self.sync(ui);
            self.blur();
            ui.invoke_focus_files_list();
        }
    }
    fn navigate(&self, ui: &NativeWindow, path: String) {
        if let Some((c, b)) = self.valid(ui) {
            ui.set_files_path(path.clone().into());
            b.navigate(&c.target, path);
        }
    }
    fn breadcrumb(&self, ui: &NativeWindow, path: &str, token: &str) {
        let Some((_, b)) = self.valid(ui) else {
            return;
        };
        let status = b.status();
        if token != self.state.borrow().token.to_string()
            || status.revision != self.state.borrow().revision.unwrap_or(u64::MAX)
            || status.busy()
        {
            return;
        }
        if status.directory.as_ref().is_some_and(|d| {
            fstty_core::remote_browser::navigation::breadcrumbs(&d.path)
                .iter()
                .any(|item| item.path == path)
        }) {
            self.blur();
            ui.invoke_focus_files_list();
            self.navigate(ui, path.into());
        }
    }
    fn parent(&self, ui: &NativeWindow) {
        if let Some((c, b)) = self.valid(ui) {
            if let Some(d) = b.status().directory {
                let path = parent(&d.path);
                ui.set_files_path(path.clone().into());
                b.navigate(&c.target, path);
            }
        }
    }
    fn pick(
        &self,
        ui: &NativeWindow,
        path: &str,
        token: &str,
        ctrl: bool,
        shift: bool,
        focus_only: bool,
    ) {
        let Some((c, b)) = self.valid(ui) else { return };
        if token != self.state.borrow().token.to_string()
            || b.revision() != self.state.borrow().revision.unwrap_or(u64::MAX)
        {
            return;
        }
        let status = b.status();
        if status.busy() {
            return;
        }
        let Some(d) = status.directory else { return };
        if let Some(v) = self.runtime.browsers.borrow_mut().get_mut(&c.target.tab) {
            if focus_only {
                v.selection.focus(&d.entries, path, ctrl, shift);
            } else {
                v.selection.click(&d.entries, path, ctrl, shift);
            }
        }
        self.sync(ui);
        ui.invoke_reveal_files_active();
    }
    fn row(&self, ui: &NativeWindow, path: &str, token: &str, activate: bool) {
        if !activate {
            self.pick(ui, path, token, false, false, false);
            return;
        }
        let Some((c, b)) = self.valid(ui) else { return };
        if token != self.state.borrow().token.to_string()
            || b.revision() != self.state.borrow().revision.unwrap_or(u64::MAX)
        {
            return;
        }
        let status = b.status();
        if status.busy() {
            return;
        }
        let Some(d) = status.directory else { return };
        let single = self
            .runtime
            .browsers
            .borrow()
            .get(&c.target.tab)
            .is_some_and(|v| v.selection.len() == 1 && v.selection.contains(path));
        if single
            && d.entries
                .iter()
                .any(|e| e.path == path && e.kind == FileKind::Folder)
        {
            self.navigate(ui, path.into());
        }
    }
    fn move_row(&self, ui: &NativeWindow, direction: i32) {
        let movement = match direction {
            -2 => RowMove::First,
            -1 => RowMove::Up(1),
            1 => RowMove::Down(1),
            2 => RowMove::Last,
            _ => return,
        };
        self.move_selection(ui, movement, false, false);
    }
    fn move_selection(&self, ui: &NativeWindow, movement: RowMove, ctrl: bool, shift: bool) {
        let Some((c, b)) = self.valid(ui) else { return };
        let status = b.status();
        if status.busy() {
            return;
        }
        let Some(d) = status.directory else { return };
        let active = self
            .runtime
            .browsers
            .borrow()
            .get(&c.target.tab)
            .and_then(|v| v.selection.active().map(str::to_owned));
        let current = active
            .as_ref()
            .and_then(|p| d.entries.iter().position(|e| &e.path == p));
        let Some(index) = movement.index(current, d.entries.len()) else {
            return;
        };
        let token = self.state.borrow().token.to_string();
        self.pick(ui, &d.entries[index].path, &token, ctrl, shift, true);
    }
    fn select_all(&self, ui: &NativeWindow, all: bool) {
        let Some((c, b)) = self.valid(ui) else { return };
        let status = b.status();
        if status.busy() {
            return;
        }
        let Some(d) = status.directory else { return };
        if let Some(v) = self.runtime.browsers.borrow_mut().get_mut(&c.target.tab) {
            if all {
                v.selection.all(&d.entries);
            } else {
                v.selection.clear();
            }
        }
        self.sync(ui);
    }
    pub fn sync(&self, ui: &NativeWindow) {
        self.sync_local_drop(ui);
        self.sync_drag(ui);
        self.remember_scroll(ui);
        self.sync_edit(ui);
        self.sync_permissions(ui);
        self.sync_download(ui);
        self.sync_task_starts(ui);
        self.sync_upload(ui);
        self.sync_menu(ui);
        let live = self.workspace.terminals();
        // Existing per-tab browsers keep following background Shell reports even while hidden.
        // Never allocate a browser or start a directory read for an unopened file panel.
        for terminal in &live {
            if let Some(c) = terminal.file_connection() {
                if let Some(browser) = self.runtime.browsers.borrow().get(&c.target.tab) {
                    if browser.connection == c {
                        if let Some(path) = terminal.snapshot().directory {
                            browser.control.report_directory(&c.target, &path);
                        }
                        // A partial upload or chmod may finish without a window. Never
                        // re-open a failed path or change the user's navigation target.
                        if self.runtime.tasks.take_remote_refresh(&c.target) {
                            browser.control.refresh_after_change(&c.target);
                        }
                    }
                }
            }
        }
        self.runtime
            .tasks
            .prune(&live.iter().map(|t| t.id()).collect::<Vec<_>>());
        self.runtime.browsers.borrow_mut().retain(|id, _| {
            live.iter()
                .any(|t| t.id() == *id && t.file_connection().is_some())
        });
        let connection = self.current(ui);
        ui.set_files_available(connection.is_some());
        let open = ui.get_files_requested() && connection.is_some();
        ui.set_files_open(open);
        ui.set_files_enabled(open && !Self::blocked(ui));
        if !open {
            if self.state.borrow().target.is_some() {
                let mut s = self.state.borrow_mut();
                s.target = None;
                s.revision = None;
                s.token += 1;
                self.model.set_vec(vec![]);
                self.breadcrumbs.set_vec(vec![]);
                ui.set_files_selected_count(0);
                ui.set_files_error("".into());
                ui.set_files_path("".into());
                ui.set_files_directory("".into());
                ui.set_files_active(-1);
            }
            return;
        }
        let c = connection.unwrap();
        let b = self.runtime.browser(&c);
        if let Some(path) = live
            .iter()
            .find(|t| t.id() == c.target.tab)
            .and_then(|t| t.snapshot().directory)
        {
            b.report_directory(&c.target, &path);
        }
        let english = ui.get_settings_english();
        let revision = b.revision();
        let mut state = self.state.borrow_mut();
        let changed = state.target.as_ref() != Some(&c.target);
        let data_changed = changed || state.revision != Some(revision) || state.english != english;
        let selection_revision = self
            .runtime
            .browsers
            .borrow()
            .get(&c.target.tab)
            .map(|b| b.selection.revision());
        let path_focused = ui.get_files_path_focused();
        let focus_changed = state.path_focused != path_focused;
        state.path_focused = path_focused;
        if !data_changed && state.selection_revision == selection_revision && !focus_changed {
            return;
        }
        let status = b.status();
        state.target = Some(c.target.clone());
        state.revision = Some(status.revision);
        state.english = english;
        if data_changed {
            state.token += 1;
        }
        let token = state.token.to_string();
        let reading = status.busy();
        ui.set_files_busy(reading);
        if let Some(path) = path_display(
            &status,
            &c.home,
            ui.get_files_path().as_str(),
            ui.get_files_path_focused(),
            changed,
        ) {
            ui.set_files_path(path.into());
        }
        if data_changed {
            self.breadcrumbs.set_vec(
                status
                    .directory
                    .as_ref()
                    .map(|d| {
                        fstty_core::remote_browser::navigation::breadcrumbs(&d.path)
                            .into_iter()
                            .map(|r| FileBreadcrumb {
                                label: r.label.into(),
                                path: r.path.into(),
                                token: token.clone().into(),
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
            );
        }
        ui.set_files_directory(
            status
                .directory
                .as_ref()
                .map(|d| d.path.clone())
                .unwrap_or_default()
                .into(),
        );
        ui.set_files_error(
            status
                .error
                .map(|e| error(&e.to_string(), english))
                .unwrap_or_default()
                .into(),
        );
        let next_path = status.directory.as_ref().map(|d| d.path.clone());
        let entries = status
            .directory
            .as_ref()
            .map(|d| d.entries.as_slice())
            .unwrap_or_default();
        let mut offset = (0., 0.);
        let mut active = -1;
        let mut selected = Vec::new();
        let mut count = 0;
        let mut reveal_result = false;
        if let Some(b) = self.runtime.browsers.borrow_mut().get_mut(&c.target.tab) {
            let before_selection = b.selection.revision();
            if b.displayed_path != next_path {
                b.displayed_path = next_path;
                b.offset = (0., 0.);
                b.selection.clear();
            } else if data_changed {
                b.selection.reconcile(entries);
            }
            if let Some((path, revision)) = b.result_focus.take() {
                if reading {
                    b.result_focus = Some((path, revision));
                } else if revision == before_selection {
                    reveal_result = b.selection.click(entries, &path, false, false);
                }
            }
            offset = b.offset;
            active = b
                .selection
                .active()
                .and_then(|p| entries.iter().position(|e| e.path == p))
                .map_or(-1, |i| i as i32);
            selected = entries
                .iter()
                .map(|e| b.selection.contains(&e.path))
                .collect();
            count = b.selection.len();
            state.selection_revision = Some(b.selection.revision());
        }
        ui.set_files_active(active);
        ui.set_files_selected_count(count as i32);
        ui.set_files_token(token.clone().into());
        if data_changed {
            self.model.set_vec(
                entries
                    .iter()
                    .zip(&selected)
                    .map(|(e, selected)| {
                        let mut r = row(e, &token, english, Timestamp::Remote);
                        r.selected = *selected;
                        r
                    })
                    .collect::<Vec<_>>(),
            );
        } else {
            for (i, selected) in selected.into_iter().enumerate() {
                if let Some(mut r) = self.model.row_data(i) {
                    if r.selected != selected {
                        r.selected = selected;
                        self.model.set_row_data(i, r);
                    }
                }
            }
        }
        ui.set_files_scroll_x(offset.0);
        ui.set_files_scroll_y(offset.1);
        if reveal_result {
            ui.invoke_reveal_files_active();
        }
    }
    pub fn key(
        &self,
        ui: &NativeWindow,
        code: &str,
        m: Modifiers,
        repeat: bool,
        composing: bool,
    ) -> bool {
        if ui.get_files_drag_held() && code == "Escape" && !composing {
            self.cancel_drag(ui);
            return true;
        }
        if ui.get_file_edit_open() {
            return self.edit_key(ui, code, m, repeat, composing);
        }
        if ui.get_permission_open() {
            if code == "Escape" && !composing {
                if !repeat {
                    ui.invoke_permission_cancel();
                }
                return true;
            }
            return false;
        }
        if ui.get_upload_open() {
            return self.upload_key(ui, code, m, repeat, composing);
        }
        if self.menu_key(ui, code, m, repeat, composing) {
            return true;
        }
        if Self::blocked(ui)
            || !ui.get_files_open()
            || !ui.get_files_controls_focused()
            || composing
        {
            return false;
        }
        if code == "Escape" && !m.ctrl && !m.alt && !m.meta {
            if !repeat {
                self.toggle(ui);
            }
            return true;
        }
        if code == "KeyL" && m.ctrl && !m.alt && !m.meta && !m.shift {
            if !repeat {
                ui.invoke_focus_files_path();
            }
            return true;
        }
        if code == "F5" && !m.ctrl && !m.alt && !m.meta && !m.shift {
            if !repeat {
                ui.invoke_files_refresh();
            }
            return true;
        }
        if m.alt && !m.ctrl && !m.meta && !m.shift && code == "ArrowUp" {
            if !repeat {
                self.parent(ui);
            }
            return true;
        }
        if m.alt && !m.ctrl && !m.meta && !m.shift && code == "Home" {
            if !repeat {
                ui.invoke_files_home();
            }
            return true;
        }
        if ui.get_files_list_focused() && !m.alt && !m.meta {
            if let Some(movement) = RowMove::key(code, ui.get_files_page_rows()) {
                self.move_selection(ui, movement, m.ctrl, m.shift);
                return true;
            }
            if code == "KeyA" && m.ctrl && !m.shift {
                if !repeat {
                    self.select_all(ui, true);
                }
                return true;
            }
            if code == "Space" && m.ctrl && !m.shift {
                if !repeat {
                    if let Some(r) = self.model.row_data(ui.get_files_active() as usize) {
                        let t = self.state.borrow().token.to_string();
                        self.pick(ui, r.path.as_str(), &t, true, false, false);
                    }
                }
                return true;
            }
        }
        if ui.get_files_list_focused()
            && (code == "ContextMenu" || code == "Menu" || (code == "F10" && m.shift))
            && !m.ctrl
            && !m.alt
            && !m.meta
        {
            if !repeat {
                let row = self.model.row_data(ui.get_files_active() as usize);
                let token = self.state.borrow().token.to_string();
                self.open_menu(
                    ui,
                    row.as_ref().map_or("", |r| r.path.as_str()),
                    &token,
                    ui.get_files_panel_x() + 16.,
                    ui.get_terminal_origin_y() + 100.,
                );
            }
            return true;
        }
        if code == "Enter" && ui.get_files_list_focused() && !m.ctrl && !m.alt && !m.meta {
            if !repeat {
                if let Some(row) = ui.get_files_rows().row_data(ui.get_files_active() as usize) {
                    self.row(ui, row.path.as_str(), row.token.as_str(), true);
                }
            }
            return true;
        }
        false
    }
}
fn path_display(
    status: &fstty_core::remote_browser::Status,
    home: &str,
    draft: &str,
    focused: bool,
    changed: bool,
) -> Option<String> {
    let requested = status.requested_path.as_deref().unwrap_or(home);
    if focused && !changed && draft != requested {
        return None;
    }
    let path = if !status.busy() && status.error.is_none() {
        status
            .directory
            .as_ref()
            .map(|d| d.path.as_str())
            .unwrap_or(requested)
    } else {
        requested
    };
    Some(path.into())
}
fn parent(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(p, _)| if p.is_empty() { "/" } else { p })
        .unwrap_or("/")
        .into()
}
#[derive(Clone, Copy)]
enum Timestamp {
    Remote,
    Local,
}

fn row(e: &FileEntry, token: &str, english: bool, source: Timestamp) -> FileRow {
    FileRow {
        name: e.name.clone().into(),
        path: e.path.clone().into(),
        size: size(e.size).into(),
        modified: modified(e.modified_at, english, source).into(),
        permissions: e.permissions.clone().into(),
        directory: e.kind == FileKind::Folder,
        link: e.kind == FileKind::Symlink,
        token: token.into(),
        selected: false,
    }
}
fn size(value: Option<u64>) -> String {
    match value {
        None => "—".into(),
        Some(n) if n < 1024 => format!("{n} B"),
        Some(n) if n < 1024 * 1024 => format!("{:.1} KB", n as f64 / 1024.),
        Some(n) if n < 1024 * 1024 * 1024 => format!("{:.1} MB", n as f64 / (1024. * 1024.)),
        Some(n) => format!("{:.1} GB", n as f64 / (1024. * 1024. * 1024.)),
    }
}
fn modified(value: Option<u64>, english: bool, source: Timestamp) -> String {
    let Some(utc) = value.and_then(|n| {
        time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(n) * 1_000_000).ok()
    }) else {
        return "—".into();
    };
    // Use the file's instant, not today's offset (including across DST boundaries).
    let offset = time::UtcOffset::local_offset_at(utc).ok();
    format_timestamp(utc, offset, english, source)
}

fn format_timestamp(
    utc: time::OffsetDateTime,
    offset: Option<time::UtcOffset>,
    english: bool,
    source: Timestamp,
) -> String {
    use std::fmt::Write;
    let local = offset.and_then(|o| utc.checked_to_offset(o));
    let t = local.unwrap_or(utc);
    let mut text = if english {
        format!(
            "{}/{}/{:02}, {}:{:02}",
            t.month() as u8,
            t.day(),
            t.year() % 100,
            (t.hour() + 11) % 12 + 1,
            t.minute()
        )
    } else {
        format!(
            "{}/{}/{} {:02}:{:02}",
            t.year(),
            t.month() as u8,
            t.day(),
            t.hour(),
            t.minute()
        )
    };
    if matches!(source, Timestamp::Remote) {
        write!(text, ":{:02}", t.second()).unwrap();
    }
    if english {
        text.push_str(if t.hour() < 12 { " AM" } else { " PM" });
    }
    if local.is_none() {
        text.push_str(" UTC");
    }
    text
}
fn error(message: &str, english: bool) -> String {
    if !english {
        return message.into();
    }
    match message {
        "服务器不支持 SFTP" => "This server does not support SFTP.",
        "远程路径无效" => "Enter an absolute remote directory path.",
        "远程路径不是目录" => "The remote path is not a directory.",
        "不允许进入符号链接目录" => "Symbolic link directories cannot be opened.",
        "无法读取远程目录" => "Unable to read the remote directory.",
        "无法读取远程目录信息" => "Unable to read remote directory metadata.",
        _ => return message.into(),
    }
    .into()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_moves_clamp_to_data_and_use_full_viewport_rows() {
        let down = RowMove::key("PageDown", 7).unwrap();
        let up = RowMove::key("PageUp", 7).unwrap();
        assert_eq!(down.index(None, 0), None);
        assert_eq!(down.index(None, 40), Some(6));
        assert_eq!(up.index(None, 40), Some(0));
        assert_eq!(down.index(Some(8), 40), Some(15));
        assert_eq!(up.index(Some(15), 40), Some(8));
        assert_eq!(down.index(Some(38), 40), Some(39));
        assert_eq!(up.index(Some(3), 40), Some(0));
        assert_eq!(down.index(None, 2), Some(1));
        assert_eq!(
            RowMove::key("PageDown", 0).unwrap().index(Some(0), 4),
            Some(1)
        );
        assert!(RowMove::key("Space", 7).is_none());
    }
    #[test]
    fn completed_path_normalizes_only_the_submitted_draft_and_preserves_new_edits() {
        use fstty_core::remote_browser::{Directory, Status};
        let mut s = Status {
            requested_path: Some("/home/./user".into()),
            directory: Some(Arc::new(Directory {
                path: "/home/user".into(),
                entries: vec![],
            })),
            ..Default::default()
        };
        assert_eq!(
            path_display(&s, "/", "/home/./user", true, false).as_deref(),
            Some("/home/user")
        );
        assert_eq!(path_display(&s, "/", "/new-draft", true, false), None);
        assert_eq!(
            path_display(&s, "/", "/old-tab-draft", true, true).as_deref(),
            Some("/home/user")
        );
        s.pending_path = Some("/home/./user".into());
        assert_eq!(
            path_display(&s, "/", "/home/./user", true, false).as_deref(),
            Some("/home/./user")
        );
    }
    #[test]
    fn path_parent_keeps_root_and_unicode() {
        assert_eq!(parent("/"), "/");
        assert_eq!(parent("/中文/目录"), "/中文");
        assert_eq!(parent("/home"), "/");
    }
    #[test]
    fn file_metadata_handles_missing_zero_and_large_timestamps() {
        assert_eq!(size(None), "—");
        assert_eq!(size(Some(0)), "0 B");
        assert_eq!(size(Some(1024)), "1.0 KB");
        assert_eq!(modified(None, false, Timestamp::Local), "—");
        assert_eq!(modified(Some(u64::MAX), true, Timestamp::Remote), "—");
    }

    #[test]
    fn file_times_use_the_instant_offset_and_list_precision() {
        use time::{OffsetDateTime, UtcOffset};
        let t = OffsetDateTime::from_unix_timestamp(17).unwrap();
        let west = UtcOffset::from_hms(-5, 0, 0).ok();
        let east = UtcOffset::from_hms(8, 0, 0).ok();
        assert_eq!(
            format_timestamp(t, west, true, Timestamp::Remote),
            "12/31/69, 7:00:17 PM"
        );
        assert_eq!(
            format_timestamp(t, east, false, Timestamp::Local),
            "1970/1/1 08:00"
        );
        assert_eq!(
            format_timestamp(t, east, false, Timestamp::Remote),
            "1970/1/1 08:00:17"
        );
        assert_eq!(
            format_timestamp(t, None, true, Timestamp::Local),
            "1/1/70, 12:00 AM UTC"
        );
        let midday = OffsetDateTime::from_unix_timestamp(43200).unwrap();
        assert_eq!(
            format_timestamp(midday, Some(UtcOffset::UTC), true, Timestamp::Local),
            "1/1/70, 12:00 PM"
        );
        let local = UtcOffset::local_offset_at(t).ok();
        assert_eq!(
            modified(Some(17_000), false, Timestamp::Remote),
            format_timestamp(t, local, false, Timestamp::Remote)
        );
    }
}
