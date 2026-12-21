//! About/history presentation. Bundled notes only; no second update download/install implementation.
use crate::{NativeWindow, ReleaseRow};
use fstty_core::{
    about,
    desktop_actions::{self, Outcome, Pending, Request},
    font_input::Modifiers,
    general_settings::{Change, Controller},
    models::{Language, UpdateSourcePreference},
};
use slint::{ComponentHandle, StyledText, VecModel};
use std::{cell::RefCell, rc::Rc};
const CHANGELOG: &str = include_str!("../../CHANGELOG.md");
#[derive(Clone, Copy)]
enum Effect {
    Project,
    Email,
}
#[derive(Default)]
struct State {
    pending: Option<(Effect, Pending)>,
    copied: bool,
    error: Option<String>,
    history: bool,
    language: Option<bool>,
    held: Option<String>,
}
#[derive(Clone)]
pub struct Ui {
    general: Controller,
    desktop: desktop_actions::Controller,
    state: Rc<RefCell<State>>,
    rows: Rc<VecModel<ReleaseRow>>,
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        general: Controller,
        desktop: desktop_actions::Controller,
    ) -> Self {
        let this = Self {
            general,
            desktop,
            state: Default::default(),
            rows: Rc::new(VecModel::default()),
        };
        ui.set_about_rows(this.rows.clone().into());
        ui.set_about_version(env!("CARGO_PKG_VERSION").into());
        ui.set_about_project(about::PROJECT_URL.into());
        ui.set_about_email(about::CONTACT_EMAIL.into());
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_about_project_open(move || {
            if let Some(ui) = w.upgrade() {
                t.effect(&ui, Effect::Project);
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_about_email_copy(move || {
            if let Some(ui) = w.upgrade() {
                t.effect(&ui, Effect::Email);
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_about_auto_change(move |on| {
            if let Some(ui) = w.upgrade() {
                t.change(&ui, Change::AutoUpdate(on));
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_about_source_change(move |i| {
            if let Some(ui) = w.upgrade() {
                let source = match i {
                    0 => UpdateSourcePreference::Auto,
                    1 => UpdateSourcePreference::GitHub,
                    2 => UpdateSourcePreference::Mirror,
                    _ => {
                        t.state.borrow_mut().error =
                            Some("Unknown update source / 更新来源无效".into());
                        t.sync(&ui);
                        return;
                    }
                };
                t.change(&ui, Change::UpdateSource(source));
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_about_history(move || {
            if let Some(ui) = w.upgrade() {
                if !allowed(&ui) {
                    return;
                }
                t.state.borrow_mut().history = true;
                t.sync(&ui);
                ui.invoke_reset_release_history();
                ui.invoke_focus_release_history(2);
            }
        });
        let t = this.clone();
        let w = ui.as_weak();
        ui.on_about_history_close(move || {
            if let Some(ui) = w.upgrade() {
                t.close(&ui);
            }
        });
        this.sync(ui);
        this
    }
    fn effect(&self, ui: &NativeWindow, kind: Effect) {
        if !allowed(ui) || self.state.borrow().pending.is_some() || self.desktop.status().busy {
            return;
        }
        let request = match kind {
            Effect::Project => Request::OpenProject,
            Effect::Email => Request::CopyText(about::CONTACT_EMAIL.into()),
        };
        let mut state = self.state.borrow_mut();
        state.error = None;
        if matches!(kind, Effect::Email) {
            state.copied = false;
        }
        match self.desktop.start_observed(request) {
            Ok(p) => state.pending = Some((kind, p)),
            Err(e) => state.error = Some(e.to_string()),
        };
        drop(state);
        self.sync(ui);
    }
    fn change(&self, ui: &NativeWindow, change: Change) {
        if !allowed(ui) || self.general.status().saving {
            return;
        }
        self.state.borrow_mut().error = self.general.change(change).err().map(|e| e.to_string());
        self.sync(ui);
    }
    fn close(&self, ui: &NativeWindow) {
        self.state.borrow_mut().history = false;
        self.sync(ui);
        ui.invoke_focus_about_history();
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let status = self.general.status();
        let en = status.value.language == Language::EnUs;
        let mut state = self.state.borrow_mut();
        let completed = state
            .pending
            .as_ref()
            .and_then(|(kind, p)| p.result().map(|result| (*kind, result)));
        if let Some((kind, result)) = completed {
            state.pending = None;
            match (kind, result) {
                (Effect::Project, Ok(Outcome::ProjectOpened)) => {}
                (Effect::Email, Ok(Outcome::Copied)) => state.copied = true,
                (_, Err(e)) => state.error = Some(e.to_string()),
                _ => state.error = Some("Unexpected desktop reply / 桌面操作返回结果无效".into()),
            }
        }
        ui.set_about_auto(status.value.auto_update);
        ui.set_about_source(match status.value.update_source {
            UpdateSourcePreference::Auto => 0,
            UpdateSourcePreference::GitHub => 1,
            UpdateSourcePreference::Mirror => 2,
        });
        ui.invoke_refresh_about_controls();
        ui.set_about_opening(state.pending.is_some() || self.desktop.status().busy);
        ui.set_about_copied(state.copied);
        ui.set_about_error(
            state
                .error
                .clone()
                .or_else(|| status.error.map(|e| e.to_string()))
                .unwrap_or_default()
                .into(),
        );
        ui.set_about_history_open(state.history);
        if state.history && state.language != Some(en) {
            self.rows
                .set_vec(release_rows(CHANGELOG, &status.value.language));
            state.language = Some(en);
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
        if !self.state.borrow().history {
            return false;
        }
        if composing || (repeat && !matches!(code, "PageDown" | "PageUp" | "ArrowDown" | "ArrowUp"))
        {
            return true;
        }
        match code {
            "Escape" => {
                self.state.borrow_mut().held = Some(code.into());
                self.close(ui);
                true
            }
            "Tab" => {
                let current = ui.get_about_history_focused();
                ui.invoke_focus_release_history(if m.shift {
                    (current + 2) % 3
                } else {
                    (current + 1) % 3
                });
                true
            }
            "Enter" | "Space" if ui.get_about_history_focused() != 1 => {
                self.state.borrow_mut().held = Some(code.into());
                self.close(ui);
                true
            }
            "PageDown" => {
                ui.invoke_scroll_release_history(-360.);
                true
            }
            "PageUp" => {
                ui.invoke_scroll_release_history(360.);
                true
            }
            "ArrowDown" => {
                ui.invoke_scroll_release_history(-32.);
                true
            }
            "ArrowUp" => {
                ui.invoke_scroll_release_history(32.);
                true
            }
            _ => false,
        }
    }
}
pub(crate) fn allowed(ui: &NativeWindow) -> bool {
    ui.get_settings_open()
        && !ui.global::<crate::UpdatePanel>().get_installing()
        && ui.get_settings_page() == 1
        && !(ui.get_policy_open()
            || (ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing()))
        && !ui.get_about_history_open()
        && !ui.get_credentials_open()
        && !ui.get_light_blocking()
        && ui.get_recording_action() < 0
        && ui.get_manage_confirm() < 0
}
fn release_rows(text: &str, language: &Language) -> Vec<ReleaseRow> {
    let mut result = Vec::new();
    for release in about::history(text, language) {
        result.push(ReleaseRow {
            title: format!("v{} · {}", release.version, release.date).into(),
            heading: true,
            ..Default::default()
        });
        for block in about::blocks(&release.notes) {
            let safe = about::display_markdown(&block.text);
            if block.heading {
                result.push(ReleaseRow {
                    title: safe.into(),
                    heading: true,
                    ..Default::default()
                });
            } else {
                let body = StyledText::from_markdown(&safe)
                    .unwrap_or_else(|_| StyledText::from_plain_text(&safe));
                result.push(ReleaseRow {
                    body,
                    ..Default::default()
                });
            }
        }
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_notes_render_in_both_languages_without_markdown_fallback() {
        for language in [Language::ZhCn, Language::EnUs] {
            let releases = about::history(CHANGELOG, &language);
            for r in releases {
                for b in about::blocks(&r.notes).into_iter().filter(|b| !b.heading) {
                    let safe = about::display_markdown(&b.text);
                    assert!(
                        StyledText::from_markdown(&safe).is_ok(),
                        "{}: {}",
                        r.version,
                        safe
                    );
                }
            }
            let rows = release_rows(CHANGELOG, &language);
            assert!(rows.len() > 20);
            assert!(rows[0].title.starts_with("v2.1.0 · 2026-11-15"));
        }
    }
    #[test]
    fn unsupported_markdown_keeps_readable_plain_text() {
        let fixture = "## [1.0.0] - 2026-11-15\n```\n# literal\n```";
        let rows = release_rows(fixture, &Language::EnUs);
        assert_eq!(rows.len(), 2);
        assert!(!rows[1].heading);
    }
}
