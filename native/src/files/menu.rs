//! GUI menu snapshots with target and selection fencing. No file mutations and no SDK clipboard or shell input.
use super::*;
use crate::WorkMenuItem;
#[derive(Clone)]
struct Snapshot {
    target: Target,
    revision: u64,
    row_token: u64,
    selection_revision: u64,
    directory: String,
    entries: Vec<FileEntry>,
    items: Vec<(i32, bool)>,
}
struct Copy {
    id: u64,
    target: Target,
    count: usize,
}
#[derive(Default)]
pub(super) struct State {
    token: u64,
    target: Option<Snapshot>,
    pending: Option<Copy>,
}
impl Ui {
    pub(super) fn install_menu(&self, ui: &NativeWindow) {
        let this = self.clone();
        let weak = ui.as_weak();
        ui.on_files_context(move |p, t, x, y| {
            if let Some(ui) = weak.upgrade() {
                this.open_menu(&ui, p.as_str(), t.as_str(), x, y);
            }
        });
        let this = self.clone();
        let weak = ui.as_weak();
        ui.on_file_menu_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                this.cancel_menu(&ui, true);
            }
        });
        let this = self.clone();
        let weak = ui.as_weak();
        ui.on_file_menu_move(move |d| {
            if let Some(ui) = weak.upgrade() {
                this.menu_move(&ui, d);
            }
        });
        let this = self.clone();
        let weak = ui.as_weak();
        ui.on_file_menu_action(move |a, t| {
            if let Some(ui) = weak.upgrade() {
                this.menu_action(&ui, a, t.as_str());
            }
        });
    }
    fn menu_live(&self, ui: &NativeWindow, t: &Snapshot) -> bool {
        if !ui.get_files_open()
            || crate::input_state::blocked(ui, crate::input_state::Owner::FileMenu)
        {
            return false;
        }
        if self.current(ui).is_none_or(|c| c.target != t.target) {
            return false;
        }
        let state = self.state.borrow();
        if state.target.as_ref() != Some(&t.target) || state.token != t.row_token {
            return false;
        }
        drop(state);
        self.runtime
            .browsers
            .borrow()
            .get(&t.target.tab)
            .is_some_and(|b| {
                b.connection.target == t.target
                    && b.control.revision() == t.revision
                    && b.selection.revision() == t.selection_revision
            })
    }
    pub(super) fn open_menu(&self, ui: &NativeWindow, path: &str, token: &str, x: f32, y: f32) {
        let Some((c, b)) = self.valid(ui) else { return };
        if token != self.state.borrow().token.to_string()
            || b.revision() != self.state.borrow().revision.unwrap_or(u64::MAX)
        {
            return;
        }
        let status = b.status();
        if status.busy() {
            return;
        }
        let Some(d) = status.directory else { return };
        if !path.is_empty() {
            let mut browsers = self.runtime.browsers.borrow_mut();
            let Some(v) = browsers.get_mut(&c.target.tab) else {
                return;
            };
            if !v.selection.context(&d.entries, path) {
                return;
            }
        }
        self.sync(ui);
        let (entries, selection_revision) = self
            .runtime
            .browsers
            .borrow()
            .get(&c.target.tab)
            .map(|v| (v.selection.snapshot(&d.entries), v.selection.revision()))
            .unwrap();
        let english = ui.get_settings_english();
        let copying = !self.desktop.status().busy;
        let count = entries.len();
        let mut items = Vec::new();
        if path.is_empty() {
            items.push((
                7,
                if english {
                    "Copy current folder path"
                } else {
                    "复制当前目录路径"
                },
                copying,
            ));
        } else {
            if count == 1 && entries[0].kind == FileKind::Folder {
                items.push((
                    1,
                    if english {
                        "Open directory"
                    } else {
                        "进入目录"
                    },
                    true,
                ));
            }
            items.push((
                2,
                if english {
                    "Copy names"
                } else {
                    "复制名称"
                },
                count > 0 && copying,
            ));
            items.push((
                3,
                if english {
                    "Copy full paths"
                } else {
                    "复制完整路径"
                },
                count > 0 && copying,
            ));
        }
        if !path.is_empty() {
            items.push((
                9,
                if english { "Download" } else { "下载" },
                count > 0
                    && count <= 256
                    && self.runtime.tasks.available(&c.target)
                    && !self.desktop.status().busy
                    && self.download.borrow().idle(),
            ));
        }
        if !path.is_empty() {
            items.push((
                10,
                if english {
                    "Change permissions"
                } else {
                    "修改权限"
                },
                count > 0
                    && count <= 256
                    && self.runtime.tasks.available(&c.target)
                    && !self.desktop.status().busy
                    && self.download.borrow().idle(),
            ));
        }
        items.push((
            4,
            if english { "Select all" } else { "全选" },
            !d.entries.is_empty(),
        ));
        items.push((
            5,
            if english {
                "Clear selection"
            } else {
                "清空选择"
            },
            count > 0,
        ));
        items.push((6, if english { "Refresh" } else { "刷新" }, true));
        items.push((
            8,
            if english { "Upload" } else { "上传" },
            self.can_upload(&c.target),
        ));
        items.push((
            11,
            if english {
                "New directory"
            } else {
                "新建目录"
            },
            self.runtime.tasks.available(&c.target),
        ));
        if count == 1 {
            items.push((
                12,
                if english { "Rename" } else { "重命名" },
                self.runtime.tasks.available(&c.target),
            ));
        }
        if count == 1 && matches!(entries[0].kind, FileKind::File | FileKind::Folder) {
            items.push((
                14,
                if english {
                    "Move to…"
                } else {
                    "移动到…"
                },
                self.runtime.tasks.available(&c.target),
            ));
        }
        if count > 0 {
            items.push((
                13,
                if english { "Delete" } else { "删除" },
                count <= 256 && self.runtime.tasks.available(&c.target),
            ));
        }
        let mut state = self.menu.borrow_mut();
        state.token += 1;
        let menu_token = state.token.to_string();
        let active = items.iter().position(|i| i.2).map_or(-1, |i| i as i32);
        state.target = Some(Snapshot {
            target: c.target,
            revision: b.revision(),
            row_token: self.state.borrow().token,
            selection_revision,
            directory: d.path.clone(),
            entries,
            items: items.iter().map(|i| (i.0, i.2)).collect(),
        });
        ui.set_file_menu_items(
            Rc::new(VecModel::from(
                items
                    .into_iter()
                    .map(|(action, label, enabled)| WorkMenuItem {
                        action,
                        label: label.into(),
                        enabled,
                        token: menu_token.clone().into(),
                    })
                    .collect::<Vec<_>>(),
            ))
            .into(),
        );
        ui.set_file_menu_active(active);
        ui.set_file_menu_x(x);
        ui.set_file_menu_y(y);
        ui.set_file_menu_open(true);
        drop(state);
        self.blur();
        ui.invoke_focus_file_menu();
    }
    fn cancel_menu(&self, ui: &NativeWindow, restore: bool) {
        ui.set_file_menu_open(false);
        let t = self.menu.borrow_mut().target.take();
        if restore && t.as_ref().is_some_and(|t| self.menu_live(ui, t)) {
            ui.invoke_focus_files_list();
        }
    }
    fn menu_move(&self, ui: &NativeWindow, direction: i32) {
        let target = self.menu.borrow().target.clone();
        let Some(target) = target else { return };
        if !self.menu_live(ui, &target) {
            self.cancel_menu(ui, false);
            return;
        }
        let enabled = target
            .items
            .iter()
            .enumerate()
            .filter(|(_, v)| v.1)
            .map(|(i, _)| i as i32)
            .collect::<Vec<_>>();
        if enabled.is_empty() {
            return;
        }
        let current = enabled
            .iter()
            .position(|i| *i == ui.get_file_menu_active())
            .unwrap_or(0);
        let next = match direction {
            -2 => 0,
            2 => enabled.len() - 1,
            n => (current as i32 + n).rem_euclid(enabled.len() as i32) as usize,
        };
        ui.set_file_menu_active(enabled[next]);
    }
    fn menu_action(&self, ui: &NativeWindow, action: i32, token: &str) {
        let target = {
            let s = self.menu.borrow();
            if token != s.token.to_string() {
                return;
            }
            s.target.clone()
        };
        let Some(target) = target else { return };
        if !self.menu_live(ui, &target) {
            self.cancel_menu(ui, false);
            return;
        }
        if !target
            .items
            .iter()
            .any(|(a, enabled)| *a == action && *enabled)
        {
            return;
        }
        self.cancel_menu(ui, true);
        match action {
            14 => {
                if let Some(entry) = target.entries.into_iter().next() {
                    self.open_move(ui, target.target, target.directory, entry)
                }
            }
            13 => self.open_delete(ui, target.target, target.directory, target.entries),
            11 => self.open_edit(ui, target.target, target.directory, None),
            12 => self.open_edit(
                ui,
                target.target,
                target.directory,
                target.entries.into_iter().next(),
            ),
            10 => self.open_permissions(
                ui,
                target.target,
                target.entries.into_iter().map(|e| e.path).collect(),
            ),
            8 => self.open_upload(ui),
            9 => match fstty_core::download::Plan::new(target.target, target.entries) {
                Ok(plan) => self.download(ui, plan),
                Err(e) => ui.invoke_app_notice(e.to_string().into()),
            },
            1 => {
                if target.entries.len() == 1 && target.entries[0].kind == FileKind::Folder {
                    self.navigate(ui, target.entries[0].path.clone());
                }
            }
            2 | 3 | 7 => {
                let text = if action == 7 {
                    target.directory
                } else {
                    target
                        .entries
                        .iter()
                        .map(|e| {
                            if action == 2 {
                                e.name.as_str()
                            } else {
                                e.path.as_str()
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                match self.desktop.start(desktop_actions::Request::CopyText(text)) {
                    Ok(id) => {
                        self.menu.borrow_mut().pending = Some(Copy {
                            id,
                            target: target.target,
                            count: if action == 7 { 1 } else { target.entries.len() },
                        })
                    }
                    Err(e) => ui.invoke_app_notice(e.to_string().into()),
                }
            }
            4 => self.select_all(ui, true),
            5 => self.select_all(ui, false),
            6 => {
                if let Some((c, b)) = self.valid(ui) {
                    b.refresh(&c.target);
                }
            }
            _ => {}
        }
    }
    pub(super) fn sync_menu(&self, ui: &NativeWindow) {
        if ui.get_file_menu_open() {
            let valid = self
                .menu
                .borrow()
                .target
                .as_ref()
                .is_some_and(|t| self.menu_live(ui, t));
            if !valid {
                self.cancel_menu(ui, false);
            }
        }
        let id = self.menu.borrow().pending.as_ref().map(|p| p.id);
        let Some(id) = id else { return };
        let Some((done, result)) = self.desktop.status().completed else {
            return;
        };
        if done < id {
            return;
        }
        let Some(p) = self.menu.borrow_mut().pending.take() else {
            return;
        };
        if done != p.id || self.current(ui).is_none_or(|c| c.target != p.target) {
            return;
        }
        let message = match result {
            Ok(_) => {
                if ui.get_settings_english() {
                    format!("Copied {} item(s)", p.count)
                } else {
                    format!("已复制 {} 项", p.count)
                }
            }
            Err(e) => {
                if ui.get_settings_english() {
                    format!("Copy failed: {e}")
                } else {
                    format!("复制失败：{e}")
                }
            }
        };
        ui.invoke_app_notice(message.into());
    }
    pub(super) fn menu_key(
        &self,
        ui: &NativeWindow,
        code: &str,
        m: Modifiers,
        repeat: bool,
        composing: bool,
    ) -> bool {
        if !ui.get_file_menu_open() {
            return false;
        }
        let valid = self
            .menu
            .borrow()
            .target
            .as_ref()
            .is_some_and(|t| self.menu_live(ui, t));
        if !valid {
            self.cancel_menu(ui, false);
            return false;
        }
        if composing {
            return true;
        }
        match code {
            "Escape" => {
                if !repeat {
                    self.cancel_menu(ui, true);
                }
            }
            "ArrowUp" => self.menu_move(ui, -1),
            "ArrowDown" => self.menu_move(ui, 1),
            "Home" => self.menu_move(ui, -2),
            "End" => self.menu_move(ui, 2),
            "Tab" => self.menu_move(ui, if m.shift { -1 } else { 1 }),
            "Enter" | "NumpadEnter" | "Space" if !repeat => {
                if let Some(item) = ui
                    .get_file_menu_items()
                    .row_data(ui.get_file_menu_active() as usize)
                {
                    self.menu_action(ui, item.action, item.token.as_str());
                }
            }
            _ => {}
        }
        true
    }
}
