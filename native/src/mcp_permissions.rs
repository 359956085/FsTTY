//! The view edits a shared draft; only explicit Save reaches the authoritative policy store.
use crate::{McpPermissionRow, NativeWindow};
use fstty_core::{
    mcp_permissions::{permission, Controller, Field},
    models::McpGroupPermission,
};
use slint::{ComponentHandle, Model, VecModel};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
#[derive(Clone)]
pub struct Ui {
    controller: Controller,
    rows: Rc<VecModel<McpPermissionRow>>,
    active: Rc<Cell<bool>>,
    shown: Rc<Cell<Option<(u64, bool)>>>,
    error: Rc<RefCell<Option<String>>>,
}
impl Ui {
    pub fn new(ui: &NativeWindow, controller: Controller) -> Self {
        let this = Self {
            controller,
            rows: Rc::new(VecModel::default()),
            active: Default::default(),
            shown: Default::default(),
            error: Default::default(),
        };
        ui.set_mcp_rows(this.rows.clone().into());
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_mcp_edit(move |group, field, value| {
            if let Some(ui) = w.upgrade() {
                if !allowed(&ui) {
                    return;
                }
                let Some(field) = Field::from_index(field) else {
                    return;
                };
                t.perform(&ui, || t.controller.edit(&group, field, value));
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_mcp_save(move || {
            if let Some(ui) = w.upgrade() {
                if allowed(&ui) {
                    t.perform(&ui, || t.controller.save());
                }
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_mcp_reload(move |discard| {
            if let Some(ui) = w.upgrade() {
                if allowed(&ui) {
                    t.perform(&ui, || {
                        if discard {
                            t.controller.discard_and_refresh()
                        } else {
                            t.controller.refresh()
                        }
                    });
                }
            }
        });
        this.sync(ui);
        this
    }
    fn perform(
        &self,
        ui: &NativeWindow,
        operation: impl FnOnce() -> Result<(), fstty_core::models::AppError>,
    ) {
        if self.controller.status().busy {
            return;
        }
        *self.error.borrow_mut() = operation().err().map(|e| e.to_string());
        self.sync(ui);
        ui.invoke_refresh_mcp_controls();
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let active = ui.get_settings_open() && ui.get_settings_page() == 2;
        let entered = active && !self.active.replace(active);
        self.active.set(active);
        if entered && !self.controller.status().busy && !self.controller.status().dirty {
            *self.error.borrow_mut() = self.controller.refresh().err().map(|e| e.to_string());
        }
        let s = self.controller.status();
        let en = ui.get_settings_english();
        if self.shown.get() != Some((s.revision, en)) {
            let rows: Vec<McpPermissionRow> = s
                .snapshot
                .as_ref()
                .map(|snapshot| {
                    snapshot
                        .groups
                        .iter()
                        .map(|g| match s.draft.iter().find(|p| p.group_name == *g) {
                            Some(p) => row(g, p, en),
                            None => row(g, &permission(&[], g), en),
                        })
                        .collect()
                })
                .unwrap_or_default();
            if self.rows.row_count() == rows.len()
                && rows.iter().enumerate().all(|(i, r)| {
                    self.rows
                        .row_data(i)
                        .is_some_and(|old| old.group == r.group)
                })
            {
                for (i, r) in rows.into_iter().enumerate() {
                    self.rows.set_row_data(i, r);
                }
            } else {
                self.rows.set_vec(rows);
            }
            ui.set_mcp_tools(
                s.snapshot
                    .as_ref()
                    .map(|s| {
                        s.catalog
                            .iter()
                            .map(|p| format!("{}: {}", label(&p.key, en), p.tools.join(", ")))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default()
                    .into(),
            );
            self.shown.set(Some((s.revision, en)));
            ui.invoke_refresh_mcp_controls();
        }
        ui.set_mcp_busy(s.busy);
        ui.set_mcp_saving(s.saving);
        ui.set_mcp_loaded(s.snapshot.is_some());
        ui.set_mcp_stale(s.stale);
        ui.set_mcp_dirty(s.dirty);
        ui.set_mcp_saved(s.saved);
        ui.set_mcp_error(
            self.error
                .borrow()
                .clone()
                .or_else(|| s.error.map(|e| e.to_string()))
                .unwrap_or_default()
                .into(),
        );
    }
}
fn row(group: &str, p: &McpGroupPermission, en: bool) -> McpPermissionRow {
    McpPermissionRow {
        group: group.into(),
        access: p.enabled,
        read: p.file_read,
        transfer: p.file_transfer,
        write: p.file_write,
        delete: p.file_delete,
        command: p.command_execute,
        policy: if p.command_policy.enabled {
            format!(
                "{}: {} · {} {} · {} {}",
                if en { "Command policy" } else { "命令策略" },
                match p.command_policy.mode {
                    fstty_core::models::McpCommandPolicyMode::Allow =>
                        if en {
                            "Allowlist"
                        } else {
                            "白名单"
                        },
                    fstty_core::models::McpCommandPolicyMode::Exclude =>
                        if en {
                            "Denylist"
                        } else {
                            "黑名单"
                        },
                },
                if en { "allow" } else { "白名单" },
                p.command_policy.allow_rules.len(),
                if en { "exclude" } else { "黑名单" },
                p.command_policy.exclude_rules.len()
            )
        } else {
            if en {
                "Command policy: disabled"
            } else {
                "命令策略：未启用"
            }
            .into()
        }
        .into(),
    }
}
fn label(key: &str, en: bool) -> &str {
    match (key, en) {
        ("enabled", true) => "Access",
        ("enabled", false) => "访问",
        ("fileRead", true) => "File read",
        ("fileRead", false) => "文件读取",
        ("fileTransfer", true) => "Transfer",
        ("fileTransfer", false) => "文件传输",
        ("fileWrite", true) => "File editing",
        ("fileWrite", false) => "文件编辑",
        ("fileDelete", true) => "File deletion",
        ("fileDelete", false) => "文件删除",
        ("commandExecute", true) => "Commands",
        ("commandExecute", false) => "命令执行",
        _ => key,
    }
}
fn allowed(ui: &NativeWindow) -> bool {
    ui.get_settings_open()
        && ui.get_settings_page() == 2
        && !(ui.get_policy_open()
            || (ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing()))
        && !ui.get_about_history_open()
        && !ui.get_credentials_open()
        && ui.get_recording_action() < 0
        && !ui.get_light_blocking()
        && !ui.get_shortcuts_saving()
}
