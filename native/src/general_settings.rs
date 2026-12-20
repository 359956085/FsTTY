//! Native fields publish confirmed settings only. Proxy drafts remain local to the view.
use crate::{runtime::Workspace, NativeWindow};
use fstty_core::{
    desktop_actions::{self, Outcome, Pending, Request},
    general_settings::{Change, Controller},
    models::Language,
};
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc};
#[derive(Default)]
struct State {
    revision: Option<u64>,
    proxy_submitted: bool,
    error: Option<String>,
    log_directory: Option<Pending>,
    log_error: Option<String>,
}
#[derive(Clone)]
pub struct Ui {
    pub controller: Controller,
    workspace: Workspace,
    desktop: desktop_actions::Controller,
    state: Rc<RefCell<State>>,
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        controller: Controller,
        workspace: Workspace,
        desktop: desktop_actions::Controller,
    ) -> Self {
        let this = Self {
            controller,
            workspace,
            desktop,
            state: Default::default(),
        };
        ui.set_general_proxy_address(this.controller.status().value.proxy_address.into());
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_general_language(move |index| {
            if let Some(ui) = w.upgrade() {
                let language = match index {
                    0 => Language::ZhCn,
                    1 => Language::EnUs,
                    _ => return,
                };
                t.change(&ui, Change::Language(language), false);
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_general_highlight(move |on| {
            if let Some(ui) = w.upgrade() {
                t.change(&ui, Change::LocalHighlight(on), false);
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_general_clipboard(move |on| {
            if let Some(ui) = w.upgrade() {
                t.change(&ui, Change::RemoteClipboard(on), false);
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_general_proxy_toggle(move |on| {
            if let Some(ui) = w.upgrade() {
                t.change(
                    &ui,
                    Change::Proxy {
                        enabled: on,
                        address: ui.get_general_proxy_address().to_string(),
                    },
                    true,
                );
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_general_proxy_commit(move || {
            if let Some(ui) = w.upgrade() {
                t.change(
                    &ui,
                    Change::Proxy {
                        enabled: t.controller.status().value.proxy_enabled,
                        address: ui.get_general_proxy_address().to_string(),
                    },
                    true,
                );
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_general_log_inputs_change(move |on| {
            if let Some(ui) = w.upgrade() {
                t.change(&ui, Change::LogInputs(on), false);
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_log_directory_open(move || {
            if let Some(ui) = w.upgrade() {
                if !allowed(&ui) || t.state.borrow().log_directory.is_some() {
                    return;
                }
                let mut state = t.state.borrow_mut();
                state.log_error = None;
                match t.desktop.start_observed(Request::OpenLogDirectory) {
                    Ok(p) => state.log_directory = Some(p),
                    Err(e) => state.log_error = Some(e.to_string()),
                }
                drop(state);
                t.sync(&ui);
            }
        });
        this.sync(ui);
        this
    }
    pub fn commit_before_close(&self, ui: &NativeWindow) {
        if ui.get_settings_open() && !self.controller.status().saving {
            let result = self.controller.change(Change::Proxy {
                enabled: self.controller.status().value.proxy_enabled,
                address: ui.get_general_proxy_address().to_string(),
            });
            if let Err(e) = result {
                log_proxy_draft(e);
            }
        }
    }
    fn change(&self, ui: &NativeWindow, change: Change, proxy: bool) {
        if self.controller.status().saving {
            return;
        }
        if !allowed(ui) {
            return;
        }
        self.state.borrow_mut().error = None;
        match self.controller.change(change) {
            Ok(()) => {
                if proxy {
                    self.state.borrow_mut().proxy_submitted = true;
                }
            }
            Err(e) => self.state.borrow_mut().error = Some(e.to_string()),
        };
        self.sync(ui);
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let s = self.controller.status();
        let english = s.value.language == Language::EnUs;
        ui.set_settings_english(english);
        ui.set_general_language_index(i32::from(english));
        ui.set_general_busy(s.saving);
        ui.set_general_highlight_enabled(s.value.local_highlight);
        ui.set_general_clipboard_enabled(s.value.remote_clipboard);
        ui.set_general_proxy_enabled(s.value.proxy_enabled);
        ui.set_general_log_inputs(s.value.log_inputs);
        ui.invoke_refresh_general_controls();
        let mut state = self.state.borrow_mut();
        if let Some(result) = state.log_directory.as_ref().and_then(Pending::result) {
            state.log_directory = None;
            state.log_error = match result {
                Ok(Outcome::LogDirectoryOpened) => None,
                Ok(_) => Some("Unexpected log-folder reply / 日志目录返回结果无效".into()),
                Err(e) => Some(e.to_string()),
            };
        }
        ui.set_log_directory_opening(self.desktop.status().busy || state.log_directory.is_some());
        ui.set_log_directory_error(state.log_error.clone().unwrap_or_default().into());
        if !s.saving && state.proxy_submitted {
            if s.error.is_none() {
                ui.set_general_proxy_address(s.value.proxy_address.clone().into());
            }
            state.proxy_submitted = false;
        }
        if state.revision != Some(s.revision) {
            self.workspace
                .set_remote_clipboard(s.value.remote_clipboard);
            state.revision = Some(s.revision);
        }
        ui.set_general_error(
            state
                .error
                .clone()
                .or_else(|| s.error.map(|e| e.to_string()))
                .unwrap_or_default()
                .into(),
        );
    }
}

fn log_proxy_draft(_error: fstty_core::models::AppError) {
    eprintln!("Proxy draft could not be saved; confirmed setting retained.");
}

fn allowed(ui: &NativeWindow) -> bool {
    !(ui.get_policy_open()
        || (ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing()))
        && !ui.get_about_history_open()
        && !ui.get_credentials_open()
        && ui.get_settings_open()
        && ui.get_recording_action() < 0
        && !ui.get_light_blocking()
        && !ui.get_shortcuts_saving()
}
