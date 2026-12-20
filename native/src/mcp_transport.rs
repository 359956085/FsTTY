//! View state contains only editable port text and modal identity; workers belong to the application.
use crate::NativeWindow;
use fstty_core::{
    desktop_actions::{self, Outcome as DesktopOutcome, Request},
    font_input::Modifiers,
    mcp_transport::{self, Action, Client, Controller, Transport},
};
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc};
#[derive(Default)]
struct State {
    active: bool,
    port: String,
    known: Option<u16>,
    error: Option<String>,
    open: bool,
    http: bool,
    client: i32,
    pending: bool,
    focus: i32,
    held: Option<String>,
    copy: Option<desktop_actions::Pending>,
}
#[derive(Clone)]
pub struct Ui {
    controller: Controller,
    desktop: desktop_actions::Controller,
    state: Rc<RefCell<State>>,
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        controller: Controller,
        desktop: desktop_actions::Controller,
    ) -> Self {
        let t = Self {
            controller,
            desktop,
            state: Default::default(),
        };
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_transport_action(move |a, v| {
            if let Some(ui) = w.upgrade() {
                if allowed(&ui) {
                    let a = match a {
                        0 => Action::Read,
                        1 => Action::Stdio(v),
                        2 => Action::Http(v),
                        4 => Action::Rotate,
                        _ => return,
                    };
                    x.submit(&ui, a);
                }
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_transport_edit(move |raw| {
            if let Some(ui) = w.upgrade() {
                if allowed(&ui) && !x.controller.status().busy {
                    let mut s = x.state.borrow_mut();
                    s.port = raw.into();
                    s.error = None;
                }
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_transport_commit(move |raw| {
            if let Some(ui) = w.upgrade() {
                if allowed(&ui) {
                    x.state.borrow_mut().port = raw.into();
                    x.commit(&ui);
                }
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_config_open_request(move |http| {
            if let Some(ui) = w.upgrade() {
                if allowed(&ui) {
                    let mut s = x.state.borrow_mut();
                    s.open = true;
                    s.http = http;
                    s.client = 1;
                    s.pending = true;
                    s.error = None;
                    drop(s);
                    if http {
                        x.commit(&ui);
                    }
                    x.sync(&ui);
                    ui.invoke_focus_config(0);
                }
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_config_close(move || {
            if let Some(ui) = w.upgrade() {
                x.close(&ui);
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_config_select(move |i| {
            if let Some(ui) = w.upgrade() {
                if x.state.borrow().open
                    && !x.controller.status().busy
                    && Client::from_index(i).is_some()
                {
                    let mut s = x.state.borrow_mut();
                    s.client = i;
                    s.pending = true;
                    drop(s);
                    x.sync(&ui);
                }
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_config_retry(move || {
            if let Some(ui) = w.upgrade() {
                if x.state.borrow().open && !x.controller.status().busy {
                    x.state.borrow_mut().pending = true;
                    x.sync(&ui);
                }
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_config_copy(move || {
            if let Some(ui) = w.upgrade() {
                let status = x.controller.status();
                if x.state.borrow().open && !status.busy && x.state.borrow().copy.is_none() {
                    if let Some(text) = status.preview {
                        match x
                            .desktop
                            .start_observed(Request::CopyText(text.to_string()))
                        {
                            Ok(p) => x.state.borrow_mut().copy = Some(p),
                            Err(e) => x.state.borrow_mut().error = Some(e.to_string()),
                        }
                    }
                    x.sync(&ui);
                }
            }
        });
        let x = t.clone();
        ui.on_config_focused(move |i| x.state.borrow_mut().focus = i);
        t.sync(ui);
        t
    }
    fn submit(&self, ui: &NativeWindow, a: Action) {
        self.state.borrow_mut().error = self.controller.submit(a).err().map(|e| e.to_string());
        self.sync(ui);
    }
    fn commit(&self, ui: &NativeWindow) {
        if self.controller.status().busy {
            return;
        }
        let raw = self.state.borrow().port.clone();
        let Some(port) = mcp_transport::parse_port(&raw) else {
            self.state.borrow_mut().error = Some(
                if ui.get_settings_english() {
                    "Port must be an integer from 1 to 65535"
                } else {
                    "端口必须为 1～65535 的整数"
                }
                .into(),
            );
            self.state.borrow_mut().pending = false;
            return;
        };
        if self
            .controller
            .status()
            .value
            .as_ref()
            .is_some_and(|v| v.port == port)
        {
            return;
        }
        self.submit(ui, Action::Port(port));
    }
    fn close(&self, ui: &NativeWindow) {
        if self.state.borrow().copy.is_some() {
            return;
        }
        self.state.borrow_mut().open = false;
        self.state.borrow_mut().pending = false;
        self.state.borrow_mut().error = None;
        self.controller.dismiss_preview();
        self.sync(ui);
        if ui.get_settings_open() && ui.get_settings_page() == 3 {
            ui.invoke_show_transports();
        }
    }
    pub fn prepare_local_setup(&self, ui: &NativeWindow, http: bool) -> bool {
        if http {
            self.commit(ui);
        }
        self.state.borrow().error.is_none()
            && (self.controller.status().confirmed || self.controller.status().busy)
    }
    pub fn commit_before_close(&self, ui: &NativeWindow) {
        if ui.get_settings_open()
            && ui.get_settings_page() == 3
            && !self.state.borrow().open
            && self.controller.status().confirmed
        {
            self.commit(ui);
        }
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let active = ui.get_settings_open() && ui.get_settings_page() == 3;
        let (entered, left) = {
            let mut s = self.state.borrow_mut();
            let was = s.active;
            s.active = active;
            (active && !was, !active && was)
        };
        if left && !self.state.borrow().open && self.controller.status().confirmed {
            self.commit(ui);
        }
        if !active && self.state.borrow().open {
            let mut s = self.state.borrow_mut();
            s.open = false;
            s.pending = false;
            drop(s);
            self.controller.dismiss_preview();
        }
        if entered && !self.controller.status().busy {
            let _ = self.controller.submit(Action::Read);
        }
        let copy = self.state.borrow().copy.as_ref().and_then(|p| p.result());
        if let Some(r) = copy {
            self.state.borrow_mut().copy = None;
            match r {
                Ok(DesktopOutcome::Copied) => self.close(ui),
                Ok(_) => {
                    self.state.borrow_mut().error =
                        Some("Clipboard reply invalid / 剪贴板返回无效".into())
                }
                Err(e) => self.state.borrow_mut().error = Some(e.to_string()),
            }
        }
        let status = self.controller.status();
        let launch = {
            let s = self.state.borrow();
            s.open && s.pending && !status.busy
        };
        if launch {
            self.state.borrow_mut().pending = false;
            if status.confirmed {
                let s = self.state.borrow();
                let action = Action::Preview(
                    if s.http {
                        Transport::Http
                    } else {
                        Transport::Stdio
                    },
                    Client::from_index(s.client).unwrap_or(Client::Codex),
                );
                drop(s);
                if let Err(e) = self.controller.submit(action) {
                    self.state.borrow_mut().error = Some(e.to_string());
                }
            }
        }
        let status = self.controller.status();
        let mut s = self.state.borrow_mut();
        if let Some(v) = status.value.as_ref() {
            if s.known != Some(v.port) {
                if s.known.is_none() || s.port == s.known.unwrap().to_string() {
                    s.port = v.port.to_string();
                }
                s.known = Some(v.port);
            }
            ui.set_transport_stdio(v.stdio);
            ui.set_transport_http(v.http);
            ui.set_transport_status(
                format!(
                    "{} http://0.0.0.0:{}/mcp",
                    if v.running {
                        if ui.get_settings_english() {
                            "Running:"
                        } else {
                            "运行中："
                        }
                    } else if ui.get_settings_english() {
                        "Stopped; configured address:"
                    } else {
                        "已停止；配置地址："
                    },
                    v.running_port.unwrap_or(v.port)
                )
                .into(),
            );
        }
        let error = s.error.clone().or(status.error).unwrap_or_default();
        ui.set_transport_confirmed(status.confirmed);
        ui.set_transport_busy(status.busy);
        ui.set_transport_port(s.port.clone().into());
        ui.set_transport_error(error.clone().into());
        ui.set_config_open(s.open);
        ui.set_config_http(s.http);
        ui.set_config_busy(status.busy || s.copy.is_some() || s.pending);
        ui.set_config_client(s.client);
        ui.set_config_error(error.into());
        ui.set_config_text(status.preview.as_deref().unwrap_or_default().into());
        drop(s);
        ui.invoke_refresh_transports();
        ui.invoke_refresh_config();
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
        if !self.state.borrow().open || composing {
            return false;
        }
        if code == "Escape" {
            if !repeat {
                self.state.borrow_mut().held = Some(code.into());
                self.close(ui);
            }
            return true;
        }
        if code == "Tab" {
            if repeat || m.ctrl || m.alt || m.meta {
                return true;
            }
            let status = self.controller.status();
            let busy = status.busy || self.state.borrow().copy.is_some();
            let mut actions = vec![0, 2];
            if !busy {
                actions = vec![0, 1, 2, 3];
                if status.preview.is_some() {
                    actions.push(4);
                }
            }
            let i = actions
                .iter()
                .position(|i| *i == self.state.borrow().focus)
                .unwrap_or(0);
            let next = if m.shift {
                (i + actions.len() - 1) % actions.len()
            } else {
                (i + 1) % actions.len()
            };
            ui.invoke_focus_config(actions[next]);
            return true;
        }
        false
    }
}
fn allowed(ui: &NativeWindow) -> bool {
    ui.get_settings_open()
        && ui.get_settings_page() == 3
        && !ui.get_policy_open()
        && !(ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing())
        && !ui.get_credentials_open()
        && !ui.get_about_history_open()
        && !ui.get_light_blocking()
        && ui.get_recording_action() < 0
}
