//! A window observes application-owned startup work; disappearing views do not cancel it.
use crate::NativeWindow;
use fstty_core::startup::Controller;
use slint::ComponentHandle;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
#[derive(Clone)]
pub struct Ui {
    controller: Controller,
    active: Rc<Cell<bool>>,
    error: Rc<RefCell<Option<String>>>,
}
impl Ui {
    pub fn new(ui: &NativeWindow, controller: Controller) -> Self {
        let this = Self {
            controller,
            active: Default::default(),
            error: Default::default(),
        };
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_startup_retry(move || {
            if let Some(ui) = w.upgrade() {
                if allowed(&ui) {
                    t.start(&ui, None);
                }
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_startup_change(move |v| {
            if let Some(ui) = w.upgrade() {
                if allowed(&ui) {
                    t.start(&ui, Some(v));
                }
            }
        });
        this.sync(ui);
        this
    }
    fn start(&self, ui: &NativeWindow, value: Option<bool>) {
        if self.controller.status().busy {
            return;
        }
        *self.error.borrow_mut() = None;
        let r = match value {
            Some(v) => self.controller.set(v),
            None => self.controller.refresh(),
        };
        if let Err(e) = r {
            *self.error.borrow_mut() = Some(e.to_string());
        }
        self.publish(ui);
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let active = ui.get_settings_open() && ui.get_settings_page() == 0;
        if active && !self.active.replace(active) && !self.controller.status().busy {
            self.start(ui, None);
        } else {
            self.active.set(active);
        }
        self.publish(ui);
    }
    fn publish(&self, ui: &NativeWindow) {
        let s = self.controller.status();
        ui.set_startup_enabled(s.registration.as_ref().is_some_and(|v| v.enabled));
        ui.set_startup_writable(s.registration.as_ref().is_some_and(|v| v.can_change));
        ui.set_startup_confirmed(s.confirmed);
        ui.set_startup_busy(s.busy);
        ui.set_startup_saving(s.saving);
        ui.set_startup_error(
            self.error
                .borrow()
                .clone()
                .or_else(|| s.error.map(|e| e.to_string()))
                .unwrap_or_default()
                .into(),
        );
        ui.invoke_refresh_startup_controls();
    }
}
fn allowed(ui: &NativeWindow) -> bool {
    ui.get_settings_open()
        && ui.get_settings_page() == 0
        && !(ui.get_policy_open()
            || (ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing()))
        && !ui.get_about_history_open()
        && !ui.get_credentials_open()
        && ui.get_recording_action() < 0
        && !ui.get_light_blocking()
        && !ui.get_general_busy()
        && !ui.get_shortcuts_saving()
}
