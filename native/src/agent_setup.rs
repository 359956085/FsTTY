//! View-bound focus and clipboard feedback around application-owned client write tasks.
use crate::{AgentRow, NativeWindow};
use fstty_core::{
    agent_setup::{
        self, Controller, LocalAgentSetupState as Setup, LocalAgentStepStatus as Step,
        LocalAgentTarget as Target, LocalAgentTransport as Transport,
    },
    desktop_actions::{self, Outcome, Request},
    font_input::Modifiers,
    mcp_transport,
};
use slint::{ComponentHandle, Model, VecModel};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};
struct Copy {
    request: desktop_actions::Pending,
    generation: u64,
    manual: bool,
}
#[derive(Default)]
struct State {
    pending: Option<Transport>,
    generation: u64,
    copy: Option<Copy>,
    manual_copy: Option<bool>,
    message: Option<String>,
    until: Option<Instant>,
    auto_for: Option<u64>,
    shown: Option<(u64, bool, Option<bool>)>,
    seen_mutation: u64,
    focus: i32,
    held: Option<String>,
    was_visible: bool,
    pending_focus: bool,
    error: Option<String>,
}
#[derive(Clone)]
pub struct Ui {
    controller: Controller,
    transport: mcp_transport::Controller,
    source: crate::mcp_transport::Ui,
    desktop: desktop_actions::Controller,
    state: Rc<RefCell<State>>,
    rows: Rc<VecModel<AgentRow>>,
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        controller: Controller,
        transport: mcp_transport::Controller,
        source: crate::mcp_transport::Ui,
        desktop: desktop_actions::Controller,
    ) -> Self {
        let t = Self {
            controller,
            transport,
            source,
            desktop,
            state: Default::default(),
            rows: Rc::new(VecModel::default()),
        };
        ui.set_agent_rows(t.rows.clone().into());
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_agent_setup(move |http| {
            if let Some(ui) = w.upgrade() {
                if allowed(&ui)
                    && !x.controller.status().busy
                    && x.state.borrow().copy.is_none()
                    && !x.desktop.status().busy
                    && x.source.prepare_local_setup(&ui, http)
                {
                    let mut s = x.state.borrow_mut();
                    s.pending = Some(if http {
                        Transport::Http
                    } else {
                        Transport::Stdio
                    });
                    s.error = None;
                    s.manual_copy = None;
                    s.message = None;
                    s.until = None;
                    s.auto_for = None;
                    s.generation = s.generation.wrapping_add(1);
                    drop(s);
                    x.sync(&ui);
                }
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_agent_close(move || {
            if let Some(ui) = w.upgrade() {
                x.close(&ui);
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_agent_select(move |i, on| {
            if let Some(ui) = w.upgrade() {
                if x.modal_allowed(&ui) {
                    x.report(x.controller.select(i, on));
                    x.sync(&ui);
                }
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_agent_refresh(move || {
            if let Some(ui) = w.upgrade() {
                if x.modal_allowed(&ui) {
                    x.state.borrow_mut().manual_copy = None;
                    x.report(x.controller.refresh());
                    x.sync(&ui);
                }
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_agent_configure(move || {
            if let Some(ui) = w.upgrade() {
                if x.modal_allowed(&ui) {
                    let expected = x.controller.status().mutation_revision.wrapping_add(1);
                    let result = x.controller.configure();
                    if result.is_ok() {
                        let mut s = x.state.borrow_mut();
                        s.auto_for = Some(expected);
                        s.manual_copy = None;
                        s.message = None;
                    }
                    x.report(result);
                    x.sync(&ui);
                }
            }
        });
        let x = t.clone();
        let w = ui.as_weak();
        ui.on_agent_guide(move |_| {
            if let Some(ui) = w.upgrade() {
                if allowed(&ui) || x.modal_allowed(&ui) {
                    x.copy(&ui, x.controller.status().open);
                    x.sync(&ui);
                }
            }
        });
        let x = t.clone();
        ui.on_agent_focused(move |i| x.state.borrow_mut().focus = i);
        t.sync(ui);
        t
    }
    fn report(&self, r: Result<(), fstty_core::models::AppError>) {
        self.state.borrow_mut().error = r.err().map(|e| e.to_string());
    }
    fn modal_allowed(&self, ui: &NativeWindow) -> bool {
        ui.get_agent_open()
            && !self.controller.status().busy
            && !self.transport.status().busy
            && self.state.borrow().copy.is_none()
    }
    fn close(&self, ui: &NativeWindow) {
        if self.state.borrow().copy.is_some() {
            return;
        }
        if self.controller.close() {
            let mut s = self.state.borrow_mut();
            s.generation = s.generation.wrapping_add(1);
            s.auto_for = None;
            s.pending = None;
            s.error = None;
            drop(s);
            self.sync(ui);
            if visible(ui) {
                ui.invoke_show_transports();
            }
        }
    }
    fn copy(&self, ui: &NativeWindow, manual: bool) {
        if self.state.borrow().copy.is_some() {
            return;
        }
        let generation = self.state.borrow().generation;
        let r = self
            .desktop
            .start_observed(Request::CopyText(self.controller.prompt().to_owned()));
        let mut s = self.state.borrow_mut();
        s.error = None;
        s.message = None;
        match r {
            Ok(request) => {
                s.copy = Some(Copy {
                    request,
                    generation,
                    manual,
                })
            }
            Err(e) => {
                s.error = Some(e.to_string());
                if manual {
                    s.manual_copy = Some(false);
                }
            }
        }
        drop(s);
        let _ = ui;
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let visible = visible(ui);
        if !visible {
            let status = self.controller.status();
            if status.open && !status.writing && !status.configured {
                self.controller.close();
            }
            let mut s = self.state.borrow_mut();
            if s.was_visible {
                s.generation = s.generation.wrapping_add(1);
                s.auto_for = None;
                s.pending = None;
            }
            s.was_visible = false;
        } else {
            let mut s = self.state.borrow_mut();
            if !s.was_visible && self.controller.status().open {
                s.pending_focus = true;
            }
            s.was_visible = true;
        }
        let pending = self.state.borrow().pending;
        if let Some(transport) = pending {
            if !self.transport.status().busy {
                self.state.borrow_mut().pending = None;
                if self.transport.status().confirmed {
                    self.report(self.controller.open(transport));
                    self.state.borrow_mut().pending_focus = true;
                } else {
                    self.state.borrow_mut().error = Some(
                        if ui.get_settings_english() {
                            "Read transport settings before configuring clients"
                        } else {
                            "请先重新读取传输设置，再配置客户端"
                        }
                        .into(),
                    );
                }
            }
        }
        let status = self.controller.status();
        if !status.busy
            && status.mutation_revision != self.state.borrow().seen_mutation
            && !self.transport.status().busy
            && self.transport.submit(mcp_transport::Action::Read).is_ok()
        {
            self.state.borrow_mut().seen_mutation = status.mutation_revision;
        }
        let copy = {
            let s = self.state.borrow();
            s.copy
                .as_ref()
                .and_then(|c| c.request.result().map(|r| (c.generation, c.manual, r)))
        };
        if let Some((generation, manual, result)) = copy {
            self.state.borrow_mut().copy = None;
            if generation == self.state.borrow().generation && visible {
                let mut s = self.state.borrow_mut();
                match result {
                    Ok(Outcome::Copied) => {
                        s.message=Some(if ui.get_settings_english(){"Agent guide copied. Paste it into the client's global instructions when required."}else{"Agent 使用指南已复制；如需手动配置，请粘贴到客户端的全局提示设置。"}.into());
                        if manual {
                            s.manual_copy = Some(true);
                        } else {
                            s.until = Some(Instant::now() + Duration::from_secs(2));
                        }
                    }
                    Err(e) => {
                        s.error = Some(e.to_string());
                        if manual {
                            s.manual_copy = Some(false);
                        }
                    }
                    _ => s.error = Some("Clipboard response invalid / 剪贴板返回无效".into()),
                }
            }
        }
        if self
            .state
            .borrow()
            .until
            .is_some_and(|t| Instant::now() >= t)
        {
            let mut s = self.state.borrow_mut();
            s.until = None;
            s.message = None;
        }
        let auto = {
            let s = self.state.borrow();
            s.auto_for.is_some_and(|n| n == status.mutation_revision) && !status.busy
        };
        if auto {
            self.state.borrow_mut().auto_for = None;
            if visible && status.open && status.results.iter().any(agent_setup::needs_manual_prompt)
            {
                self.copy(ui, true);
            }
        }
        let en = ui.get_settings_english();
        let copy_busy = self.state.borrow().copy.is_some();
        let busy = status.busy
            || copy_busy
            || self.state.borrow().pending.is_some()
            || self.transport.status().busy;
        let open = status.open && visible;
        let mut s = self.state.borrow_mut();
        let key = (status.revision, en, s.manual_copy);
        if s.shown != Some(key) {
            let rows = status
                .capabilities
                .iter()
                .map(|c| {
                    let i = Target::ALL.iter().position(|t| *t == c.target).unwrap() as i32;
                    let result = status.results.iter().find(|r| r.target == c.target);
                    let mut failed = result.is_some_and(|r| {
                        r.mcp_status == Step::Failed || r.prompt_status == Step::Failed
                    });
                    let text = if let Some(r) = result {
                        let mut text = format!(
                            "MCP: {} · {}: {}",
                            step(r.mcp_status, en),
                            if en { "Guide" } else { "指南" },
                            step(r.prompt_status, en)
                        );
                        if let Some(m) = &r.message {
                            text.push_str(" · ");
                            text.push_str(m);
                        }
                        if agent_setup::needs_manual_prompt(r) {
                            if let Some(ok) = s.manual_copy {
                                text.push_str(if ok {
                                    if en {
                                        " · Guide copied; add it manually"
                                    } else {
                                        " · 指南已复制，请手动添加"
                                    }
                                } else {
                                    failed = true;
                                    if en {
                                        " · Copy failed; retry Copy Agent guide"
                                    } else {
                                        " · 复制失败，请重试复制指南"
                                    }
                                });
                            }
                        }
                        text
                    } else {
                        String::new()
                    };
                    AgentRow {
                        index: i,
                        label: c.target.label().into(),
                        installed: c.installed,
                        selected: status.selected.contains(&c.target),
                        detail: c
                            .detail
                            .as_deref()
                            .filter(|m| *m != "未检测到本地安装")
                            .unwrap_or_else(|| state(c.state, en))
                            .into(),
                        result: text.into(),
                        failed,
                    }
                })
                .collect::<Vec<_>>();
            if self.rows.row_count() == rows.len()
                && rows.iter().enumerate().all(|(i, r)| {
                    self.rows
                        .row_data(i)
                        .is_some_and(|old| old.index == r.index)
                })
            {
                for (i, r) in rows.into_iter().enumerate() {
                    self.rows.set_row_data(i, r);
                }
            } else {
                self.rows.set_vec(rows);
            }
            s.shown = Some(key);
        }
        ui.set_agent_open(open);
        ui.set_agent_busy(busy);
        ui.set_agent_writing(status.writing || (copy_busy && status.open));
        ui.set_agent_http(status.transport == Transport::Http);
        ui.set_agent_runtime_ready(status.runtime_ready);
        ui.set_agent_can_configure(
            status.loaded && status.runtime_ready && !status.selected.is_empty(),
        );
        ui.set_agent_address(
            format!(
                "http://127.0.0.1:{}/mcp",
                status.values.as_ref().map(|v| v.port).unwrap_or(37653)
            )
            .into(),
        );
        ui.set_agent_error(s.error.clone().or(status.error).unwrap_or_default().into());
        ui.set_agent_message(s.message.clone().unwrap_or_default().into());
        let focus = open && s.pending_focus && !status.writing;
        if focus {
            s.pending_focus = false;
        }
        drop(s);
        ui.invoke_refresh_agent();
        if focus {
            ui.invoke_focus_agent(0);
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
        if !ui.get_agent_open() || composing {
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
            if ui.get_agent_writing() {
                return true;
            }
            let mut actions = vec![0];
            if !ui.get_agent_busy() {
                actions.push(1);
                for c in self
                    .controller
                    .status()
                    .capabilities
                    .iter()
                    .filter(|c| c.installed)
                {
                    actions
                        .push(2 + Target::ALL.iter().position(|t| *t == c.target).unwrap() as i32);
                }
                actions.push(10);
                if ui.get_agent_can_configure() {
                    actions.push(11);
                }
            }
            actions.push(12);
            let i = actions
                .iter()
                .position(|i| *i == self.state.borrow().focus)
                .unwrap_or(0);
            let next = if m.shift {
                (i + actions.len() - 1) % actions.len()
            } else {
                (i + 1) % actions.len()
            };
            ui.invoke_focus_agent(actions[next]);
            return true;
        }
        false
    }
}
fn visible(ui: &NativeWindow) -> bool {
    ui.get_settings_open() && ui.get_settings_page() == 3
}
fn allowed(ui: &NativeWindow) -> bool {
    visible(ui)
        && !ui.get_agent_open()
        && !ui.get_agent_writing()
        && !ui.get_config_open()
        && !ui.get_policy_open()
        && !ui.get_credentials_open()
        && !ui.get_about_history_open()
        && !ui.get_light_blocking()
        && ui.get_recording_action() < 0
}
fn state(v: Setup, en: bool) -> &'static str {
    match (v, en) {
        (Setup::NotDetected, true) => "Not installed",
        (Setup::NotDetected, false) => "未检测到本地安装",
        (Setup::Missing, true) => "Ready to configure",
        (Setup::Missing, false) => "待配置",
        (Setup::Current, true) => "Current",
        (Setup::Current, false) => "已是最新",
        (Setup::Outdated, true) => "Needs update",
        (Setup::Outdated, false) => "需要更新",
        (Setup::Invalid, true) => "Invalid configuration; existing file will not be overwritten",
        (Setup::Invalid, false) => "配置无法解析，不会覆盖原文件",
    }
}
fn step(v: Step, en: bool) -> &'static str {
    match (v, en) {
        (Step::Configured, true) => "Configured",
        (Step::Configured, false) => "已配置",
        (Step::Current, true) => "Current",
        (Step::Current, false) => "已是最新",
        (Step::ManualRequired, true) => "Manual step required",
        (Step::ManualRequired, false) => "需手动完成",
        (Step::Failed, true) => "Failed",
        (Step::Failed, false) => "失败",
    }
}
