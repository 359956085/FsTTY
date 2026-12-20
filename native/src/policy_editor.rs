//! Modal-local edits and generation-bound I/O. Confirm never persists authorization.
use crate::{NativeWindow, PolicyRuleRow};
use fstty_core::{
    desktop_actions::{self, Outcome as DesktopOutcome, Request},
    font_input::Modifiers,
    mcp_permissions::{self},
    models::{AppError, McpCommandMatchType, McpCommandPolicy, McpCommandPolicyMode},
    policy_editor::Draft,
    policy_files::{self, Action, Outcome},
};
use slint::{ComponentHandle, Model, VecModel};
use std::{cell::RefCell, rc::Rc};
struct Picker {
    token: u64,
    request: desktop_actions::Pending,
    export: Option<McpCommandPolicy>,
}
struct File {
    token: u64,
    request: policy_files::Pending,
    export: bool,
}
#[derive(Default)]
struct State {
    draft: Option<Draft>,
    token: u64,
    picker: Option<Picker>,
    file: Option<File>,
    error: Option<String>,
    feedback: Option<bool>,
    model_dirty: bool,
    rebuild: bool,
    focus: i32,
    pending_focus: Option<i32>,
    return_group: Option<String>,
    held: Option<String>,
}
#[derive(Clone)]
pub struct Ui {
    permissions: mcp_permissions::Controller,
    files: policy_files::Controller,
    desktop: desktop_actions::Controller,
    state: Rc<RefCell<State>>,
    rows: Rc<VecModel<PolicyRuleRow>>,
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        permissions: mcp_permissions::Controller,
        files: policy_files::Controller,
        desktop: desktop_actions::Controller,
    ) -> Self {
        let t = Self {
            permissions,
            files,
            desktop,
            state: Default::default(),
            rows: Rc::new(VecModel::default()),
        };
        ui.set_policy_rules(t.rows.clone().into());
        let this = t.clone();
        let w = ui.as_weak();
        ui.on_policy_open_group(move |g| {
            if let Some(ui) = w.upgrade() {
                this.open(&ui, &g);
            }
        });
        let this = t.clone();
        let w = ui.as_weak();
        ui.on_policy_close(move || {
            if let Some(ui) = w.upgrade() {
                this.close(&ui);
            }
        });
        let this = t.clone();
        let w = ui.as_weak();
        ui.on_policy_enable(move |v| {
            if let Some(ui) = w.upgrade() {
                this.edit(&ui, |d| {
                    d.value.enabled = v;
                    Ok(())
                });
            }
        });
        let this = t.clone();
        let w = ui.as_weak();
        ui.on_policy_mode_change(move |v| {
            if let Some(ui) = w.upgrade() {
                this.state.borrow_mut().rebuild = true;
                this.edit(&ui, |d| d.mode(v));
            }
        });
        let this = t.clone();
        let w = ui.as_weak();
        ui.on_policy_add(move || {
            if let Some(ui) = w.upgrade() {
                let mut focus = None;
                this.edit(&ui, |d| {
                    focus = Some(9 + d.add()? as i32 * 3);
                    Ok(())
                });
                if let Some(f) = focus {
                    this.state.borrow_mut().pending_focus = Some(f);
                }
            }
        });
        let this = t.clone();
        let w = ui.as_weak();
        ui.on_policy_kind(move |i, k| {
            if let Some(ui) = w.upgrade() {
                if i >= 0 {
                    this.edit(&ui, |d| d.edit(i as usize, Some(k), None));
                }
            }
        });
        let this = t.clone();
        let w = ui.as_weak();
        ui.on_policy_pattern(move |i, text| {
            if let Some(ui) = w.upgrade() {
                if i >= 0 {
                    this.edit(&ui, |d| d.edit(i as usize, None, Some(text.into())));
                }
            }
        });
        let this = t.clone();
        let w = ui.as_weak();
        ui.on_policy_remove(move |i| {
            if let Some(ui) = w.upgrade() {
                if i >= 0 {
                    this.edit(&ui, |d| d.remove(i as usize));
                    this.state.borrow_mut().pending_focus = Some(3);
                }
            }
        });
        let this = t.clone();
        let w = ui.as_weak();
        ui.on_policy_confirm(move || {
            if let Some(ui) = w.upgrade() {
                this.confirm(&ui);
            }
        });
        let this = t.clone();
        let w = ui.as_weak();
        ui.on_policy_file(move |save| {
            if let Some(ui) = w.upgrade() {
                this.file(&ui, save);
            }
        });
        let this = t.clone();
        ui.on_policy_focused(move |a| {
            this.state.borrow_mut().focus = a;
        });
        t.sync(ui);
        t
    }
    fn busy(&self) -> bool {
        let s = self.state.borrow();
        s.picker.is_some() || s.file.is_some() || self.files.busy()
    }
    fn open(&self, ui: &NativeWindow, group: &str) {
        if !allowed(ui)
            || self.state.borrow().draft.is_some()
            || self.busy()
            || self.desktop.status().busy
        {
            return;
        }
        match Draft::open(&self.permissions.status(), group) {
            Ok(d) => {
                let mut s = self.state.borrow_mut();
                s.token = s.token.wrapping_add(1);
                s.draft = Some(d);
                s.error = None;
                s.feedback = None;
                s.model_dirty = true;
                s.rebuild = true;
                s.return_group = None;
                s.pending_focus = Some(0);
            }
            Err(e) => {
                ui.invoke_app_notice(e.to_string().into());
                return;
            }
        }
        self.sync(ui);
    }
    fn edit(&self, ui: &NativeWindow, change: impl FnOnce(&mut Draft) -> Result<(), AppError>) {
        if self.busy() || !visible(ui) {
            return;
        }
        let mut s = self.state.borrow_mut();
        if let Some(d) = s.draft.as_mut() {
            let result = change(d);
            s.error = result.err().map(|e| e.to_string());
            s.feedback = None;
            s.model_dirty = true;
        }
        drop(s);
        self.sync(ui);
    }
    fn close(&self, ui: &NativeWindow) {
        if self.busy() {
            return;
        }
        let group = self.state.borrow_mut().draft.take().map(|d| d.group);
        {
            let mut s = self.state.borrow_mut();
            s.token = s.token.wrapping_add(1);
            s.error = None;
            s.feedback = None;
            s.pending_focus = None;
            s.model_dirty = true;
        }
        self.state.borrow_mut().return_group = group;
        self.sync(ui);
    }
    fn confirm(&self, ui: &NativeWindow) {
        if self.busy() || !visible(ui) {
            return;
        }
        let d = self.state.borrow().draft.clone();
        if let Some(d) = d {
            match d
                .normalized()
                .and_then(|p| self.permissions.edit_policy(&d.group, d.revision, p))
            {
                Ok(()) => self.close(ui),
                Err(e) => {
                    self.state.borrow_mut().error = Some(e.to_string());
                    self.sync(ui);
                }
            }
        }
    }
    fn file(&self, ui: &NativeWindow, save: bool) {
        if self.busy() || !visible(ui) || self.state.borrow().draft.is_none() {
            return;
        }
        let normalized = if save {
            Some(self.state.borrow().draft.as_ref().unwrap().normalized())
        } else {
            None
        };
        let export = if save {
            match normalized.unwrap() {
                Ok(p) => Some(p),
                Err(e) => {
                    self.state.borrow_mut().error = Some(e.to_string());
                    self.sync(ui);
                    return;
                }
            }
        } else {
            None
        };
        let token = self.state.borrow().token;
        let result = self.desktop.start_observed(Request::PolicyFile {
            owner: crate::window_owner(ui),
            save,
            english: ui.get_settings_english(),
        });
        let mut s = self.state.borrow_mut();
        s.error = None;
        s.feedback = None;
        match result {
            Ok(request) => {
                s.picker = Some(Picker {
                    token,
                    request,
                    export,
                })
            }
            Err(e) => s.error = Some(e.to_string()),
        }
        drop(s);
        self.sync(ui);
    }
    fn poll(&self, ui: &NativeWindow) {
        let picker = {
            let s = self.state.borrow();
            s.picker
                .as_ref()
                .and_then(|p| p.request.result().map(|r| (p.token, p.export.clone(), r)))
        };
        if let Some((token, export, result)) = picker {
            let mut s = self.state.borrow_mut();
            s.picker = None;
            if token == s.token && s.draft.is_some() && visible(ui) {
                match result {
                    Ok(DesktopOutcome::PolicyFile(Some(path))) => {
                        let save = export.is_some();
                        let action = match export {
                            Some(p) => Action::Export(path, p),
                            None => Action::Import(path),
                        };
                        match self.files.start(action) {
                            Ok(request) => {
                                s.file = Some(File {
                                    token,
                                    request,
                                    export: save,
                                })
                            }
                            Err(e) => s.error = Some(e.to_string()),
                        }
                    }
                    Ok(DesktopOutcome::PolicyFile(None)) => {
                        s.pending_focus = Some(if export.is_some() { 5 } else { 4 });
                    }
                    Err(e) => s.error = Some(e.to_string()),
                    _ => {
                        s.error = Some("Invalid policy chooser reply / 策略选择返回结果无效".into())
                    }
                }
            }
        }
        let file = {
            let s = self.state.borrow();
            s.file
                .as_ref()
                .and_then(|p| p.request.result().map(|r| (p.token, p.export, r)))
        };
        if let Some((token, export, result)) = file {
            let mut s = self.state.borrow_mut();
            s.file = None;
            if token == s.token && s.draft.is_some() && visible(ui) {
                let result = match result {
                    Ok(Outcome::Imported(p)) => {
                        s.rebuild = true;
                        s.draft.as_mut().unwrap().import(p)
                    }
                    Ok(Outcome::Exported) => Ok(()),
                    Err(e) => Err(e),
                };
                s.error = result.as_ref().err().map(|e| e.to_string());
                s.feedback = result.is_ok().then_some(export);
                s.model_dirty = true;
                s.pending_focus = Some(if export { 5 } else { 4 });
            }
        }
    }
    pub fn sync(&self, ui: &NativeWindow) {
        if self.state.borrow().draft.is_some() && !visible(ui) {
            let mut s = self.state.borrow_mut();
            s.token = s.token.wrapping_add(1);
            s.draft = None;
            s.picker = None;
            s.file = None;
            s.model_dirty = true;
            s.pending_focus = None;
        }
        self.poll(ui);
        let busy = self.busy();
        let parent = self.permissions.status();
        let en = ui.get_settings_english();
        let (mut rows, rebuild, focus, group, value, error, message, stale, effective, open) = {
            let mut s = self.state.borrow_mut();
            let d = s.draft.as_ref();
            let stale =
                d.is_some_and(|d| d.revision != parent.revision || parent.stale || parent.busy);
            let effective = d.is_some_and(|d| {
                parent
                    .draft
                    .iter()
                    .find(|p| p.group_name == d.group)
                    .is_some_and(|p| p.enabled && p.command_execute && d.value.enabled)
            });
            let group = d.map(|d| d.group.clone()).unwrap_or_default();
            let value = d.map(|d| {
                (
                    d.value.enabled,
                    d.value.mode == McpCommandPolicyMode::Exclude,
                )
            });
            let rows = if s.model_dirty {
                Some(
                    d.map(|d| {
                        d.rules()
                            .iter()
                            .enumerate()
                            .rev()
                            .map(|(index, r)| PolicyRuleRow {
                                index: index as i32,
                                kind: i32::from(r.match_type == McpCommandMatchType::Glob),
                                pattern: r.pattern.clone().into(),
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
                )
            } else {
                None
            };
            let open = d.is_some();
            let message = s
                .feedback
                .map(|export| match (export, en) {
                    (true, true) => "Policy exported",
                    (true, false) => "策略已导出",
                    (false, true) => "Policy imported into this editor only",
                    (false, false) => "策略已导入当前编辑草稿",
                })
                .unwrap_or_default()
                .to_string();
            let rebuild = s.rebuild;
            s.rebuild = false;
            s.model_dirty = false;
            (
                rows,
                rebuild,
                s.pending_focus,
                group,
                value,
                s.error.clone().unwrap_or_default(),
                message,
                stale,
                effective,
                open,
            )
        };
        ui.set_policy_open(open);
        ui.set_policy_busy(busy);
        ui.set_policy_stale(stale);
        ui.set_policy_effective(effective);
        ui.set_policy_group(group.into());
        ui.set_policy_error(error.into());
        ui.set_policy_message(message.into());
        if let Some(v) = value {
            ui.set_policy_enabled(v.0);
            ui.set_policy_mode(i32::from(v.1));
        }
        if let Some(rows) = rows.take() {
            if !rebuild
                && self.rows.row_count() == rows.len()
                && rows
                    .iter()
                    .enumerate()
                    .all(|(i, r)| self.rows.row_data(i).is_some_and(|p| p.index == r.index))
            {
                for (i, r) in rows.into_iter().enumerate() {
                    self.rows.set_row_data(i, r);
                }
            } else {
                self.rows.set_vec(rows);
            }
            ui.invoke_refresh_policy_controls();
        }
        if open && !busy {
            if let Some(a) = focus {
                ui.invoke_focus_policy(a);
                let mut s = self.state.borrow_mut();
                if s.focus == a {
                    s.pending_focus = None;
                }
            }
        }
        let returned = if !open && !parent.busy {
            self.state.borrow_mut().return_group.take()
        } else {
            None
        };
        if let Some(group) = returned {
            if visible(ui) {
                if !parent.stale
                    && parent
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.groups.contains(&group))
                {
                    ui.invoke_focus_policy_trigger(group.into());
                } else {
                    ui.invoke_focus_mcp();
                }
            }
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
        if self.state.borrow().draft.is_none() {
            return false;
        }
        if composing {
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
            if self.busy() {
                return true;
            }
            let parent = self.permissions.status();
            let mut actions = vec![0, 1, 2];
            {
                let s = self.state.borrow();
                for i in (0..s.draft.as_ref().unwrap().rules().len()).rev() {
                    actions.extend([8 + i as i32 * 3, 9 + i as i32 * 3, 10 + i as i32 * 3]);
                }
            }
            let s = self.state.borrow();
            let d = s.draft.as_ref().unwrap();
            if d.rules().len() < 1000 {
                actions.push(3);
            }
            actions.extend([4, 5]);
            if !parent.stale && !parent.busy && d.revision == parent.revision {
                actions.push(6);
            }
            actions.push(7);
            drop(s);
            let current = self.state.borrow().focus;
            let index = actions.iter().position(|a| *a == current).unwrap_or(0);
            let next = if m.shift {
                (index + actions.len() - 1) % actions.len()
            } else {
                (index + 1) % actions.len()
            };
            self.state.borrow_mut().pending_focus = Some(actions[next]);
            self.sync(ui);
            return true;
        }
        let a = self.state.borrow().focus;
        if matches!(code, "Enter" | "Space")
            && (a <= 1 || (3..=7).contains(&a) || (a >= 8 && (a - 8) % 3 == 2))
        {
            if repeat || self.busy() {
                return true;
            }
            match a {
                0 | 7 => self.close(ui),
                1 => {
                    let v = self.state.borrow().draft.as_ref().unwrap().value.enabled;
                    self.edit(ui, |d| {
                        d.value.enabled = !v;
                        Ok(())
                    });
                }
                3 => ui.invoke_policy_add(),
                4 => self.file(ui, false),
                5 => self.file(ui, true),
                6 => self.confirm(ui),
                a if a >= 8 => ui.invoke_policy_remove((a - 8) / 3),
                _ => {}
            }
            return true;
        }
        false
    }
}
fn visible(ui: &NativeWindow) -> bool {
    ui.get_settings_open() && ui.get_settings_page() == 2
}
fn allowed(ui: &NativeWindow) -> bool {
    visible(ui)
        && !(ui.get_policy_open()
            || (ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing()))
        && !ui.get_about_history_open()
        && !ui.get_credentials_open()
        && !ui.get_light_blocking()
        && ui.get_recording_action() < 0
        && !ui.get_shortcuts_saving()
}
