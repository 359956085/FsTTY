//! Explicit user attestation for unmarked remote Shells. Never infers readiness from text or time.
use crate::{
    runtime::{IntegrationTicket, TerminalHandle, Workspace},
    NativeWindow, TabView,
};
use fstty_core::{font_input::Modifiers, models::ShellName};
use slint::{ComponentHandle, Model};
use std::{cell::RefCell, rc::Rc};
#[derive(Clone)]
pub struct Ui {
    app: Workspace,
    tabs: Rc<RefCell<Vec<TabView>>>,
    target: Rc<RefCell<Option<(TerminalHandle, IntegrationTicket)>>>,
    held: Rc<RefCell<Option<String>>>,
}
impl Ui {
    pub fn new(ui: &NativeWindow, app: Workspace, tabs: Rc<RefCell<Vec<TabView>>>) -> Self {
        let this = Self {
            app,
            tabs,
            target: Default::default(),
            held: Default::default(),
        };
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_shell_integration_open(move || {
            if let Some(ui) = weak.upgrade() {
                next.open(&ui);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_shell_integration_confirm(move |yes| {
            if let Some(ui) = weak.upgrade() {
                next.confirm(&ui, yes);
            }
        });
        this
    }
    fn blocked(ui: &NativeWindow) -> bool {
        ui.get_settings_open()
            || ui.get_light_blocking()
            || ui.get_editor_open()
            || ui.get_group_open()
            || ui.get_context_open()
            || ui.get_work_menu_open()
            || ui.get_history_open()
            || ui.get_manage_confirm() >= 0
    }
    fn active(&self, ui: &NativeWindow) -> Option<TerminalHandle> {
        self.tabs
            .borrow()
            .get(ui.get_active_tab() as usize)
            .map(|t| t.terminal.clone())
            .filter(|t| self.app.terminals().iter().any(|a| a.same_instance(t)))
    }
    fn valid(&self, ui: &NativeWindow, t: &TerminalHandle, ticket: &IntegrationTicket) -> bool {
        !Self::blocked(ui)
            && self.active(ui).is_some_and(|a| a.same_instance(t))
            && t.integration_is_current(ticket)
    }
    fn open(&self, ui: &NativeWindow) {
        if Self::blocked(ui) || ui.get_shell_confirm_open() {
            return;
        }
        if ui
            .get_panes()
            .row_data(ui.get_active_tab() as usize)
            .is_some_and(|p| !p.preedit.is_empty())
        {
            return;
        }
        let Some(t) = self.active(ui) else {
            return;
        };
        if t.snapshot()
            .issue
            .as_deref()
            .is_some_and(|m| m.starts_with("Shell integration:") || m.starts_with("Shell 集成："))
        {
            t.report_issue(None);
        }
        let Some(ticket) = t.integration_ticket() else {
            return;
        };
        let shell = match t.snapshot().integration_shell {
            Some(ShellName::Bash) => "Bash",
            Some(ShellName::Zsh) => "Zsh",
            _ => return,
        };
        let message = if ui.get_settings_english() {
            format!("Detected login Shell: {shell}. Confirm that this terminal is now at an idle {shell} prompt, with no unfinished input or foreground program. Confirm runs one integration script in this connection for directory tracking and command history. Otherwise cancel and return to the prompt first.")
        } else {
            format!("检测到登录 Shell：{shell}。请确认当前终端已回到 {shell} 的空闲提示符，没有未提交的输入或正在运行的程序。确认后将在此连接运行一次集成脚本，用于目录跟随和命令历史。否则请取消，回到提示符后再试。")
        };
        for tab in self.tabs.borrow().iter() {
            if let Some(b) = &tab.binding {
                b.borrow_mut().focus(false);
            }
        }
        *self.target.borrow_mut() = Some((t, ticket));
        ui.set_shell_confirm_message(message.into());
        ui.set_shell_confirm_open(true);
        ui.invoke_focus_shell_confirmation();
    }
    pub fn cancel(&self, ui: &NativeWindow, focus: bool) {
        self.target.borrow_mut().take();
        ui.set_shell_confirm_open(false);
        if focus && !Self::blocked(ui) {
            if self
                .active(ui)
                .is_some_and(|t| t.integration_ticket().is_some())
            {
                ui.invoke_focus_shell_button();
            } else if self
                .active(ui)
                .is_some_and(|t| t.snapshot().phase == crate::runtime::Phase::Restored)
            {
                ui.invoke_focus_restored();
            } else {
                ui.invoke_focus_terminal();
            }
        }
    }
    fn changed(&self, ui: &NativeWindow, t: &TerminalHandle) {
        if t.snapshot().phase == crate::runtime::Phase::Running
            && t.snapshot().remote_shell.can_confirm()
            && self.active(ui).is_some_and(|a| a.same_instance(t))
        {
            t.report_issue(Some(if ui.get_settings_english() { "Shell integration: terminal state changed; return to an idle prompt and confirm again" } else { "Shell 集成：终端状态已变化，请回到空闲提示符后重新确认" }.into()));
        }
    }
    fn confirm(&self, ui: &NativeWindow, yes: bool) {
        if !ui.get_shell_confirm_open() {
            return;
        }
        let target = self.target.borrow_mut().take();
        ui.set_shell_confirm_open(false);
        if yes {
            if let Some((t, ticket)) = target {
                if self.valid(ui, &t, &ticket) {
                    if let Err(e) = self.app.confirm_integration(t.clone(), ticket) {
                        t.report_issue(Some(format!("Shell integration: {e}")));
                    }
                } else {
                    self.changed(ui, &t);
                }
            }
        }
        if !Self::blocked(ui) {
            if yes {
                ui.invoke_focus_terminal();
            } else {
                ui.invoke_focus_shell_button();
            }
        }
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let invalid =
            self.target.borrow().as_ref().is_some_and(|(t, ticket)| {
                !ui.get_shell_confirm_open() || !self.valid(ui, t, ticket)
            });
        if invalid {
            if let Some((t, _)) = self.target.borrow().as_ref() {
                self.changed(ui, t);
            }
            self.cancel(ui, !Self::blocked(ui));
        }
        ui.set_shell_integration_enabled(
            !Self::blocked(ui)
                && self
                    .active(ui)
                    .is_some_and(|t| t.integration_ticket().is_some()),
        );
    }
    pub fn key(
        &self,
        ui: &NativeWindow,
        code: &str,
        m: Modifiers,
        repeat: bool,
        composing: bool,
    ) -> bool {
        if repeat && self.held.borrow().as_deref() == Some(code) {
            return true;
        }
        if !repeat {
            self.held.borrow_mut().take();
        }
        if !ui.get_shell_confirm_open() {
            return false;
        }
        if composing {
            return true;
        }
        if m.ctrl || m.alt || m.meta || (m.shift && code != "Tab") {
            return true;
        }
        match code {
            "Escape" => {
                *self.held.borrow_mut() = Some(code.into());
                if !repeat {
                    self.confirm(ui, false);
                }
            }
            "Tab" => {
                if !repeat {
                    ui.invoke_shell_confirm_next(m.shift);
                }
            }
            "Enter" | "Space" => {
                *self.held.borrow_mut() = Some(code.into());
                if !repeat {
                    self.confirm(ui, ui.get_shell_confirm_focused() == 1);
                }
            }
            _ => {}
        }
        true
    }
}
