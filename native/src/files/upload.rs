//! Slint presentation only. Picker state and background worker ownership stay in FsTTY.
use super::*;
use fstty_core::{models::TransferConflictDecision, upload_picker};
use std::collections::{HashMap, HashSet};
#[derive(Default)]
pub(super) struct State {
    revision: Option<(u64, bool)>,
    token: u64,
    rows: Rc<VecModel<FileRow>>,
    indices: HashMap<String, usize>,
    checked: HashSet<String>,
    was_open: bool,
    active: Option<String>,
    requested: Option<String>,
}
// The picker uses 32px logical rows. Preserve the visible focus row's
// position across sorting changes without undoing a deliberate scroll away.
fn refreshed_scroll(offset: f32, height: f32, count: usize, before: i32, after: i32) -> f32 {
    const ROW: f32 = 32.;
    let top = offset + before as f32 * ROW;
    let next = if before >= 0 && after >= 0 && top >= 0. && top + ROW <= height + 0.5 {
        top - after as f32 * ROW
    } else {
        offset
    };
    next.clamp(-(count as f32 * ROW - height).max(0.), 0.)
}

impl Ui {
    pub(super) fn install_upload(&self, ui: &NativeWindow) {
        ui.set_upload_rows(self.upload.borrow().rows.clone().into());
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_files_upload(move || {
                if let Some(ui) = weak.upgrade() {
                    let ui = &ui;
                    this.open_upload(ui);
                }
            });
        }
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_upload_cancel(move || {
                if let Some(ui) = weak.upgrade() {
                    let ui = &ui;
                    let target = this.runtime.uploads.status().target;
                    if this.runtime.uploads.close() {
                        this.sync_upload(ui);
                        if this.current(ui).is_some_and(|c| Some(c.target) == target) {
                            ui.invoke_focus_files_list();
                        }
                    };
                }
            });
        }
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_upload_navigate(move |p| {
                if let Some(_ui) = weak.upgrade() {
                    this.runtime.uploads.navigate(p.to_string());
                }
            });
        }
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_upload_parent(move || {
                if let Some(_ui) = weak.upgrade() {
                    let token = this.upload.borrow().token;
                    if let Some(p) = this
                        .runtime
                        .uploads
                        .directory_for_input(token)
                        .and_then(|d| d.parent.clone())
                    {
                        this.runtime.uploads.navigate(p);
                    };
                }
            });
        }
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_upload_refresh(move || {
                if let Some(ui) = weak.upgrade() {
                    let ui = &ui;
                    this.runtime
                        .uploads
                        .navigate(ui.get_upload_path().to_string());
                }
            });
        }
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_upload_select(move |p, t, c, s| {
                if let Some(ui) = weak.upgrade() {
                    let ui = &ui;
                    if let Ok(token) = t.parse() {
                        if this.runtime.uploads.select(p.as_str(), token, c, s) {
                            this.upload.borrow_mut().active = Some(p.to_string());
                            this.sync_upload(ui);
                        }
                    };
                }
            });
        }
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_upload_enter(move |p, t, double_click| {
                if let (Some(_ui), Ok(token)) = (weak.upgrade(), t.parse()) {
                    this.runtime
                        .uploads
                        .enter_folder(p.to_string(), token, double_click);
                }
            });
        }
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_upload_remove(move |p| {
                if let Some(ui) = weak.upgrade() {
                    let ui = &ui;
                    this.runtime.uploads.remove(Some(p.as_str()));
                    this.sync_upload(ui);
                }
            });
        }
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_upload_clear(move || {
                if let Some(ui) = weak.upgrade() {
                    let ui = &ui;
                    this.runtime.uploads.remove(None);
                    this.sync_upload(ui);
                }
            });
        }
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_upload_submit(move || {
                if let Some(ui) = weak.upgrade() {
                    let ui = &ui;
                    if let Some(c) = this.current(ui) {
                        if this.runtime.uploads.submit(&c.target) {
                            this.sync_upload(ui);
                        }
                    };
                }
            });
        }
        {
            let this = self.clone();
            let weak = ui.as_weak();
            ui.on_files_job_action(move |id, conflict, action| {
                if let Some(ui) = weak.upgrade() {
                    let ui = &ui;
                    if Self::blocked(ui) {
                        return;
                    }
                    if let Some(c) = this.current(ui) {
                        let decision = match action {
                            1 => Some(TransferConflictDecision::Overwrite),
                            2 => Some(TransferConflictDecision::Skip),
                            _ => None,
                        };
                        this.runtime.tasks.control(
                            &c.target,
                            id.as_str(),
                            (!conflict.is_empty()).then_some(conflict.as_str()),
                            decision,
                        );
                    };
                }
            });
        }
    }
    pub(super) fn open_upload(&self, ui: &NativeWindow) {
        let Some((c, b)) = self.valid(ui) else { return };
        let status = b.status();
        if status.busy() || !self.can_upload(&c.target) {
            return;
        }
        let Some(d) = status.directory else { return };
        if self.runtime.uploads.open(c.target, d.path.clone()) {
            self.blur();
            self.sync_upload(ui);
            ui.invoke_focus_upload_path();
        }
    }
    pub(super) fn sync_upload(&self, ui: &NativeWindow) {
        let current = self.current(ui);
        let invalidated = self
            .runtime
            .uploads
            .invalidate(current.as_ref().map(|c| &c.target));
        let english = ui.get_settings_english();
        let revision = self
            .upload
            .borrow()
            .revision
            .filter(|(_, lang)| *lang == english)
            .map(|(v, _)| v);
        let Some(s) = self.runtime.uploads.status_since(revision) else {
            self.sync_tasks(ui, current.as_ref());
            return;
        };
        if invalidated {
            ui.invoke_app_notice(
                if ui.get_settings_english() {
                    "Upload target disconnected or changed. Reopen Upload."
                } else {
                    "上传目标连接已失效或变化，请重新打开上传窗口。"
                }
                .into(),
            );
        }
        ui.set_upload_open(s.open);
        ui.set_upload_busy(s.submitting);
        ui.set_upload_loading(s.loading);
        let mut state = self.upload.borrow_mut();
        let language_changed = state.revision.is_some_and(|(_, lang)| lang != english);
        let closed = !s.open && state.was_open;
        let opened = s.open && !state.was_open;
        state.was_open = s.open;
        state.revision = Some((s.revision, english));
        if closed {
            state.rows.set_vec(Vec::new());
            state.indices = HashMap::new();
            state.checked.clear();
            state.active = None;
            state.requested = None;
            ui.set_upload_basket(Default::default());
            ui.set_upload_directory(Default::default());
            ui.set_upload_path(Default::default());
            ui.set_upload_error(Default::default());
            ui.set_upload_active(-1);
        }
        if s.open {
            ui.set_upload_error(s.error.clone().unwrap_or_default().into());
            ui.set_upload_remote(s.remote.clone().into());
            ui.set_upload_locations(
                Rc::new(VecModel::from(
                    s.locations
                        .iter()
                        .map(|l| crate::WorkMenuItem {
                            action: 0,
                            label: location(&l.label, english).into(),
                            token: l.path.clone().into(),
                            enabled: true,
                        })
                        .collect::<Vec<_>>(),
                ))
                .into(),
            );
            if state.requested != s.requested_path {
                state.requested = s.requested_path.clone();
                if let Some(p) = &s.requested_path {
                    ui.set_upload_path(p.clone().into());
                }
            }
            if !s.loading
                && state.token != s.row_token
                && s.error.is_none()
                && s.requested_path.as_deref() == Some(ui.get_upload_path().as_str())
            {
                if let Some(d) = &s.directory {
                    ui.set_upload_path(d.path.clone().into());
                }
            }
            let rows = s
                .directory
                .as_ref()
                .map(|d| d.entries.as_slice())
                .unwrap_or(&[]);
            let token = s.row_token.to_string();
            let checked: HashSet<_> = s
                .selected
                .iter()
                .map(|e| upload_picker::key(&e.path))
                .collect();
            // Refresh the row tokens even on failure, but only jump to the
            // top when we actually switch directories.
            if opened || language_changed || (!s.loading && state.token != s.row_token) {
                let same_directory = !opened
                    && s.directory
                        .as_ref()
                        .is_some_and(|d| ui.get_upload_directory().as_str() == d.path);
                let previous = ui.get_upload_active();
                let offset = ui.get_upload_scroll_y();
                state.token = s.row_token;
                if !same_directory {
                    state.active = None;
                    ui.invoke_reset_upload_scroll();
                }
                state.indices.clear();
                let model = rows
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let mut r = row(
                            &upload_picker::selection_row(e),
                            &token,
                            english,
                            Timestamp::Local,
                        );
                        r.link = !matches!(e.kind, FileKind::File | FileKind::Folder);
                        let key = upload_picker::key(&e.path);
                        r.selected = checked.contains(&key);
                        state.indices.insert(key, i);
                        r
                    })
                    .collect::<Vec<_>>();
                state.rows.set_vec(model);
                if same_directory {
                    // A refreshed index may now refer to a different file.
                    let active = state
                        .active
                        .as_ref()
                        .and_then(|path| state.indices.get(&upload_picker::key(path)).copied())
                        .filter(|&i| matches!(rows[i].kind, FileKind::Folder | FileKind::File));
                    state.active = active.map(|i| rows[i].path.clone());
                    ui.set_upload_scroll_y(refreshed_scroll(
                        offset,
                        ui.get_upload_rows_height(),
                        rows.len(),
                        previous,
                        active.map_or(-1, |i| i as i32),
                    ));
                }
            } else {
                for path in state.checked.symmetric_difference(&checked) {
                    if let Some(&i) = state.indices.get(path) {
                        if let Some(mut r) = state.rows.row_data(i) {
                            r.selected = checked.contains(path);
                            state.rows.set_row_data(i, r);
                        }
                    }
                }
            }
            // Compaction puts shorter parent paths first. A newly checked entry
            // can land anywhere, even when the number of selections shrinks.
            let reveal = s
                .selected
                .iter()
                .enumerate()
                .filter(|(_, e)| !state.checked.contains(&upload_picker::key(&e.path)))
                .max_by_key(|(_, e)| state.active.as_ref() == Some(&e.path))
                .map_or(-1, |(i, _)| i as i32);
            state.checked = checked;
            ui.set_upload_active(
                state
                    .active
                    .as_ref()
                    .and_then(|p| state.indices.get(&upload_picker::key(p)))
                    .map_or(-1, |i| *i as i32),
            );
            ui.set_upload_directory(
                s.directory
                    .as_ref()
                    .map(|d| d.path.clone())
                    .unwrap_or_default()
                    .into(),
            );
            ui.set_upload_truncated(s.directory.as_ref().is_some_and(|d| d.truncated));
            ui.set_upload_basket(
                Rc::new(VecModel::from(
                    s.selected
                        .iter()
                        .map(|e| {
                            row(
                                &upload_picker::selection_row(e),
                                &token,
                                english,
                                Timestamp::Local,
                            )
                        })
                        .collect::<Vec<_>>(),
                ))
                .into(),
            );
            ui.invoke_reveal_upload_choice(reveal);
        }
        drop(state);
        if closed && s.target.as_ref() == current.as_ref().map(|c| &c.target) {
            ui.invoke_focus_files_list();
        }
        self.sync_tasks(ui, current.as_ref());
    }
    pub(super) fn upload_key(
        &self,
        ui: &NativeWindow,
        code: &str,
        m: Modifiers,
        repeat: bool,
        composing: bool,
    ) -> bool {
        if composing {
            return false;
        }
        if code == "Escape" {
            if !repeat {
                ui.invoke_upload_cancel();
            }
            return true;
        }
        if code == "KeyL" && m.ctrl && !m.alt && !m.meta {
            if !repeat {
                ui.invoke_focus_upload_path();
            }
            return true;
        }
        if code == "ArrowUp" && m.alt && !m.ctrl {
            if !repeat {
                ui.invoke_upload_parent();
            }
            return true;
        }
        if !ui.get_upload_list_focused() || m.alt || m.meta {
            return false;
        }
        let token = self.upload.borrow().token;
        let Some(d) = self.runtime.uploads.directory_for_input(token) else {
            self.sync_upload(ui);
            return true;
        };
        let active = self.upload.borrow().active.clone();
        let current = active
            .as_ref()
            .and_then(|p| d.entries.iter().position(|r| &r.path == p));
        if let Some(movement) = RowMove::key(code, ui.get_upload_page_rows()) {
            if let Some(i) = movement.index(current, d.entries.len()) {
                let e = &d.entries[i];
                self.upload.borrow_mut().active = Some(e.path.clone());
                if m.ctrl && !m.shift {
                    self.runtime.uploads.focus_only(&e.path, token);
                } else {
                    self.runtime.uploads.select(&e.path, token, m.ctrl, m.shift);
                }
                self.sync_upload(ui);
                ui.set_upload_active(i as i32);
                ui.invoke_reveal_upload_active();
            }
            return true;
        }
        if code == "KeyA" && m.ctrl {
            if !repeat {
                self.runtime.uploads.select_all(token);
                self.sync_upload(ui);
            }
            return true;
        }
        if matches!(code, "Space" | "Enter" | "NumpadEnter") {
            if !repeat {
                if let Some(p) = active {
                    if code == "Space" {
                        self.runtime.uploads.select(&p, token, true, m.shift);
                        self.sync_upload(ui);
                    } else {
                        ui.invoke_upload_enter(p.into(), token.to_string().into(), false);
                    }
                }
            }
            return true;
        }
        false
    }
}
fn location(label: &str, english: bool) -> String {
    match label {
        "home" => {
            if english {
                "Home"
            } else {
                "主目录"
            }
        }
        "desktop" => {
            if english {
                "Desktop"
            } else {
                "桌面"
            }
        }
        "downloads" => {
            if english {
                "Downloads"
            } else {
                "下载"
            }
        }
        "documents" => {
            if english {
                "Documents"
            } else {
                "文档"
            }
        }
        _ => label,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::refreshed_scroll;

    #[test]
    fn refresh_keeps_visible_focus_but_respects_manual_scrolling_and_shorter_lists() {
        // Row 12 is visible at 60px before a refresh moves it to index 19.
        assert_eq!(refreshed_scroll(-324., 192., 40, 12, 19), -548.);
        assert_eq!(refreshed_scroll(-324., 192., 40, 3, 19), -324.);
        assert_eq!(refreshed_scroll(-324., 192., 40, 12, -1), -324.);
        assert_eq!(refreshed_scroll(-324., 192., 10, 12, -1), -128.);
        assert_eq!(refreshed_scroll(-324., 192., 2, 12, 0), 0.);
        assert_eq!(refreshed_scroll(-324., 192., 0, 12, -1), 0.);
    }
}
