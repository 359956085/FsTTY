//! Slint view of the application-owned permission draft.
use super::*;
use fstty_core::models::FileKind;
impl Ui {
    pub(super) fn install_permissions(&self, ui: &NativeWindow) {
        let this = self.clone();
        let weak = ui.as_weak();
        ui.on_permission_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                let target = this.runtime.permissions.status().target;
                if this.runtime.permissions.close() {
                    this.sync_permissions(&ui);
                    if this.current(&ui).is_some_and(|c| Some(c.target) == target)
                        && !Self::blocked(&ui)
                    {
                        ui.invoke_focus_files_list();
                    }
                }
            }
        });
        let this = self.clone();
        let weak = ui.as_weak();
        ui.on_permission_submit(move || {
            if let Some(ui) = weak.upgrade() {
                if crate::input_state::blocked(&ui, crate::input_state::Owner::Permissions) {
                    return;
                }
                if let Some(c) = this.current(&ui) {
                    this.runtime.permissions.submit(&c.target);
                    this.sync_permissions(&ui);
                }
            }
        });
        let this = self.clone();
        ui.on_permission_retry(move || {
            this.runtime.permissions.reload();
        });
        let this = self.clone();
        ui.on_permission_recurse(move |on| {
            this.runtime.permissions.recursive(on);
        });
        let this = self.clone();
        ui.on_permission_bit(move |folder, bit, on| {
            if bit > 0 {
                this.runtime.permissions.bit(folder, bit as u32, on);
            }
        });
        let this = self.clone();
        ui.on_permission_octal(move |folder, text| {
            this.runtime.permissions.octal(folder, text.to_string());
        });
        let this = self.clone();
        ui.on_permission_reset(move |folder| {
            this.runtime.permissions.reset(folder);
        });
    }
    pub(super) fn open_permissions(&self, ui: &NativeWindow, target: Target, paths: Vec<String>) {
        if Self::blocked(ui)
            || self.desktop.status().busy
            || !self.download.borrow().idle()
            || self.current(ui).is_none_or(|c| c.target != target)
        {
            return;
        }
        match self.runtime.permissions.open(target, paths) {
            Ok(()) => {
                self.blur();
                self.sync_permissions(ui);
                ui.invoke_focus_permission_cancel();
            }
            Err(e) => ui.invoke_app_notice(e.to_string().into()),
        }
    }
    pub(super) fn sync_permissions(&self, ui: &NativeWindow) {
        let current = self.current(ui);
        let valid = self
            .runtime
            .permissions
            .bind(current.as_ref().map(|c| &c.target));
        if !valid {
            ui.invoke_app_notice(
                if ui.get_settings_english() {
                    "Permission target changed or disconnected. Select again."
                } else {
                    "权限目标连接已变化或失效，请重新选择。"
                }
                .into(),
            );
        }
        let s = self.runtime.permissions.status();
        let english = ui.get_settings_english();
        if self.permission_revision.get() == (s.revision, english) {
            return;
        }
        self.permission_revision.set((s.revision, english));
        let was_open = ui.get_permission_open();
        ui.set_permission_open(s.open);
        if !s.open {
            if was_open && current.is_some_and(|c| Some(c.target) == s.target) && !Self::blocked(ui)
            {
                ui.invoke_focus_files_list();
            }
            return;
        }
        ui.set_permission_busy(s.submitting);
        ui.set_permission_loading(s.loading);
        ui.set_permission_can_apply(s.can_apply());
        ui.set_permission_has_directories(s.has_directories());
        ui.set_permission_show_files(
            s.recursive || s.entries.iter().any(|e| e.kind == FileKind::File),
        );
        ui.set_permission_recursive(s.recursive);
        ui.set_permission_file_invalid(s.files.invalid);
        ui.set_permission_directory_invalid(s.directories.invalid);
        ui.set_permission_error(s.error.clone().unwrap_or_default().into());
        ui.set_permission_summary(
            if s.paths.len() == 1 {
                s.paths[0].clone()
            } else if english {
                format!("Selected: {}", s.paths.len())
            } else {
                format!("已选择：{}", s.paths.len())
            }
            .into(),
        );
        ui.set_permission_entries(
            Rc::new(VecModel::from(
                s.entries
                    .iter()
                    .map(|e| {
                        format!(
                            "{} · {} · {}: {} · {}: {}",
                            e.path,
                            e.mode
                                .map_or_else(|| "—".into(), |m| format!("{:03o}", m & 0o777)),
                            if english { "Owner" } else { "所有者" },
                            e.owner,
                            if english { "Group" } else { "所属组" },
                            e.group
                        )
                        .into()
                    })
                    .collect::<Vec<_>>(),
            ))
            .into(),
        );
        for folder in [false, true] {
            let d = if folder { &s.directories } else { &s.files };
            let kind = if folder {
                FileKind::Folder
            } else {
                FileKind::File
            };
            let bits = Rc::new(VecModel::from(
                [0o400, 0o200, 0o100, 0o40, 0o20, 0o10, 4, 2, 1]
                    .into_iter()
                    .map(|b| crate::PermissionBit {
                        bit: b as i32,
                        state: d.bit(&s.entries, kind, b).map_or(-1, i32::from),
                    })
                    .collect::<Vec<_>>(),
            ));
            let common = d.common(&s.entries, kind).unwrap_or_else(|| {
                if english {
                    "Unchanged".into()
                } else {
                    "保持原样".into()
                }
            });
            if folder {
                ui.set_permission_directory_bits(bits.into());
                ui.set_permission_directory_octal(d.octal.clone().into());
                ui.set_permission_directory_common(common.into());
            } else {
                ui.set_permission_file_bits(bits.into());
                ui.set_permission_file_octal(d.octal.clone().into());
                ui.set_permission_file_common(common.into());
            }
        }
    }
}
