//! App-owned service adapter and window-owned non-secret editor state.
use crate::{
    catalogue,
    runtime::{Open, Workspace},
    NativeHost, NativeWindow,
};
use fstty_core::{
    catalogue::Target,
    models::{AppError, CredentialState, WorkspaceSession},
    session_editor::{Action, Change, Draft, FutureResult, Kind, Store},
};
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc};
pub struct Backend {
    pub host: NativeHost,
    pub workspace: Workspace,
}
impl Store for Backend {
    fn apply(&self, action: Action) -> FutureResult<'_, Change> {
        Box::pin(async move {
            if let Action::Delete(key) = &action {
                if key.starts_with("ssh:") {
                    if let Err(e) = self.workspace.disconnect_source(key, false).await {
                        self.host.report_terminal_error(key, &e.to_string());
                    }
                }
            }
            let change = self.host.mutate_session(action).await?;
            if change.deleted || change.invalidated {
                if let Err(e) = self
                    .workspace
                    .disconnect_sources(
                        &if change.removed_keys.is_empty() {
                            vec![change.key.clone()]
                        } else {
                            change.removed_keys.clone()
                        },
                        change.deleted,
                    )
                    .await
                {
                    self.host.report_terminal_error(
                        &change.key,
                        &format!("session committed; transport cleanup: {e}"),
                    );
                }
            }
            if change.created {
                let target = match &change.saved {
                    Some(WorkspaceSession::Local(s)) => Some(Open::Local(s.clone())),
                    Some(WorkspaceSession::Ssh(s))
                        if !s.username.trim().is_empty()
                            && !matches!(s.credential_state, CredentialState::Missing) =>
                    {
                        Some(Open::Ssh(s.id.clone()))
                    }
                    _ => None,
                };
                if let Some(target) = target {
                    if let Err(e) = self.workspace.start(target) {
                        self.host.report_terminal_error(
                            &change.key,
                            &format!("session saved; open: {e}"),
                        );
                    }
                }
            }
            Ok(change)
        })
    }
    fn load(&self) -> FutureResult<'_, Vec<fstty_core::models::WorkspaceSessionGroup>> {
        Box::pin(self.host.sessions())
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Save,
    Delete,
    RenameGroup,
    DeleteGroup,
    Credentials,
    Verify,
}
#[derive(Default)]
struct State {
    draft: Option<Draft>,
    group: Option<fstty_core::catalogue::interaction::GroupInfo>,
    return_candidates: Vec<String>,
    delete: bool,
    menu_key: String,
    return_key: String,
    return_terminal: Option<crate::runtime::TerminalHandle>,
    pending: Option<(u64, Pending)>,
    error: Option<String>,
    message: String,
    form_epoch: u64,
    desktop_pending: Option<(u64, u64, bool)>,
}
#[derive(Clone)]
pub struct Ui {
    runtime: Rc<catalogue::Runtime>,
    list: catalogue::Ui,
    workspace: crate::runtime::Workspace,
    state: Rc<RefCell<State>>,
}
fn kind(index: i32) -> Result<Kind, AppError> {
    match index {
        0 => Ok(Kind::Ssh),
        1 => Ok(Kind::Cmd),
        2 => Ok(Kind::Powershell),
        3 => Ok(Kind::GitBash),
        _ => Err(AppError::Validation("终端类型无效".into())),
    }
}
fn index(kind: Kind) -> i32 {
    match kind {
        Kind::Ssh => 0,
        Kind::Cmd => 1,
        Kind::Powershell => 2,
        Kind::GitBash => 3,
    }
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        runtime: Rc<catalogue::Runtime>,
        list: catalogue::Ui,
        workspace: crate::runtime::Workspace,
    ) -> Self {
        let this = Self {
            runtime,
            list,
            workspace,
            state: Default::default(),
        };
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_session_new(move || {
            if let Some(ui) = weak.upgrade() {
                next.open(&ui, Draft::new(Kind::Ssh), false);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_session_refresh(move || {
            if let Some(ui) = weak.upgrade() {
                if let Err(e) = next.runtime.sessions.submit(Action::Refresh) {
                    ui.set_list_error(e.to_string().into());
                }
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_list_context(move |key, x, y| {
            if let Some(ui) = weak.upgrade() {
                next.context(&ui, &key, x, y);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_context_action(move |action| {
            if let Some(ui) = weak.upgrade() {
                next.menu(&ui, action);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_context_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_context_open(false);
                next.restore(&ui);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_editor_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                next.cancel(&ui);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_editor_save(move || {
            if let Some(ui) = weak.upgrade() {
                next.submit(&ui);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_editor_security(move |verify| {
            if let Some(ui) = weak.upgrade() {
                let id = next
                    .state
                    .borrow()
                    .draft
                    .as_ref()
                    .and_then(|d| d.id.clone());
                if let Some(id) = id {
                    next.start(
                        &ui,
                        if verify {
                            Action::Verify(format!("ssh:{id}"))
                        } else {
                            Action::Credentials(format!("ssh:{id}"))
                        },
                        if verify {
                            Pending::Verify
                        } else {
                            Pending::Credentials
                        },
                    );
                }
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_group_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                next.cancel(&ui);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_group_submit(move || {
            if let Some(ui) = weak.upgrade() {
                next.submit_group(&ui);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_editor_browse(move || {
            if let Some(ui) = weak.upgrade() {
                next.browse(&ui);
            }
        });
        let weak = ui.as_weak();
        ui.on_editor_group_choices_opened(move || {
            if let Some(ui) = weak.upgrade() {
                use slint::Model;
                let index = ui
                    .get_editor_groups()
                    .iter()
                    .position(|g| g == ui.get_editor_group())
                    .unwrap_or(0);
                ui.set_editor_group_active(index as i32);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_editor_kind_change(move |value| {
            if let Some(ui) = weak.upgrade() {
                if next
                    .state
                    .borrow()
                    .draft
                    .as_ref()
                    .is_some_and(|d| d.id.is_some())
                {
                    return;
                }
                if let Ok(kind) = kind(value) {
                    if ui.get_editor_name().is_empty() {
                        ui.set_editor_name(Draft::new(kind).name.into());
                    }
                    ui.set_editor_kind(value);
                }
            }
        });
        this
    }
    fn open(&self, ui: &NativeWindow, draft: Draft, delete: bool) {
        let status = self.runtime.sessions.status();
        if (ui.get_work_menu_open() || ui.get_history_open())
            || ui.get_editor_open()
            || ui.get_group_open()
            || status.busy
            || status.stale
            || self.runtime.desktop.status().busy
        {
            return;
        }
        self.state.borrow_mut().return_terminal = None;
        self.state.borrow_mut().return_key = ui.get_list_selected().to_string();
        self.state.borrow_mut().return_candidates = self.list.neighbors(&ui.get_list_selected());
        ui.invoke_list_blur_terminal();
        ui.set_context_open(false);
        ui.set_editor_editing(draft.id.is_some());
        ui.set_editor_delete(delete);
        ui.set_editor_kind(index(draft.kind));
        ui.set_editor_name(draft.name.clone().into());
        ui.set_editor_groups(
            std::rc::Rc::new(slint::VecModel::from(
                fstty_core::desktop_actions::groups(&status.groups)
                    .into_iter()
                    .map(slint::SharedString::from)
                    .collect::<Vec<_>>(),
            ))
            .into(),
        );
        ui.set_editor_group(if draft.group == "未分组" {
            "".into()
        } else {
            draft.group.clone().into()
        });
        ui.set_editor_host(draft.host.clone().into());
        ui.set_editor_port(draft.port.clone().into());
        ui.set_editor_username(draft.username.clone().into());
        ui.set_editor_auth(if draft.private_key { 1 } else { 0 });
        ui.set_editor_directory(draft.directory.clone().into());
        ui.set_editor_admin(draft.admin);
        {
            let mut state = self.state.borrow_mut();
            state.form_epoch = state.form_epoch.wrapping_add(1);
            state.draft = Some(draft);
            state.delete = delete;
            state.error = None;
            state.message.clear();
            state.pending = None;
        }
        ui.set_editor_error("".into());
        ui.set_editor_message("".into());
        ui.set_editor_open(true);
        ui.invoke_focus_editor();
    }
    fn context(&self, ui: &NativeWindow, key: &str, x: f32, y: f32) {
        if ui.get_editor_open() || ui.get_group_open() || ui.get_settings_open() {
            return;
        }
        let group = self.list.group(key);
        let target = self.list.target(key);
        if group.as_ref().is_some_and(|g| !g.editable) || (group.is_none() && target.is_none()) {
            return;
        }
        ui.invoke_list_blur_terminal();
        ui.set_list_selected(key.into());
        {
            let mut state = self.state.borrow_mut();
            state.menu_key = key.into();
            state.return_key = key.into();
            state.return_candidates = self.list.neighbors(key);
        }
        ui.set_context_group(group.is_some());
        ui.set_context_local(target.is_some_and(|t| !matches!(t, Target::Ssh(_))));
        ui.set_context_saved(self.list.source(key).is_some());
        ui.set_context_favorite(
            self.runtime
                .prefs
                .status()
                .value
                .favorites
                .iter()
                .any(|k| k == key),
        );
        let (x, y) = if x < 0. || y < 0. {
            (
                ui.get_list_view_x() + 8.,
                self.list
                    .row_geometry(ui, key)
                    .map_or(ui.get_list_view_y(), |(top, height)| top + height),
            )
        } else {
            (x, y)
        };
        ui.set_context_x(x);
        ui.set_context_y(y);
        ui.set_context_open(true);
        ui.invoke_focus_context();
    }
    fn menu(&self, ui: &NativeWindow, action: i32) {
        let key = self.state.borrow().menu_key.clone();
        ui.set_context_open(false);
        if let Some(group) = self.list.group(&key) {
            if matches!(action, 10 | 11) {
                self.open_group(ui, group, action == 11);
            } else {
                self.restore(ui);
            }
            return;
        }
        if self.list.target(&key).is_none() {
            self.restore(ui);
            return;
        }
        match action {
            0 => self.list.activate(ui, &key),
            1 => self.list.launch_as(ui, &key, false),
            2 => self.list.launch_as(ui, &key, true),
            3 => {
                ui.invoke_list_toggle(key.into(), false);
                self.restore(ui);
            }
            6 => {
                if let Some(profile) = self.list.source(&key) {
                    let text = fstty_core::desktop_actions::session_info(&profile);
                    self.start_desktop(
                        ui,
                        fstty_core::desktop_actions::Request::CopyText(text),
                        false,
                    );
                }
                self.restore(ui);
            }
            7 => {
                if let Err(e) = self.runtime.sessions.submit(Action::Refresh) {
                    ui.set_list_error(e.to_string().into());
                }
                self.restore(ui);
            }
            4 | 5 => {
                if let Some(profile) = self.list.source(&key) {
                    self.open(ui, Draft::from_profile(&profile), action == 5);
                }
            }
            _ => self.restore(ui),
        }
    }
    fn open_group(
        &self,
        ui: &NativeWindow,
        group: fstty_core::catalogue::interaction::GroupInfo,
        deleting: bool,
    ) {
        let status = self.runtime.sessions.status();
        if !group.editable
            || status.busy
            || status.stale
            || ui.get_editor_open()
            || ui.get_group_open()
        {
            return;
        }
        self.list.cancel_drag(ui);
        ui.invoke_list_blur_terminal();
        ui.set_context_open(false);
        ui.set_group_original(group.name.clone().into());
        ui.set_group_name(group.name.clone().into());
        ui.set_group_count(group.count as i32);
        ui.set_group_delete(deleting);
        {
            let mut state = self.state.borrow_mut();
            state.group = Some(group);
            state.error = None;
            state.pending = None;
        }
        ui.set_group_error("".into());
        ui.set_group_open(true);
        ui.invoke_focus_group();
    }
    fn submit_group(&self, ui: &NativeWindow) {
        let group = self.state.borrow().group.clone();
        if let Some(group) = group {
            let (action, pending) = if ui.get_group_delete() {
                (
                    Action::DeleteGroup {
                        group: group.name,
                        members: group.keys,
                    },
                    Pending::DeleteGroup,
                )
            } else {
                (
                    Action::RenameGroup {
                        group: group.name,
                        new_name: ui.get_group_name().into(),
                    },
                    Pending::RenameGroup,
                )
            };
            self.start(ui, action, pending);
        }
    }
    fn browse(&self, ui: &NativeWindow) {
        if !ui.get_editor_open()
            || ui.get_editor_delete()
            || ui.get_editor_kind() == 0
            || self.runtime.sessions.status().busy
        {
            return;
        }
        let owner = crate::window_owner(ui);
        self.start_desktop(
            ui,
            fstty_core::desktop_actions::Request::Directory {
                owner,
                initial: ui.get_editor_directory().into(),
                english: ui.get_settings_english(),
            },
            true,
        );
    }
    fn start_desktop(
        &self,
        ui: &NativeWindow,
        request: fstty_core::desktop_actions::Request,
        browse: bool,
    ) {
        if self.runtime.sessions.status().busy || self.state.borrow().desktop_pending.is_some() {
            return;
        }
        ui.invoke_close_editor_group_choices();
        match self.runtime.desktop.start(request) {
            Ok(id) => {
                let mut state = self.state.borrow_mut();
                state.desktop_pending = Some((id, state.form_epoch, browse));
                state.error = None;
            }
            Err(e) => self.state.borrow_mut().error = Some(e.to_string()),
        }
        self.sync(ui);
    }
    fn sync_desktop(&self, ui: &NativeWindow) {
        let status = self.runtime.desktop.status();
        if status.busy {
            return;
        }
        let pending = self.state.borrow().desktop_pending;
        if let (Some((id, epoch, browse)), Some((completed, result))) = (pending, status.completed)
        {
            if id != completed {
                return;
            }
            self.state.borrow_mut().desktop_pending = None;
            if browse {
                if self.state.borrow().form_epoch != epoch
                    || !ui.get_editor_open()
                    || ui.get_editor_kind() == 0
                {
                    return;
                }
                match result {
                    Ok(fstty_core::desktop_actions::Outcome::Directory(Some(path))) => {
                        ui.set_editor_directory(path.into())
                    }
                    Ok(fstty_core::desktop_actions::Outcome::Directory(None)) => {}
                    Err(e) => self.state.borrow_mut().error = Some(e.to_string()),
                    _ => self.state.borrow_mut().error = Some("目录选择返回了无效结果".into()),
                }
                ui.set_editor_busy(self.runtime.sessions.status().busy);
                ui.invoke_focus_editor_browse();
            } else {
                ui.invoke_app_notice(match result {
                    Ok(fstty_core::desktop_actions::Outcome::Copied) => {
                        if ui.get_settings_english() {
                            "Terminal information copied.".into()
                        } else {
                            "已复制终端信息。".into()
                        }
                    }
                    Err(e) => e.to_string().into(),
                    _ => "复制失败".into(),
                });
            }
        }
    }
    fn draft(&self, ui: &NativeWindow) -> Result<Draft, AppError> {
        let mut draft = self
            .state
            .borrow()
            .draft
            .clone()
            .ok_or_else(|| AppError::Validation("编辑窗口已关闭".into()))?;
        let next = kind(ui.get_editor_kind())?;
        if draft.id.is_some() && draft.kind != next {
            return Err(AppError::Validation("会话终端类型不能修改".into()));
        }
        draft.kind = next;
        draft.name = ui.get_editor_name().into();
        draft.group = ui.get_editor_group().into();
        draft.host = ui.get_editor_host().into();
        draft.port = ui.get_editor_port().into();
        draft.username = ui.get_editor_username().into();
        draft.private_key = ui.get_editor_auth() == 1;
        draft.directory = ui.get_editor_directory().into();
        draft.admin = ui.get_editor_admin();
        Ok(draft)
    }
    fn submit(&self, ui: &NativeWindow) {
        let result = self.draft(ui).and_then(|d| {
            if self.state.borrow().delete {
                let id =
                    d.id.ok_or_else(|| AppError::Validation("会话不存在".into()))?;
                Ok((
                    Action::Delete(format!(
                        "{}:{id}",
                        if d.kind == Kind::Ssh { "ssh" } else { "local" }
                    )),
                    Pending::Delete,
                ))
            } else {
                d.validate()?;
                Ok((Action::Save(d), Pending::Save))
            }
        });
        match result {
            Ok((action, pending)) => self.start(ui, action, pending),
            Err(e) => {
                self.state.borrow_mut().error = Some(e.to_string());
                self.sync(ui);
            }
        }
    }
    fn start(&self, ui: &NativeWindow, action: Action, pending: Pending) {
        if self.state.borrow().pending.is_some()
            || self.runtime.desktop.status().busy
            || self.state.borrow().desktop_pending.is_some()
        {
            return;
        }
        ui.invoke_close_editor_group_choices();
        match self.runtime.sessions.submit(action) {
            Ok(request) => {
                let mut state = self.state.borrow_mut();
                state.pending = Some((request, pending));
                state.error = None;
                state.message.clear();
            }
            Err(e) => self.state.borrow_mut().error = Some(e.to_string()),
        }
        self.sync(ui);
    }
    pub fn sync(&self, ui: &NativeWindow) {
        self.sync_desktop(ui);
        let status = self.runtime.sessions.status();
        ui.set_editor_busy(
            status.busy
                || self.runtime.desktop.status().busy
                || self.state.borrow().desktop_pending.is_some(),
        );
        ui.set_session_actions_locked(
            status.busy || status.stale || self.runtime.desktop.status().busy,
        );
        let pending = self.state.borrow().pending;
        if !status.busy {
            if let (Some((request, kind)), Some(completed)) = (pending, &status.completed) {
                if request == completed.request {
                    self.state.borrow_mut().pending = None;
                    if completed.change.is_some() {
                        if matches!(
                            kind,
                            Pending::Save
                                | Pending::Delete
                                | Pending::RenameGroup
                                | Pending::DeleteGroup
                        ) {
                            ui.invoke_close_editor_group_choices();
                            ui.set_editor_open(false);
                            ui.set_group_open(false);
                            if let Some((_, new)) = completed
                                .change
                                .as_ref()
                                .and_then(|c| c.renamed_group.clone())
                            {
                                self.state.borrow_mut().return_key = format!("group:{new}");
                            }
                            self.state.borrow_mut().group = None;
                            self.state.borrow_mut().draft = None;
                            if completed.change.as_ref().is_some_and(|c| c.created) {
                                ui.invoke_focus_terminal();
                            } else {
                                self.restore(ui);
                            }
                        } else {
                            self.state.borrow_mut().message = if ui.get_settings_english() {
                                "Security confirmation completed."
                            } else {
                                "安全确认已完成。"
                            }
                            .into();
                        }
                    }
                    if let Some(error) = status.error {
                        self.state.borrow_mut().error = Some(error.to_string());
                    }
                }
            }
        }
        let state = self.state.borrow();
        ui.set_editor_error(state.error.clone().unwrap_or_default().into());
        ui.set_group_error(state.error.clone().unwrap_or_default().into());
        ui.set_editor_message(state.message.clone().into());
    }
    pub fn new_from_workspace(
        &self,
        ui: &NativeWindow,
        terminal: Option<crate::runtime::TerminalHandle>,
    ) {
        let before = self.state.borrow().form_epoch;
        self.open(ui, Draft::new(Kind::Ssh), false);
        if ui.get_editor_open() && self.state.borrow().form_epoch != before {
            self.state.borrow_mut().return_terminal = terminal;
        }
    }
    fn restore(&self, ui: &NativeWindow) {
        let terminal = self.state.borrow_mut().return_terminal.take();
        if let Some(t) = terminal {
            if self
                .workspace
                .terminals()
                .iter()
                .any(|a| a.same_instance(&t))
            {
                ui.invoke_select_tab(t.id().to_string().into());
                return;
            }
        }
        let state = self.state.borrow();
        let key = std::iter::once(&state.return_key)
            .chain(state.return_candidates.iter())
            .find(|key| self.list.visible(key))
            .cloned();
        drop(state);
        if let Some(key) = key {
            ui.set_list_selected(key.into());
            ui.invoke_focus_list();
        } else {
            ui.invoke_focus_list_search();
        }
    }

    fn cancel(&self, ui: &NativeWindow) {
        if self.runtime.sessions.status().busy
            || self.runtime.desktop.status().busy
            || self.state.borrow().desktop_pending.is_some()
        {
            return;
        }
        ui.invoke_close_editor_group_choices();
        ui.set_editor_open(false);
        ui.set_group_open(false);
        {
            let mut state = self.state.borrow_mut();
            state.form_epoch = state.form_epoch.wrapping_add(1);
        }
        self.state.borrow_mut().group = None;
        self.state.borrow_mut().draft = None;
        self.state.borrow_mut().pending = None;
        self.restore(ui);
    }
    pub fn key(&self, ui: &NativeWindow, code: &str, repeat: bool, composing: bool) -> bool {
        if ui.get_editor_open() && ui.get_editor_group_choices_open() {
            if composing {
                return matches!(
                    code,
                    "Escape" | "Enter" | "NumpadEnter" | "ArrowUp" | "ArrowDown"
                );
            }
            if code == "Escape" {
                if !repeat {
                    ui.invoke_close_editor_group_choices();
                }
                return true;
            }
            if matches!(code, "ArrowUp" | "ArrowDown" | "Enter" | "NumpadEnter") {
                if !repeat || matches!(code, "ArrowUp" | "ArrowDown") {
                    ui.invoke_editor_group_choice_key(if code == "ArrowUp" {
                        -1
                    } else if code == "ArrowDown" {
                        1
                    } else {
                        0
                    });
                }
                return true;
            }
        }
        if (ui.get_editor_open()
            || ui.get_group_open()
            || (ui.get_context_open() || (ui.get_work_menu_open() || ui.get_history_open())))
            && code == "Escape"
            && !composing
        {
            if !repeat {
                if ui.get_context_open() || (ui.get_work_menu_open() || ui.get_history_open()) {
                    ui.set_context_open(false);
                    self.restore(ui);
                } else {
                    self.cancel(ui);
                }
            }
            return true;
        }
        false
    }
}
