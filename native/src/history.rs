//! FsTTY history UI adapter; SDK alone encodes terminal insertion and authenticated OSC events.
use crate::{
    runtime::{TerminalHandle, TerminalInput, Workspace},
    HistoryRow, NativeWindow, TabView,
};
use fstty_backend::native::NativeHost;
use fstty_core::{
    desktop_actions,
    font_input::Modifiers,
    history::{Controller, PageFuture, Store},
};
use slint::{ComponentHandle, VecModel};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
struct Backend(NativeHost);
impl Store for Backend {
    fn list(&self, q: String, c: Option<String>) -> PageFuture<'_> {
        Box::pin(self.0.list_command_history(q, c))
    }
}
#[derive(Clone)]
pub struct Runtime {
    pub management: fstty_core::history_management::Controller,
    pub controller: Controller,
    executor: tokio::runtime::Handle,
}
impl Runtime {
    pub fn new(host: NativeHost, executor: tokio::runtime::Handle) -> Self {
        Self {
            management: crate::history_management::start(host.clone(), executor.clone()),
            controller: Controller::new(Arc::new(Backend(host)), executor.clone()),
            executor,
        }
    }
}
#[derive(Clone)]
struct Target {
    database_revision: u64,
    terminal: TerminalHandle,
    generation: Option<u64>,
    epoch: u64,
}
#[derive(Default)]
struct State {
    target: Option<Target>,
    token: u64,
    revision: u64,
    query: Option<(String, Instant)>,
    active: Option<String>,
    held: Option<String>,
    pending: Option<Pending>,
}
enum Pending {
    Input(tokio::sync::oneshot::Receiver<Result<(), String>>),
    Copy(u64),
}
#[derive(Clone)]
pub struct Ui {
    runtime: Runtime,
    workspace: Workspace,
    tabs: Rc<RefCell<Vec<TabView>>>,
    desktop: desktop_actions::Controller,
    state: Rc<RefCell<State>>,
    shortcuts: fstty_core::shortcuts::Controller,
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        runtime: Runtime,
        workspace: Workspace,
        tabs: Rc<RefCell<Vec<TabView>>>,
        desktop: desktop_actions::Controller,
        shortcuts: fstty_core::shortcuts::Controller,
    ) -> Self {
        let this = Self {
            runtime,
            workspace,
            tabs,
            desktop,
            state: Default::default(),
            shortcuts,
        };
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_history_toggle(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_history_open() {
                    next.close(&ui, true);
                } else {
                    next.open(&ui, false);
                }
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_history_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                next.close(&ui, true);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_history_query_change(move |q| {
            if let Some(ui) = weak.upgrade() {
                if ui.get_history_open() && next.valid(&ui) && !ui.get_history_busy() {
                    let mut s = next.state.borrow_mut();
                    s.token += 1;
                    s.query = Some((q.to_string(), Instant::now()));
                    ui.set_history_rows(Default::default());
                    ui.set_history_token(s.token.to_string().into());
                    ui.set_history_error("".into());
                }
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_history_older(move || {
            if let Some(ui) = weak.upgrade() {
                if next.valid(&ui) && next.state.borrow().query.is_none() {
                    next.runtime.controller.older();
                }
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_history_choose(move |id, token| {
            if let Some(ui) = weak.upgrade() {
                next.choose(&ui, &id, &token);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_history_move(move |direction| {
            if let Some(ui) = weak.upgrade() {
                next.navigate(&ui, direction);
            }
        });
        this
    }
    fn blocked(ui: &NativeWindow) -> bool {
        crate::input_state::blocked(ui, crate::input_state::Owner::History)
    }
    fn valid(&self, ui: &NativeWindow) -> bool {
        let s = self.state.borrow();
        let Some(t) = &s.target else { return false };
        !self.runtime.management.status().mutating
            && t.database_revision == self.runtime.management.status().database_revision
            && !Self::blocked(ui)
            && t.terminal.accepts_input()
            && t.terminal.generation() == t.generation
            && self
                .workspace
                .terminals()
                .iter()
                .any(|a| a.same_instance(&t.terminal))
            && self
                .tabs
                .borrow()
                .get(ui.get_active_tab() as usize)
                .is_some_and(|tab| {
                    tab.terminal.same_instance(&t.terminal)
                        && tab
                            .binding
                            .as_ref()
                            .is_some_and(|b| b.borrow().view_epoch() == t.epoch)
                })
            && t.terminal
                .screen()
                .is_some_and(|s| s.lock().unwrap().view_epoch() == t.epoch)
    }
    pub fn open(&self, ui: &NativeWindow, search: bool) {
        if self.runtime.management.status().mutating || Self::blocked(ui) {
            return;
        }
        if ui.get_history_open() {
            if search {
                ui.invoke_focus_history_search();
            }
            return;
        }
        let target = {
            let tabs = self.tabs.borrow();
            let Some(t) = tabs.get(ui.get_active_tab() as usize) else {
                return;
            };
            let Some(b) = t.binding.as_ref() else { return };
            if !t.terminal.accepts_input() {
                return;
            }
            let epoch = b.borrow().view_epoch();
            Target {
                database_revision: self.runtime.management.status().database_revision,
                terminal: t.terminal.clone(),
                generation: t.terminal.generation(),
                epoch,
            }
        };
        for t in self.tabs.borrow().iter() {
            if let Some(b) = &t.binding {
                b.borrow_mut().focus(false);
            }
        }
        {
            let mut s = self.state.borrow_mut();
            s.token += 1;
            s.target = Some(target);
            s.active = None;
            s.query = None;
            s.pending = None;
            s.revision = u64::MAX;
            ui.set_history_token(s.token.to_string().into());
        }
        ui.set_history_query("".into());
        ui.set_history_error("".into());
        ui.set_history_busy(false);
        ui.set_history_open(true);
        self.runtime.controller.search(String::new());
        if search {
            ui.invoke_focus_history_search();
        } else {
            ui.invoke_focus_history_list();
        }
    }
    pub fn close(&self, ui: &NativeWindow, focus: bool) {
        self.runtime.controller.close();
        {
            let mut s = self.state.borrow_mut();
            s.target = None;
            s.token += 1;
            s.query = None;
            s.pending = None;
        }
        ui.set_history_open(false);
        ui.set_history_busy(false);
        if focus && !Self::blocked(ui) {
            ui.invoke_focus_terminal();
        }
    }
    fn choose(&self, ui: &NativeWindow, id: &str, token: &str) {
        if !ui.get_history_open() || !self.valid(ui) || ui.get_history_busy() {
            return;
        }
        let status = self.runtime.controller.status();
        let mut s = self.state.borrow_mut();
        if s.query.is_some() || s.token.to_string() != token {
            return;
        }
        let Some(entry) = status.entries.iter().find(|e| e.id == id) else {
            return;
        };
        let target = s.target.as_ref().unwrap().terminal.clone();
        if slint_term::core::fstty::Integration::history_input(&entry.command).is_none() {
            ui.set_history_error("历史命令包含无法填入的字符 / Invalid history command".into());
            return;
        }
        if target.is_local() && !target.snapshot().local_history_control {
            match self
                .desktop
                .start(desktop_actions::Request::CopyText(entry.command.clone()))
            {
                Ok(id) => s.pending = Some(Pending::Copy(id)),
                Err(e) => {
                    ui.set_history_error(e.to_string().into());
                    return;
                }
            }
        } else {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let command = entry.command.clone();
            self.runtime.executor.spawn(async move {
                let result = target
                    .input(TerminalInput::History(command))
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(result);
            });
            s.pending = Some(Pending::Input(rx));
        }
        ui.set_history_busy(true);
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let enabled = !self.runtime.management.status().mutating
            && !Self::blocked(ui)
            && self
                .tabs
                .borrow()
                .get(ui.get_active_tab() as usize)
                .is_some_and(|t| t.terminal.accepts_input() && t.binding.is_some());
        ui.set_history_enabled(enabled);
        if !ui.get_history_open() {
            return;
        }
        if !self.valid(ui) {
            self.close(ui, false);
            return;
        }
        let query = {
            let mut s = self.state.borrow_mut();
            if s.query
                .as_ref()
                .is_some_and(|(_, time)| time.elapsed() >= Duration::from_millis(200))
            {
                s.query.take().map(|q| q.0)
            } else {
                None
            }
        };
        if let Some(q) = query {
            self.runtime.controller.search(q);
        }
        let result = {
            let mut s = self.state.borrow_mut();
            match s.pending.as_mut() {
                Some(Pending::Input(rx)) => match rx.try_recv() {
                    Ok(v) => Some(v.map(|_| false)),
                    Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                        Some(Err("历史输入操作中断".into()))
                    }
                    Err(_) => None,
                },
                Some(Pending::Copy(id)) => self
                    .desktop
                    .status()
                    .completed
                    .filter(|(done, _)| done == id)
                    .map(|(_, r)| r.map(|_| true).map_err(|e| e.to_string())),
                None => None,
            }
        };
        if let Some(result) = result {
            self.state.borrow_mut().pending = None;
            ui.set_history_busy(false);
            match result {
                Ok(copied) => {
                    if copied {
                        if let Some(t) = &self.state.borrow().target {
                            t.terminal.report_issue(Some(
                                if ui.get_settings_english() {
                                    "Command copied; paste it into the terminal."
                                } else {
                                    "命令已复制，请在终端中粘贴。"
                                }
                                .into(),
                            ));
                        }
                    }
                    self.close(ui, true);
                    return;
                }
                Err(e) => ui.set_history_error(e.into()),
            }
        }
        let unchanged = {
            let s = self.state.borrow();
            s.query.is_some() || s.revision == self.runtime.controller.revision()
        };
        if unchanged {
            return;
        }
        let status = self.runtime.controller.status();
        let mut s = self.state.borrow_mut();
        s.revision = status.revision;
        let active = s
            .active
            .as_ref()
            .and_then(|id| status.entries.iter().position(|e| &e.id == id))
            .unwrap_or(status.entries.len().saturating_sub(1));
        s.active = status.entries.get(active).map(|e| e.id.clone());
        ui.set_history_rows(
            Rc::new(VecModel::from(
                status
                    .entries
                    .iter()
                    .map(|e| HistoryRow {
                        id: e.id.clone().into(),
                        command: e.command.clone().into(),
                        date: e.executed_at.clone().into(),
                        token: s.token.to_string().into(),
                    })
                    .collect::<Vec<_>>(),
            ))
            .into(),
        );
        ui.set_history_active(active as i32);
        ui.set_history_loading(status.busy);
        ui.set_history_more(status.more);
        ui.set_history_error(status.error.unwrap_or_default().into());
        ui.invoke_reveal_history_active();
    }
    fn navigate(&self, ui: &NativeWindow, direction: i32) {
        if !ui.get_history_open() || !self.valid(ui) || ui.get_history_busy() {
            return;
        }
        let status = self.runtime.controller.status();
        if status.entries.is_empty() {
            return;
        }
        let index = match direction {
            -2 => 0,
            2 => status.entries.len() - 1,
            n => (ui.get_history_active() as i64 + n as i64)
                .clamp(0, status.entries.len() as i64 - 1) as usize,
        };
        self.state.borrow_mut().active = Some(status.entries[index].id.clone());
        ui.set_history_active(index as i32);
        ui.invoke_reveal_history_active();
    }
    pub fn key(
        &self,
        ui: &NativeWindow,
        code: &str,
        m: Modifiers,
        repeat: bool,
        composing: bool,
        focused: bool,
    ) -> bool {
        if Self::blocked(ui) {
            self.state.borrow_mut().held = None;
            if ui.get_history_open() {
                self.close(ui, false);
            }
            return false;
        }
        {
            let mut s = self.state.borrow_mut();
            if s.held.as_deref() == Some(code) && repeat {
                return true;
            }
            if !repeat {
                s.held = None;
            }
        }
        if composing {
            return false;
        }
        let action = fstty_core::history::shortcut(
            &self.shortcuts.status().value,
            code,
            m,
            focused || ui.get_history_open(),
            false,
        );
        if let Some(search) = action {
            if !repeat {
                if ui.get_history_open() && !search {
                    self.close(ui, true);
                } else {
                    self.open(ui, search);
                }
            }
            return true;
        }
        if !ui.get_history_open() {
            return false;
        }
        if code == "Escape" {
            self.state.borrow_mut().held = Some(code.into());
            if !repeat {
                self.close(ui, true);
            }
            return true;
        }
        // Arrow keys belong to the grip. Enter must not apply a command here.
        if ui.get_history_grip_focused() {
            return false;
        }
        if code == "ArrowUp" || code == "ArrowDown" {
            self.navigate(ui, if code == "ArrowUp" { -1 } else { 1 });
            return true;
        }
        if code == "Enter" {
            self.state.borrow_mut().held = Some(code.into());
            if !repeat {
                let s = self.state.borrow();
                let id = s.active.clone();
                let token = s.token.to_string();
                drop(s);
                if let Some(id) = id {
                    self.choose(ui, &id, &token);
                }
            }
            return true;
        }
        false
    }
}
