//! Settings UI orchestration. The app owns database jobs; dialogs only return selected paths.
use crate::NativeWindow;
use fstty_backend::native::NativeHost;
use fstty_core::{
    desktop_actions::{self, Request},
    history_management::{Action, Controller, ResultFuture, Store},
};
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc, sync::Arc};
struct Backend(NativeHost);
impl Store for Backend {
    fn run(&self, a: Action) -> ResultFuture<'_> {
        Box::pin(self.0.manage_command_history(a))
    }
}
pub fn start(host: NativeHost, executor: tokio::runtime::Handle) -> Controller {
    Controller::new(Arc::new(Backend(host)), executor)
}
#[derive(Default)]
struct State {
    confirm: Option<Action>,
    pending: Option<(u64, bool)>,
    error: Option<String>,
    held: Option<String>,
    visible: bool,
    refresh: bool,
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
        let this = Self {
            controller,
            desktop,
            state: Default::default(),
        };
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_manage_action(move |a| {
            if let Some(ui) = weak.upgrade() {
                next.begin(&ui, a);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_manage_accept(move |accept| {
            if let Some(ui) = weak.upgrade() {
                let focus = if matches!(next.state.borrow().confirm, Some(Action::Deduplicate(_))) {
                    1
                } else {
                    4
                };
                let action = next.state.borrow_mut().confirm.take();
                if accept {
                    if let Some(a) = action {
                        next.request(a);
                    }
                }
                next.sync(&ui);
                ui.invoke_focus_manage(focus);
            }
        });
        this.sync(ui);
        this
    }
    fn request(&self, a: Action) {
        if let Err(e) = self.controller.start(a) {
            self.state.borrow_mut().error = Some(e.to_string());
        }
    }
    pub fn begin(&self, ui: &NativeWindow, a: i32) {
        if (ui.get_policy_open()
            || (ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing()))
            || ui.get_about_history_open()
            || ui.get_credentials_open()
            || !ui.get_settings_open()
            || ui.get_light_blocking()
            || ui.get_recording_action() >= 0
            || self.controller.status().busy
            || self.state.borrow().pending.is_some()
            || self.state.borrow().confirm.is_some()
        {
            return;
        }
        self.state.borrow_mut().error = None;
        let settings = self.controller.status().settings;
        match a {
            0 => self.request(Action::Load),
            1 => {
                if let Some(s) = settings {
                    if !s.deduplicate && s.duplicate_count > 0 {
                        self.state.borrow_mut().confirm = Some(Action::Deduplicate(true));
                    } else {
                        self.request(Action::Deduplicate(!s.deduplicate));
                    }
                }
            }
            2 | 3 => {
                let save = a == 3;
                match self.desktop.start(Request::HistoryFile {
                    owner: crate::window_owner(ui),
                    save,
                    english: ui.get_settings_english(),
                }) {
                    Ok(id) => self.state.borrow_mut().pending = Some((id, save)),
                    Err(e) => self.state.borrow_mut().error = Some(e.to_string()),
                }
            }
            4 if settings.as_ref().is_some_and(|s| s.entry_count > 0) => {
                self.state.borrow_mut().confirm = Some(Action::Clear);
            }

            _ => {}
        }
        self.sync(ui);
        if self.state.borrow().confirm.is_some() {
            ui.invoke_focus_manage_confirm();
        }
    }
    pub fn sync(&self, ui: &NativeWindow) {
        if !ui.get_settings_open() {
            let mut s = self.state.borrow_mut();
            s.confirm = None;
            s.pending = None;
        }
        let pending = self.state.borrow().pending;
        if let Some((id, save)) = pending {
            if let Some((done, result)) = self.desktop.status().completed {
                if id == done {
                    self.state.borrow_mut().pending = None;
                    match result {
                        Ok(desktop_actions::Outcome::HistoryFile(Some(path)))
                            if ui.get_settings_open() =>
                        {
                            self.request(if save {
                                Action::Export(path)
                            } else {
                                Action::Import(path)
                            })
                        }
                        Ok(desktop_actions::Outcome::HistoryFile(_)) => {}
                        Err(e) => self.state.borrow_mut().error = Some(e.to_string()),
                        _ => self.state.borrow_mut().error = Some("历史文件选择结果无效".into()),
                    }
                }
            }
        }
        {
            let mut s = self.state.borrow_mut();
            if ui.get_settings_open() && !s.visible {
                s.refresh = true;
            }
            s.visible = ui.get_settings_open();
        }
        let mut status = self.controller.status();
        if ui.get_settings_open()
            && self.state.borrow().refresh
            && !status.busy
            && self.state.borrow().pending.is_none()
        {
            self.state.borrow_mut().refresh = false;
            self.request(Action::Load);
            status = self.controller.status();
        }
        let english = ui.get_settings_english();
        let busy = status.busy || self.state.borrow().pending.is_some();
        ui.set_manage_busy(busy);
        ui.set_manage_loaded(status.settings.is_some());
        let (settings_count, duplicates, dedupe) =
            status.settings.as_ref().map_or((0, 0, false), |s| {
                (s.entry_count, s.duplicate_count, s.deduplicate)
            });
        ui.set_manage_count(settings_count.to_string().into());
        ui.set_manage_duplicates(duplicates.to_string().into());
        ui.set_manage_dedupe(dedupe);
        let confirm = self.state.borrow().confirm.clone();
        let kind = match confirm {
            Some(Action::Deduplicate(_)) => 1,
            Some(Action::Clear) => 4,
            _ => -1,
        };
        ui.set_manage_confirm(kind);
        ui.set_manage_confirm_text(if kind==1{if english{format!("Merge {duplicates} existing duplicate records and keep the latest occurrence of each command? This cannot be undone.")}else{format!("合并当前 {duplicates} 条重复记录，仅保留每条命令的最新记录？此操作无法撤销。")}}else if english{"Clear all command history? Running terminals are preserved. This cannot be undone.".into()}else{"清空全部命令历史？正在运行的终端不受影响。此操作无法撤销。".into()}.into());
        ui.set_manage_error(
            self.state
                .borrow()
                .error
                .clone()
                .or_else(|| status.error.map(|e| e.to_string()))
                .unwrap_or_default()
                .into(),
        );
        let message = if busy {
            if english {
                "Working…".into()
            } else {
                "正在处理…".into()
            }
        } else if let Some(i) = status.imported {
            if english {
                format!(
                    "Imported {}, merged {}, total {}.",
                    i.imported_count, i.merged_count, i.total_count
                )
            } else {
                format!(
                    "导入 {}，合并 {}，总计 {}。",
                    i.imported_count, i.merged_count, i.total_count
                )
            }
        } else {
            match (status.last, english) {
                (Some(Action::Clear), true) => "History cleared.",
                (Some(Action::Clear), false) => "历史已清空。",
                (Some(Action::Deduplicate(_)), true) => "History setting saved.",
                (Some(Action::Deduplicate(_)), false) => "历史设置已保存。",
                (Some(Action::Export(_)), true) => "History exported.",
                (Some(Action::Export(_)), false) => "历史已导出。",
                _ => "",
            }
            .into()
        };
        ui.set_manage_result(
            if ui.get_manage_error().is_empty() {
                message
            } else {
                String::new()
            }
            .into(),
        );
    }
    pub fn key(
        &self,
        ui: &NativeWindow,
        code: &str,
        m: fstty_core::font_input::Modifiers,
        repeat: bool,
        composing: bool,
    ) -> bool {
        if repeat && self.state.borrow().held.as_deref() == Some(code) {
            return true;
        }
        if !repeat {
            self.state.borrow_mut().held = None;
        }
        if self.state.borrow().confirm.is_none() {
            return false;
        }
        if composing {
            return true;
        }
        match code {
            "Escape" => {
                self.state.borrow_mut().held = Some(code.into());
                if !repeat {
                    ui.invoke_manage_accept(false);
                }
            }
            "Tab" => ui.invoke_manage_confirm_next(m.shift),
            "Enter" | "Space" => {
                self.state.borrow_mut().held = Some(code.into());
                if !repeat {
                    ui.invoke_manage_accept(ui.get_manage_confirm_focused() == 1);
                }
            }
            _ => {}
        }
        true
    }
}
