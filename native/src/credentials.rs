//! The window holds only non-secret metadata and focus; the app retains approval operations.
use crate::{catalogue, CredentialRow, NativeWindow};
use fstty_core::{
    credential_management::{Action, Controller},
    font_input::Modifiers,
    models::CredentialState,
};
use slint::{ComponentHandle, Model, VecModel};
use std::{cell::RefCell, rc::Rc};
#[derive(Default)]
struct State {
    open: bool,
    rendered: Option<(u64, bool)>,
    busy: bool,
    held: Option<String>,
    error: Option<String>,
}
#[derive(Clone)]
pub struct Ui {
    controller: Controller,
    runtime: Rc<catalogue::Runtime>,
    state: Rc<RefCell<State>>,
    rows: Rc<VecModel<CredentialRow>>,
}
impl Ui {
    pub fn new(ui: &NativeWindow, runtime: Rc<catalogue::Runtime>) -> Self {
        let this = Self {
            controller: runtime.credentials.clone(),
            runtime,
            state: Default::default(),
            rows: Rc::new(VecModel::default()),
        };
        ui.set_credentials_rows(this.rows.clone().into());
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_credentials_show(move || {
            if let Some(ui) = w.upgrade() {
                t.open(&ui);
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_credentials_close(move || {
            if let Some(ui) = w.upgrade() {
                t.close(&ui);
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_credentials_refresh(move || {
            if let Some(ui) = w.upgrade() {
                t.request(&ui, Action::Refresh);
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_credentials_repair(move || {
            if let Some(ui) = w.upgrade() {
                let r = t.revision();
                t.request(&ui, Action::Repair(r));
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_credentials_batch_migrate(move || {
            if let Some(ui) = w.upgrade() {
                let r = t.revision();
                t.request(&ui, Action::Batch(r));
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_credentials_migrate(move |id, token| {
            if let Some(ui) = w.upgrade() {
                if let Ok(r) = token.parse() {
                    t.request(&ui, Action::One(r, id.to_string()));
                }
            }
        });
        this.sync(ui);
        this
    }
    fn revision(&self) -> u64 {
        self.state.borrow().rendered.map_or(0, |v| v.0)
    }
    fn open(&self, ui: &NativeWindow) {
        if self.state.borrow().open
            || (ui.get_policy_open()
                || (ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing()))
            || ui.get_about_history_open()
            || !ui.get_settings_open()
            || ui.get_recording_action() >= 0
            || ui.get_light_blocking()
            || ui.get_manage_confirm() >= 0
            || self.runtime.sessions.status().busy
            || self.runtime.sessions.status().stale
            || self.runtime.desktop.status().busy
        {
            return;
        }
        self.state.borrow_mut().open = true;
        self.request(ui, Action::Refresh);
    }
    fn request(&self, ui: &NativeWindow, action: Action) {
        if !self.state.borrow().open || self.controller.status().busy {
            return;
        }
        self.state.borrow_mut().error = self.controller.start(action).err().map(|e| e.to_string());
        self.sync(ui);
    }
    fn close(&self, ui: &NativeWindow) {
        if self.controller.status().busy {
            return;
        }
        self.state.borrow_mut().open = false;
        self.sync(ui);
        ui.invoke_focus_credential_settings();
    }
    pub fn sync(&self, ui: &NativeWindow) {
        self.runtime.refresh_credentials();
        let s = self.controller.status();
        let english = ui.get_settings_english();
        let mut state = self.state.borrow_mut();
        ui.set_credentials_open(state.open);
        ui.set_credentials_busy(s.busy);
        ui.set_credentials_loaded(s.snapshot.is_some());
        ui.set_credentials_available(s.snapshot.as_ref().is_some_and(|v| v.available));
        ui.set_credentials_required(s.snapshot.as_ref().is_some_and(|v| v.required));
        ui.set_credentials_batch(
            s.snapshot
                .as_ref()
                .is_some_and(|v| v.required && v.available && v.candidates().next().is_some()),
        );
        ui.set_credentials_message(
            s.snapshot
                .as_ref()
                .and_then(|v| v.message.clone())
                .unwrap_or_default()
                .into(),
        );
        ui.set_credentials_error(
            state
                .error
                .clone()
                .or_else(|| s.error.clone().map(|e| e.to_string()))
                .unwrap_or_default()
                .into(),
        );
        if state.rendered != Some((s.revision, english)) {
            self.rows.set_vec(
                s.snapshot
                    .as_ref()
                    .map(|v| {
                        v.entries
                            .iter()
                            .map(|e| CredentialRow {
                                id: e.id.clone().into(),
                                name: e.name.clone().into(),
                                state: state_name(e.state, english).into(),
                                eligible: v.required
                                    && v.available
                                    && !matches!(e.state, CredentialState::Stored),
                                token: s.revision.to_string().into(),
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
            );
            state.rendered = Some((s.revision, english));
        }
        let focus = state.open && (state.busy != s.busy);
        state.busy = s.busy;
        drop(state);
        if focus {
            ui.invoke_focus_credential_action(if s.busy { -1 } else { 0 });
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
        if repeat && self.state.borrow().held.as_deref() == Some(code) {
            return true;
        }
        if !repeat {
            self.state.borrow_mut().held = None;
        }
        if !self.state.borrow().open {
            return false;
        }
        if composing || repeat || self.controller.status().busy {
            return true;
        }
        match code {
            "Escape" => {
                self.state.borrow_mut().held = Some(code.into());
                self.close(ui);
            }
            "Tab" => {
                let mut order = vec![1];
                if ui.get_credentials_loaded()
                    && ui.get_credentials_required()
                    && !ui.get_credentials_available()
                {
                    order.push(2);
                }
                if ui.get_credentials_batch() {
                    order.push(3);
                }
                order.extend(
                    self.rows
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| r.eligible)
                        .map(|(i, _)| i as i32 + 10),
                );
                order.push(4);
                order.push(0);
                let current = order
                    .iter()
                    .position(|v| *v == ui.get_credentials_focused())
                    .unwrap_or(order.len() - 1);
                let next = if m.shift {
                    (current + order.len() - 1) % order.len()
                } else {
                    (current + 1) % order.len()
                };
                ui.invoke_focus_credential_action(order[next]);
            }
            "Enter" | "Space" => {
                self.state.borrow_mut().held = Some(code.into());
                match ui.get_credentials_focused() {
                    0 | 4 => self.close(ui),
                    1 => self.request(ui, Action::Refresh),
                    2 => self.request(ui, Action::Repair(self.revision())),
                    3 => self.request(ui, Action::Batch(self.revision())),
                    i if i >= 10 => {
                        if let Some(row) = self.rows.row_data((i - 10) as usize) {
                            if let Ok(r) = row.token.parse() {
                                self.request(ui, Action::One(r, row.id.to_string()));
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        true
    }
}
fn state_name(s: CredentialState, en: bool) -> &'static str {
    match (s, en) {
        (CredentialState::Stored, true) => "Managed",
        (CredentialState::Stored, false) => "已托管",
        (CredentialState::Missing, true) => "Credentials missing",
        (CredentialState::Missing, false) => "缺少凭据",
        (CredentialState::NotRequired, true) => "Key import required",
        (CredentialState::NotRequired, false) => "需要导入私钥",
        (CredentialState::MigrationRequired, true) => "Migration required",
        (CredentialState::MigrationRequired, false) => "等待迁移",
        (CredentialState::CleanupPending, true) => "Legacy copies remain",
        (CredentialState::CleanupPending, false) => "仍有旧副本",
        (CredentialState::ServiceUnavailable, true) => "Service unavailable",
        (CredentialState::ServiceUnavailable, false) => "服务不可用",
    }
}
