//! Inline and modal projections share one controller for accepted SFTP writes.
use super::*;
use fstty_core::file_edit::Kind;
#[derive(Default)]
pub(super) struct State {
    name_click: Option<(String, String, std::time::Instant)>,
    inline_token: Option<String>,
    shown: bool,
    busy: bool,
    completed: u64,
    focus: i32,
    revision: u64,
    english: bool,
}
impl Ui {
    fn name_click(&self, ui: &NativeWindow, path: &str, token: &str, selected: bool) {
        let previous = self.edit_state.borrow_mut().name_click.take();
        let Some((connection, browser)) = self.valid(ui) else {
            return;
        };
        let status = browser.status();
        if status.busy()
            || self.state.borrow().revision != Some(status.revision)
            || token != ui.get_files_token().as_str()
            || ui.get_files_selected_count() != 1
            || !self.download.borrow().idle()
            || !self.runtime.tasks.available(&connection.target)
        {
            return;
        }
        let Some(d) = status.directory else { return };
        let Some(entry) = d
            .entries
            .get(ui.get_files_active() as usize)
            .filter(|e| e.path == path && matches!(e.kind, FileKind::File | FileKind::Folder))
        else {
            return;
        };
        if !selected
            || !previous.is_some_and(|(p, t, at)| {
                p == path && t == token && at.elapsed() <= std::time::Duration::from_millis(1500)
            })
        {
            self.edit_state.borrow_mut().name_click =
                Some((path.into(), token.into(), std::time::Instant::now()));
            return;
        }
        match self
            .runtime
            .edits
            .open(connection.target, d.path.clone(), Some(entry.clone()))
        {
            Ok(()) => {
                self.edit_state.borrow_mut().inline_token = Some(token.into());
                ui.set_files_scroll_x(0.);
                ui.invoke_reveal_files_active();
                self.sync_edit(ui);
            }
            Err(e) => ui.invoke_app_notice(e.to_string().into()),
        }
    }

    fn inline_current(&self, ui: &NativeWindow, status: &fstty_core::file_edit::Status) -> bool {
        let Some(Kind::Rename { path, .. }) = &status.kind else {
            return false;
        };
        let Some(c) = self.current(ui) else {
            return false;
        };
        if !ui.get_files_open()
            || status.target.as_ref() != Some(&c.target)
            || self.edit_state.borrow().inline_token.as_deref()
                != Some(ui.get_files_token().as_str())
        {
            return false;
        }
        self.runtime
            .browsers
            .borrow()
            .get(&c.target.tab)
            .is_some_and(|b| {
                b.connection == c
                    && Some(b.control.revision()) == self.state.borrow().revision
                    && b.selection.contains(path)
                    && self
                        .model
                        .row_data(ui.get_files_active() as usize)
                        .is_some_and(|r| r.path.as_str() == path)
            })
    }

    pub(super) fn install_edit(&self, ui: &NativeWindow) {
        let this = self.clone();
        let w = ui.as_weak();
        ui.on_files_name_click(move |path, token, selected| {
            if let Some(ui) = w.upgrade() {
                this.name_click(&ui, path.as_str(), token.as_str(), selected);
            }
        });
        let state = self.edit_state.clone();
        ui.on_files_reset_name_click(move || state.borrow_mut().name_click = None);
        let this = self.clone();
        let w = ui.as_weak();
        ui.on_file_edit_change(move |text| {
            if let Some(ui) = w.upgrade() {
                if !crate::input_state::blocked(&ui, crate::input_state::Owner::FileEdit)
                    && ui.get_file_edit_open()
                {
                    this.runtime.edits.edit(text.to_string());
                }
            }
        });
        let this = self.clone();
        let w = ui.as_weak();
        ui.on_file_edit_cancel(move || {
            if let Some(ui) = w.upgrade() {
                if this.runtime.edits.close() {
                    this.sync_edit(&ui);
                    if !Self::blocked(&ui) {
                        ui.invoke_focus_files_list();
                    }
                }
            }
        });
        let this = self.clone();
        let w = ui.as_weak();
        ui.on_file_edit_submit(move || {
            if let Some(ui) = w.upgrade() {
                if ui.get_file_edit_open()
                    && !crate::input_state::blocked(&ui, crate::input_state::Owner::FileEdit)
                {
                    if ui.get_file_inline() {
                        let s = this.runtime.edits.status();
                        if !s.open || s.busy {
                            return;
                        }
                        let unchanged = match &s.kind {
                            Some(Kind::Rename { original, .. }) => {
                                s.draft == *original || s.draft.trim() == original
                            }
                            _ => false,
                        };
                        if !this.inline_current(&ui, &s) || unchanged {
                            ui.invoke_file_edit_cancel();
                            return;
                        }
                        if !s.can_submit() {
                            ui.set_file_edit_invalid(true);
                            ui.invoke_focus_file_edit(0);
                            return;
                        }
                    }
                    if let Some(c) = this.current(&ui) {
                        if let Err(e) = this.runtime.edits.submit(&c.target) {
                            ui.invoke_app_notice(e.to_string().into());
                        }
                        this.sync_edit(&ui);
                    }
                }
            }
        });
        let this = self.clone();
        ui.on_file_edit_focused(move |i| this.edit_state.borrow_mut().focus = i);
    }
    pub(super) fn open_edit(
        &self,
        ui: &NativeWindow,
        target: Target,
        parent: String,
        entry: Option<FileEntry>,
    ) {
        if Self::blocked(ui)
            || self.current(ui).is_none_or(|c| c.target != target)
            || !self.download.borrow().idle()
        {
            return;
        }
        match self.runtime.edits.open(target, parent, entry) {
            Ok(()) => {
                self.blur();
                self.sync_edit(ui);
                ui.invoke_focus_file_edit(0);
            }
            Err(e) => ui.invoke_app_notice(e.to_string().into()),
        }
    }
    pub(super) fn open_move(
        &self,
        ui: &NativeWindow,
        target: Target,
        parent: String,
        entry: FileEntry,
    ) {
        if Self::blocked(ui)
            || self.current(ui).is_none_or(|c| c.target != target)
            || !self.download.borrow().idle()
        {
            return;
        }
        match self.runtime.edits.open_move(target, parent, entry) {
            Ok(()) => {
                self.blur();
                self.sync_edit(ui);
                ui.invoke_focus_file_edit(0);
            }
            Err(e) => ui.invoke_app_notice(e.to_string().into()),
        }
    }
    pub(super) fn open_delete(
        &self,
        ui: &NativeWindow,
        target: Target,
        parent: String,
        entries: Vec<FileEntry>,
    ) {
        if Self::blocked(ui)
            || self.current(ui).is_none_or(|c| c.target != target)
            || !self.download.borrow().idle()
        {
            return;
        }
        match self.runtime.edits.open_delete(target, parent, entries) {
            Ok(()) => {
                self.blur();
                self.sync_edit(ui);
                ui.invoke_focus_file_edit(1);
            }
            Err(e) => ui.invoke_app_notice(e.to_string().into()),
        }
    }
    pub(super) fn sync_edit(&self, ui: &NativeWindow) {
        let current = self.current(ui);
        if self.edit_state.borrow().inline_token.is_some() {
            let status = self.runtime.edits.status();
            if !status.open || !self.inline_current(ui, &status) {
                self.edit_state.borrow_mut().inline_token = None;
                if status.open && !status.busy {
                    self.runtime.edits.close();
                }
            }
        }
        self.runtime.edits.bind(current.as_ref().map(|c| &c.target));
        let s = self.runtime.edits.status();
        if let Some(c) = s.completed.as_ref() {
            let mut state = self.edit_state.borrow_mut();
            if state.completed != c.revision {
                state.completed = c.revision;
                drop(state);
                if c.error.is_none() && !c.path.is_empty() {
                    if let Some((p, _)) = c.path.rsplit_once('/') {
                        if (if p.is_empty() { "/" } else { p }) != c.parent {
                            ui.invoke_app_notice(
                                format!(
                                    "{} {}",
                                    if ui.get_settings_english() {
                                        "Moved to"
                                    } else {
                                        "已移动到"
                                    },
                                    c.path
                                )
                                .into(),
                            );
                        }
                    }
                }
                if c.error.is_none() || c.path.is_empty() {
                    if let Some(b) = self.runtime.browsers.borrow_mut().get_mut(&c.target.tab) {
                        if b.connection.target == c.target {
                            let status = b.control.status();
                            let result_parent =
                                c.path
                                    .rsplit_once('/')
                                    .map(|(p, _)| if p.is_empty() { "/" } else { p });
                            let requested = status.requested_path.as_deref();
                            if requested == Some(c.parent.as_str())
                                || (result_parent.is_some() && requested == result_parent)
                            {
                                if !c.path.is_empty() && requested == result_parent {
                                    b.result_focus = Some((c.path.clone(), b.selection.revision()));
                                }
                                b.control.refresh(&c.target);
                            }
                        }
                    }
                }
            }
        }
        let visible = s.open
            && !s.background
            && current
                .as_ref()
                .is_some_and(|c| Some(&c.target) == s.target.as_ref())
            && !ui.get_settings_open()
            && !ui.get_light_blocking();
        let was = self.edit_state.borrow().shown;
        let was_busy = self.edit_state.borrow().busy;
        self.edit_state.borrow_mut().busy = s.busy;
        ui.set_file_inline(visible && self.edit_state.borrow().inline_token.is_some());
        ui.set_file_edit_open(visible);
        self.edit_state.borrow_mut().shown = visible;
        if !visible {
            if was
                && current
                    .as_ref()
                    .is_some_and(|c| Some(&c.target) == s.target.as_ref())
                && !Self::blocked(ui)
            {
                ui.invoke_focus_files_list();
            }
            return;
        }
        let deleting = matches!(s.kind, Some(Kind::Delete));
        ui.set_file_edit_delete(deleting);
        ui.set_file_edit_stopping(s.cancel_requested);
        let pending = s
            .items
            .iter()
            .filter(|i| !matches!(i.state, fstty_core::file_edit::DeleteState::Deleted))
            .count();
        let deleted = s.items.len() - pending;
        let failed = s
            .items
            .iter()
            .filter(|i| matches!(i.state, fstty_core::file_edit::DeleteState::Failed(_)))
            .count();
        let attempted = s
            .items
            .iter()
            .any(|i| !matches!(i.state, fstty_core::file_edit::DeleteState::Pending));
        ui.set_file_edit_attempted(attempted);
        ui.set_file_edit_remaining(pending as i32);
        let english = ui.get_settings_english();
        ui.set_file_edit_summary(
            if english {
                format!(
                    "Selected: {} · Deleted: {deleted} · Failed: {failed} · Remaining: {pending}",
                    s.items.len()
                )
            } else {
                format!(
                    "所选 {} 项 · 已删除 {deleted} · 失败 {failed} · 未完成 {pending}",
                    s.items.len()
                )
            }
            .into(),
        );
        if self.edit_state.borrow().revision != s.revision
            || self.edit_state.borrow().english != english
        {
            self.edit_state.borrow_mut().english = english;
            self.edit_state.borrow_mut().revision = s.revision;
            let rows = s
                .items
                .iter()
                .map(|i| {
                    use fstty_core::file_edit::DeleteState as D;
                    let result = match &i.state {
                        D::Pending => if english { "Pending" } else { "待处理" }.to_string(),
                        D::Running => if english {
                            "Deleting…"
                        } else {
                            "正在删除…"
                        }
                        .to_string(),
                        D::Deleted => if english { "Deleted" } else { "已删除" }.to_string(),
                        D::Failed(e) => format!(
                            "{}: {e}",
                            if english {
                                "Failed / deletion may be partial"
                            } else {
                                "失败，可能已部分删除"
                            }
                        ),
                        D::Stopped { modified } => if *modified {
                            if english {
                                "Stopped / partially deleted"
                            } else {
                                "已停止，部分内容已删除"
                            }
                        } else {
                            if english {
                                "Stopped / not deleted"
                            } else {
                                "已停止，尚未删除"
                            }
                        }
                        .to_string(),
                    };
                    format!("{}\n{result}", i.path).into()
                })
                .collect::<Vec<slint::SharedString>>();
            ui.set_file_edit_rows(Rc::new(VecModel::from(rows)).into());
        }
        ui.set_file_edit_busy(s.busy);
        ui.set_file_edit_can_save(s.can_submit());
        ui.set_file_edit_rename(matches!(s.kind, Some(Kind::Rename { .. })));
        ui.set_file_edit_move(matches!(s.kind, Some(Kind::Move { .. })));
        ui.set_file_edit_path(if let Some(Kind::Move { path }) = &s.kind {
            path.clone().into()
        } else {
            s.parent.into()
        });
        ui.set_file_edit_error(s.error.unwrap_or_default().into());
        ui.set_file_edit_text(s.draft.into());
        ui.set_file_edit_invalid(
            (ui.get_file_inline() || !ui.get_file_edit_text().is_empty())
                && if let Some(Kind::Move { path }) = &s.kind {
                    fstty_core::file_edit::move_target(path, ui.get_file_edit_text().as_str())
                        .is_err()
                } else {
                    fstty_core::file_edit::name_checked(ui.get_file_edit_text().as_str()).is_err()
                },
        );
        if !was || (was_busy && !s.busy) {
            ui.invoke_focus_file_edit(if deleting { 1 } else { 0 });
        }
    }
    pub(super) fn edit_key(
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
        if code == "Escape" && !m.ctrl && !m.alt && !m.meta {
            if !repeat {
                ui.invoke_file_edit_cancel();
            }
            return true;
        }
        if ui.get_file_inline() {
            if code == "Tab" && !m.ctrl && !m.alt && !m.meta {
                if !repeat {
                    ui.invoke_file_edit_submit();
                }
                return true;
            }
            return code == "Enter" && repeat;
        }
        if code == "Tab" && !m.ctrl && !m.alt && !m.meta {
            if !repeat {
                let s = self.runtime.edits.status();
                let available = if matches!(s.kind, Some(Kind::Delete)) {
                    if s.busy && s.cancel_requested {
                        vec![]
                    } else if s.can_submit() {
                        vec![1, 2]
                    } else {
                        vec![1]
                    }
                } else if s.busy {
                    vec![]
                } else if s.can_submit() {
                    vec![0, 1, 2]
                } else {
                    vec![0, 1]
                };
                if !available.is_empty() {
                    let current = self.edit_state.borrow().focus;
                    let index = available.iter().position(|i| *i == current).unwrap_or(0);
                    let next = if m.shift {
                        (index + available.len() - 1) % available.len()
                    } else {
                        (index + 1) % available.len()
                    };
                    self.edit_state.borrow_mut().focus = available[next];
                    ui.invoke_focus_file_edit(available[next]);
                }
            }
            return true;
        }
        false
    }
}
