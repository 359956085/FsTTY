//! Explicit, read-only approved SSH/SFTP + native window acceptance. No remote writes or shell commands.
pub(crate) mod devices;
pub(crate) mod upload;
use crate::{
    appearance, catalogue, files,
    runtime::{TerminalHandle, Workspace},
    KeyHandler, NativeHost, NativeWindow, TabView, WindowChecks,
};
use fstty_core::{
    appearance::Change,
    font_input::Modifiers,
    models::{LocalShell, ThemePreference},
    shortcuts::Controller,
};
use slint::{ComponentHandle, Model};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
#[derive(Default)]
struct State {
    step: u8,
    delay: u8,
    done: bool,
    error: Option<String>,
    old_row: Option<crate::FileRow>,
    open_width: f32,
    initial_name_width: i32,
    theme: usize,
    records: Vec<String>,
    expected_copy: String,
    notice: String,
}
#[derive(Clone)]
pub struct Probe {
    state: Rc<RefCell<State>>,
    terminal: TerminalHandle,
    other: uuid::Uuid,
    app: Workspace,
    home: String,
    started: Instant,
    appearance: appearance::Runtime,
    screen: Arc<Mutex<slint_term_core::Terminal>>,
    generation: Option<u64>,
    clipboard: Arc<Clipboard>,
    desktop: fstty_core::desktop_actions::Controller,
    upload: Option<upload::Fixture>,
    devices: Option<devices::Fixture>,
}
fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(message.into())
    }
}
impl Probe {
    fn record(&self, ui: &NativeWindow, label: &str) {
        self.state.borrow_mut().records.push(format!(
            "{label}\t{}\t{}\t{}\t{}\t{}\t{}",
            ui.get_files_open(),
            ui.get_files_directory(),
            ui.get_files_rows().row_count(),
            ui.get_terminal_width(),
            ui.get_files_panel_width(),
            ui.get_appearance_kind()
        ));
    }
    pub fn tick(
        &self,
        ui: &NativeWindow,
        files: &files::Ui,
        tabs: &Rc<RefCell<Vec<TabView>>>,
        keyboard: &KeyHandler,
    ) {
        if self.state.borrow().done || self.state.borrow().error.is_some() {
            return;
        }
        if let Err(e) = self.advance(ui, files, tabs, keyboard) {
            crate::workspace_probe::capture(ui, "files-failure");
            self.state.borrow_mut().error = Some(e);
            let _ = slint::quit_event_loop();
        }
    }
    fn advance(
        &self,
        ui: &NativeWindow,
        _files: &files::Ui,
        tabs: &Rc<RefCell<Vec<TabView>>>,
        keyboard: &KeyHandler,
    ) -> Result<(), String> {
        check(
            self.started.elapsed() < Duration::from_secs(90),
            "file UI acceptance timed out",
        )?;
        let mut state = self.state.borrow_mut();
        if state.delay > 0 {
            state.delay -= 1;
            return Ok(());
        }
        let step = state.step;
        drop(state);
        let advance = |step, delay| {
            let mut s = self.state.borrow_mut();
            s.step = step;
            s.delay = delay;
        };
        if (140..=159).contains(&step) {
            if let Some((s, d)) = self
                .devices
                .as_ref()
                .ok_or("device fixture missing")?
                .advance(ui, step, self.other, self.terminal.id())?
            {
                advance(s, d)
            }
            return Ok(());
        }
        if step >= 50 {
            let next = self
                .upload
                .as_ref()
                .ok_or("upload fixture missing")?
                .advance(
                    ui,
                    keyboard,
                    step,
                    &self.home,
                    self.other,
                    self.terminal.id(),
                )?;
            if let Some((s, d)) = next {
                advance(s, d)
            }
            return Ok(());
        }
        match step {
            0 => {
                ui.invoke_select_tab(self.terminal.id().to_string().into());
                if !ui.get_files_available() {
                    return Ok(());
                }
                ui.invoke_files_toggle();
                advance(1, 4);
            }
            1 => {
                if ui.get_files_busy() || ui.get_files_directory().as_str() != self.home {
                    return Ok(());
                }
                check(
                    ui.get_files_error().is_empty(),
                    "initial SFTP directory failed",
                )?;
                let row = ui.get_files_rows().iter().find(|r| r.directory).ok_or(
                    "acceptance requires an existing home subdirectory for stale-row checks",
                )?;
                self.state.borrow_mut().old_row = Some(row.clone());
                self.record(ui, "home");
                ui.invoke_focus_files_list();
                ui.invoke_files_row_action(row.path, row.token, false);
                check(
                    keyboard(ui, "Enter", Modifiers::default(), false, false),
                    "file list Enter was not consumed",
                )?;
                check(
                    keyboard(ui, "Enter", Modifiers::default(), true, false),
                    "repeated Enter was not consumed",
                )?;
                advance(20, 4);
            }
            2 => {
                let ctrl = Modifiers {
                    ctrl: true,
                    ..Default::default()
                };
                check(
                    keyboard(ui, "KeyL", ctrl, false, false),
                    "Ctrl+L was not consumed in files",
                )?;
                advance(3, 3);
            }
            3 => {
                check(
                    ui.get_files_path_focused() && ui.get_workspace_text_editing(),
                    "file path does not own text input",
                )?;
                check(
                    tabs.borrow()
                        .iter()
                        .filter_map(|t| t.binding.as_ref())
                        .all(|b| !b.borrow().is_focused()),
                    "terminal retained focus while editing file path",
                )?;
                let missing = format!("/fstty-readonly-missing-{}", uuid::Uuid::new_v4().simple());
                ui.set_files_path(missing.clone().into());
                ui.invoke_files_navigate(missing.into());
                advance(4, 3);
            }
            4 => {
                if ui.get_files_busy() || ui.get_files_error().is_empty() {
                    return Ok(());
                }
                check(
                    ui.get_files_directory().as_str() == self.home,
                    "failed navigation replaced committed directory",
                )?;
                self.record(ui, "missing-kept-home");
                ui.invoke_files_refresh();
                advance(5, 4);
            }
            5 => {
                if ui.get_files_busy() || ui.get_files_error().is_empty() {
                    return Ok(());
                }
                ui.invoke_files_home();
                advance(6, 3);
            }
            6 => {
                if ui.get_files_busy()
                    || ui.get_files_directory().as_str() != self.home
                    || !ui.get_files_error().is_empty()
                {
                    return Ok(());
                }
                ui.invoke_files_parent();
                advance(7, 3);
            }
            7 => {
                if ui.get_files_busy() || ui.get_files_directory().as_str() != parent(&self.home) {
                    return Ok(());
                }
                let row = self.state.borrow().old_row.clone().unwrap();
                ui.invoke_files_row_action(row.path, row.token, true);
                advance(8, 6);
            }
            8 => {
                check(
                    !ui.get_files_busy()
                        && ui.get_files_directory().as_str() == parent(&self.home)
                        && ui.get_files_error().is_empty(),
                    "stale row triggered a directory read",
                )?;
                self.record(ui, "stale-row-rejected");
                ui.invoke_select_tab(self.other.to_string().into());
                advance(9, 4);
            }
            9 => {
                check(
                    !ui.get_files_available() && !ui.get_files_open(),
                    "dormant local tab exposed remote file target",
                )?;
                let row = self.state.borrow().old_row.clone().unwrap();
                ui.invoke_files_row_action(row.path, row.token, true);
                ui.invoke_select_tab(self.terminal.id().to_string().into());
                advance(10, 4);
            }
            10 => {
                check(
                    ui.get_files_open() && ui.get_files_directory().as_str() == parent(&self.home),
                    "SSH tab did not restore its own browser directory",
                )?;
                self.state.borrow_mut().open_width = ui.get_terminal_width();
                ui.invoke_files_toggle();
                advance(11, 6);
            }
            11 => {
                check(
                    !ui.get_files_open()
                        && ui.get_terminal_width() > self.state.borrow().open_width,
                    "collapsing file pane did not refit terminal",
                )?;
                ui.invoke_files_toggle();
                advance(12, 6);
            }
            12 => {
                check(
                    ui.get_files_directory().as_str() == parent(&self.home),
                    "reopening reset browser directory",
                )?;
                check(
                    ui.get_terminal_width() > 0.,
                    "file panel consumed entire terminal",
                )?;
                self.record(ui, "reopened");
                if !crate::workspace_probe::capture(ui, "files-wide") {
                    return Ok(());
                }
                ui.window().set_size(slint::LogicalSize::new(960., 640.));
                advance(13, 12);
            }
            13 => {
                check(
                    ui.get_terminal_width() > 0. && ui.get_files_panel_width() >= 300.,
                    "narrow window has invalid panel geometry",
                )?;
                check(
                    ui.get_terminal_origin_x() + ui.get_terminal_width() <= ui.get_files_panel_x(),
                    "file panel overlaps terminal viewport",
                )?;
                check(
                    ui.get_files_panel_x() + ui.get_files_panel_width()
                        <= ui.window().size().width as f32 / ui.window().scale_factor() + 1.,
                    "file panel extends beyond window edge",
                )?;
                self.record(ui, "narrow");
                if !crate::workspace_probe::capture(ui, "files-narrow") {
                    return Ok(());
                }
                ui.invoke_files_navigate("/".into());
                advance(22, 6);
            }
            22 => {
                if ui.get_files_busy() || ui.get_files_directory().as_str() != "/" {
                    return Ok(());
                }
                check(
                    ui.get_files_rows().row_count() > 15,
                    "root directory does not provide a scroll fixture",
                )?;
                ui.invoke_focus_files_list();
                ui.invoke_files_move(-2);
                ui.invoke_files_move(1);
                advance(23, 4);
            }
            23 => {
                check(
                    ui.get_files_active() == 1 && ui.get_files_scroll_y().abs() < 0.5,
                    "visible keyboard row unnecessarily moved the viewport",
                )?;
                ui.invoke_files_move(2);
                advance(24, 4);
            }
            24 => {
                check(
                    ui.get_files_scroll_y() < 0.
                        && ui.get_files_active() == ui.get_files_rows().row_count() as i32 - 1,
                    "last directory row was not revealed",
                )?;
                if !crate::workspace_probe::capture(ui, "files-scroll-end") {
                    return Ok(());
                }
                self.record(ui, "scroll-end");
                ui.invoke_files_move(-2);
                advance(25, 4);
            }
            25 => {
                check(
                    ui.get_files_active() == 0 && ui.get_files_scroll_y().abs() < 0.5,
                    "Home did not restore first row",
                )?;
                ui.window().set_size(slint::LogicalSize::new(1440., 920.));
                ui.invoke_files_home();
                advance(15, 12);
            }
            14 => {
                ui.invoke_files_home();
                advance(15, 4);
            }
            15 => {
                if ui.get_files_busy() || ui.get_files_directory().as_str() != self.home {
                    return Ok(());
                }
                // Force overflow independently of the default pane width.
                self.state.borrow_mut().initial_name_width = ui.get_files_name_width();
                ui.set_files_name_width(480);
                advance(45, 4);
            }
            45 => {
                ui.set_files_scroll_x(-120.);
                advance(19, 6);
            }
            19 => {
                check(
                    ui.get_files_scroll_x() < -100.,
                    "file metadata columns did not scroll horizontally",
                )?;
                if !crate::workspace_probe::capture(ui, "files-permissions-columns") {
                    return Ok(());
                }
                self.record(ui, "permissions-columns");
                ui.set_files_scroll_x(0.);
                ui.set_files_name_width(self.state.borrow().initial_name_width);
                advance(30, 0);
            }
            20 => {
                let path = self.state.borrow().old_row.as_ref().unwrap().path.clone();
                if ui.get_files_busy() || ui.get_files_directory() != path {
                    return Ok(());
                }
                check(
                    ui.get_files_error().is_empty(),
                    "selected directory did not open",
                )?;
                self.record(ui, "keyboard-enter-folder");
                ui.invoke_files_home();
                advance(21, 4);
            }
            21 => {
                if ui.get_files_busy() || ui.get_files_directory().as_str() != self.home {
                    return Ok(());
                }
                ui.invoke_focus_files_list();
                advance(2, 3);
            }
            30 => {
                let rows = ui.get_files_rows().iter().collect::<Vec<_>>();
                check(
                    rows.len() >= 4,
                    "multi-selection needs four directory entries",
                )?;
                ui.invoke_focus_files_list();
                pick(ui, 0, false, false);
                pick(ui, 2, true, false);
                check(
                    selected(ui) == [0, 2],
                    "Ctrl selection did not toggle by path",
                )?;
                pick(ui, 3, false, true);
                check(selected(ui) == [2, 3], "Shift range did not retain anchor")?;
                pick(ui, 0, true, true);
                check(
                    selected(ui) == [0, 1, 2, 3],
                    "Ctrl+Shift did not union selection",
                )?;
                let ctrl = Modifiers {
                    ctrl: true,
                    ..Default::default()
                };
                check(
                    keyboard(ui, "KeyA", ctrl, false, false),
                    "Ctrl+A was not consumed",
                )?;
                check(
                    selected(ui).len() == rows.len(),
                    "Ctrl+A did not select all rows",
                )?;
                keyboard(ui, "Home", ctrl, false, false);
                check(
                    selected(ui).len() == rows.len() && ui.get_files_active() == 0,
                    "Ctrl+Home changed selection instead of focus",
                )?;
                keyboard(ui, "Space", ctrl, false, false);
                check(
                    selected(ui).len() == rows.len() - 1 && !rows_selected(ui, 0),
                    "Ctrl+Space did not toggle focus",
                )?;
                pick(ui, 0, false, false);
                pick(ui, 2, false, true);
                check(
                    selected(ui) == [0, 1, 2] && ui.get_files_selected_count() == 3,
                    "selected rows and footer diverged",
                )?;
                keyboard(ui, "Enter", Modifiers::default(), false, false);
                check(
                    !ui.get_files_busy() && ui.get_files_directory().as_str() == self.home,
                    "Enter on a batch navigated a directory",
                )?;
                self.state.borrow_mut().expected_copy = rows[..3]
                    .iter()
                    .map(|r| r.name.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                ui.invoke_files_context(
                    rows[1].path.clone(),
                    rows[1].token.clone(),
                    ui.get_files_panel_x() + 20.,
                    170.,
                );
                check(
                    ui.get_file_menu_open() && selected(ui) == [0, 1, 2],
                    "row context lost batch",
                )?;
                self.record(ui, "multi-selection");
                advance(31, 4);
            }
            31 => {
                if !crate::workspace_probe::capture(ui, "files-batch-menu") {
                    return Ok(());
                }
                keyboard(ui, "End", Modifiers::default(), false, false);
                check(
                    ui.get_file_menu_active() == ui.get_file_menu_items().row_count() as i32 - 1,
                    "menu End did not focus final item",
                )?;
                keyboard(ui, "Escape", Modifiers::default(), false, false);
                check(
                    !ui.get_file_menu_open() && ui.get_files_list_focused(),
                    "menu Escape lost list focus",
                )?;
                check(
                    keyboard(
                        ui,
                        "F10",
                        Modifiers {
                            shift: true,
                            ..Default::default()
                        },
                        false,
                        false,
                    ),
                    "Shift+F10 was not consumed",
                )?;
                check(
                    ui.get_file_menu_open(),
                    "keyboard context menu did not open",
                )?;
                keyboard(ui, "Enter", Modifiers::default(), true, false);
                check(
                    ui.get_file_menu_open() && self.clipboard.writes.lock().unwrap().is_empty(),
                    "repeat activated menu action",
                )?;
                keyboard(ui, "Enter", Modifiers::default(), false, true);
                check(ui.get_file_menu_open(), "composition activated menu action")?;
                keyboard(ui, "Home", Modifiers::default(), false, false);
                keyboard(ui, "Enter", Modifiers::default(), false, false);
                advance(32, 4);
            }
            32 => {
                if self.desktop.status().busy {
                    return Ok(());
                }
                check(
                    self.clipboard.writes.lock().unwrap().as_slice()
                        == [self.state.borrow().expected_copy.clone()],
                    "batch copy names was not one newline-separated displayed-order snapshot",
                )?;
                check(
                    ui.get_app_notice_text().contains('3'),
                    "copy completion feedback missing",
                )?;
                context(ui, 1);
                action(ui, 3);
                advance(33, 4);
            }
            33 => {
                if self.desktop.status().busy {
                    return Ok(());
                }
                let expected = ui
                    .get_files_rows()
                    .iter()
                    .take(3)
                    .map(|r| r.path.to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                check(
                    self.clipboard.writes.lock().unwrap().get(1) == Some(&expected),
                    "full paths did not match selection",
                )?;
                context(ui, 0);
                let old = menu_item(ui, 3);
                action(ui, 6);
                ui.invoke_file_menu_action(old.action, old.token);
                advance(34, 4);
            }
            34 => {
                if ui.get_files_busy() {
                    return Ok(());
                }
                check(
                    self.clipboard.writes.lock().unwrap().len() == 2 && selected(ui) == [0, 1, 2],
                    "refresh lost selection or accepted a stale menu",
                )?;
                context(ui, 1);
                let old = menu_item(ui, 3);
                ui.invoke_select_tab(self.other.to_string().into());
                ui.invoke_file_menu_action(old.action, old.token);
                check(!ui.get_file_menu_open(), "tab switch left stale menu open")?;
                ui.invoke_select_tab(self.terminal.id().to_string().into());
                advance(35, 5);
            }
            35 => {
                check(
                    selected(ui) == [0, 1, 2] && self.clipboard.writes.lock().unwrap().len() == 2,
                    "tab switch lost selection or copied to stale target",
                )?;
                ui.set_files_path("/uncommitted-path-must-not-be-copied".into());
                ui.invoke_files_context(
                    "".into(),
                    ui.get_files_token(),
                    ui.get_files_panel_x() + 20.,
                    170.,
                );
                check(
                    ui.get_file_menu_open() && selected(ui) == [0, 1, 2],
                    "background context cleared selection",
                )?;
                action(ui, 7);
                advance(36, 4);
            }
            36 => {
                if self.desktop.status().busy {
                    return Ok(());
                }
                check(
                    self.clipboard.writes.lock().unwrap().get(2) == Some(&self.home),
                    "background copied draft instead of committed directory",
                )?;
                self.clipboard.fail.store(true, Ordering::Release);
                context(ui, 0);
                action(ui, 2);
                advance(37, 4);
            }
            37 => {
                if self.desktop.status().busy {
                    return Ok(());
                }
                check(
                    ui.get_app_notice_text()
                        .contains("fixture clipboard unavailable")
                        && selected(ui) == [0, 1, 2],
                    "clipboard failure lacked feedback or changed selection",
                )?;
                self.record(ui, "copy-failure-kept-selection");
                self.clipboard.fail.store(false, Ordering::Release);
                self.clipboard.pause.store(true, Ordering::Release);
                context(ui, 0);
                action(ui, 2);
                self.state.borrow_mut().notice = ui.get_app_notice_text().to_string();
                ui.invoke_select_tab(self.other.to_string().into());
                advance(38, 4);
            }
            38 => {
                if !self.clipboard.entered.load(Ordering::Acquire) {
                    return Ok(());
                }
                self.clipboard.release();
                advance(39, 4);
            }
            39 => {
                if self.desktop.status().busy {
                    return Ok(());
                }
                check(
                    ui.get_app_notice_text().as_str() == self.state.borrow().notice,
                    "late copy completion showed feedback on another tab",
                )?;
                ui.invoke_select_tab(self.terminal.id().to_string().into());
                advance(40, 4);
            }
            40 => {
                check(
                    selected(ui) == [0, 1, 2],
                    "returning tab lost batch selection",
                )?;
                context(ui, 3);
                check(
                    selected(ui) == [3],
                    "context on unselected row did not replace selection",
                )?;
                action(ui, 5);
                check(
                    selected(ui).is_empty() && ui.get_files_selected_count() == 0,
                    "menu clear did not clear selection",
                )?;
                ui.invoke_files_context(
                    "".into(),
                    ui.get_files_token(),
                    ui.get_files_panel_x() + 20.,
                    170.,
                );
                action(ui, 4);
                check(
                    selected(ui).len() == ui.get_files_rows().row_count(),
                    "menu Select all did not select all",
                )?;
                ui.invoke_files_clear();
                pick(ui, 0, false, false);
                pick(ui, 2, true, false);
                ui.set_files_path(self.home.clone().into());
                self.record(ui, "menu-stale-copy-focus-passed");
                advance(41, 35);
            }
            41 => {
                ui.invoke_files_clear();
                let row = ui
                    .get_files_rows()
                    .row_data(0)
                    .ok_or("missing first folder")?;
                check(
                    row.directory,
                    "pointer double-click fixture requires first row folder",
                )?;
                self.state.borrow_mut().old_row = Some(row);
                pointer(ui, 0, slint::platform::PointerEventButton::Left);
                check(
                    selected(ui) == [0],
                    "actual Slint pointer click did not select row",
                )?;
                pointer(ui, 0, slint::platform::PointerEventButton::Left);
                advance(42, 4);
            }
            42 => {
                if ui.get_files_busy() {
                    return Ok(());
                }
                let expected = self.state.borrow().old_row.as_ref().unwrap().path.clone();
                check(
                    ui.get_files_directory() == expected,
                    "real Slint double-click did not open folder after selection model update",
                )?;
                self.record(ui, "slint-pointer-double-click");
                ui.invoke_files_home();
                advance(43, 35);
            }
            43 => {
                if ui.get_files_busy() || ui.get_files_directory().as_str() != self.home {
                    return Ok(());
                }
                pick(ui, 0, false, false);
                pick(ui, 2, true, false);
                pointer(ui, 2, slint::platform::PointerEventButton::Right);
                check(
                    ui.get_file_menu_open() && selected(ui) == [0, 2],
                    "Slint right click failed or cleared batch",
                )?;
                self.record(ui, "slint-pointer-context-kept-batch");
                advance(44, 4);
            }
            44 => {
                if !crate::workspace_probe::capture(ui, "files-pointer-menu") {
                    return Ok(());
                }
                ui.invoke_file_menu_cancel();
                advance(if self.upload.is_some() { 50 } else { 16 }, 4);
            }
            16 => {
                let themes = [
                    ThemePreference::Light,
                    ThemePreference::Dark,
                    ThemePreference::Terracotta,
                    ThemePreference::Mint,
                    ThemePreference::Lavender,
                    ThemePreference::IridescentGlass,
                    ThemePreference::IceGlass,
                    ThemePreference::System,
                ];
                let i = self.state.borrow().theme;
                if i >= themes.len() {
                    advance(18, 0);
                } else {
                    self.appearance
                        .controller
                        .change(Change::Theme(themes[i]), false)
                        .map_err(|e| e.to_string())?;
                    advance(17, 25);
                }
            }
            17 => {
                check(
                    ui.get_files_directory().as_str() == self.home
                        && ui.get_files_error().is_empty(),
                    "theme switch changed file browser",
                )?;
                let i = self.state.borrow().theme;
                if !crate::workspace_probe::capture(ui, &format!("files-theme-{i}")) {
                    return Ok(());
                }
                self.record(ui, &format!("theme-{i}"));
                if self.upload.is_some() {
                    ui.invoke_files_upload();
                    advance(26, 5);
                    return Ok(());
                }
                self.state.borrow_mut().theme += 1;
                advance(16, 0);
            }
            26 => {
                if ui.get_upload_loading() {
                    return Ok(());
                }
                check(ui.get_upload_open(), "theme picker did not open")?;
                let i = self.state.borrow().theme;
                if !crate::workspace_probe::capture(ui, &format!("upload-theme-{i}")) {
                    return Ok(());
                }
                ui.invoke_upload_cancel();
                if self
                    .upload
                    .as_ref()
                    .is_some_and(|f| f.permissions_enabled())
                {
                    self.upload.as_ref().unwrap().open_permission_theme(ui);
                    advance(27, 5);
                    return Ok(());
                }
                self.state.borrow_mut().theme += 1;
                advance(16, 0);
            }
            27 => {
                if ui.get_permission_loading() {
                    return Ok(());
                }
                check(ui.get_permission_open(), "permission theme modal missing")?;
                let i = self.state.borrow().theme;
                if !crate::workspace_probe::capture(ui, &format!("permissions-theme-{i}")) {
                    return Ok(());
                }
                ui.invoke_permission_cancel();
                self.state.borrow_mut().theme += 1;
                advance(16, 0);
            }
            18 => {
                check(
                    self.terminal.generation() == self.generation
                        && Arc::ptr_eq(&self.screen, &self.terminal.screen().unwrap()),
                    "file browsing rebuilt terminal session or screen",
                )?;
                check(
                    self.terminal.file_connection().is_some(),
                    "file browsing lost live connection",
                )?;
                check(
                    self.app.terminals().len() == 2,
                    "file browsing opened unexpected terminals",
                )?;
                self.state.borrow_mut().done = true;
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
        Ok(())
    }
}
fn parent(p: &str) -> &str {
    p.rsplit_once('/')
        .map(|(p, _)| if p.is_empty() { "/" } else { p })
        .unwrap_or("/")
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    appearance: appearance::Runtime,
    shortcuts: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let data = crate::ssh_probe::data_directory()?;
    let (app, terminal) = crate::ssh_probe::open_shell(executor, host)?;
    let other = uuid::Uuid::new_v4();
    app.restore(
        other,
        crate::local(LocalShell::Cmd, false),
        "Dormant local".into(),
        None,
    )?;
    let clipboard = Arc::new(Clipboard::default());
    let chooser = Arc::new(Chooser::default());
    let chooser_for_cleanup = chooser.clone();
    let platform = Arc::new(Desktop {
        clipboard: clipboard.clone(),
        chooser: chooser.clone(),
    });
    let mut choices = catalogue::Runtime::new(
        host,
        vec![],
        executor.handle().clone(),
        app.clone(),
        Some(platform),
    )?;
    let upload = if std::env::args().any(|a| {
        a == "--smoke-files-upload"
            || a == "--smoke-files-upload-en"
            || a == "--smoke-files-download"
            || a == "--smoke-files-download-en"
            || a == "--smoke-files-permissions"
            || a == "--smoke-files-permissions-en"
            || a == "--smoke-files-device"
            || a == "--smoke-files-device-en"
    }) {
        Some(upload::Fixture::new(
            host.clone(),
            &data,
            chooser,
            std::env::args().any(|a| {
                a == "--smoke-files-download"
                    || a == "--smoke-files-download-en"
                    || a == "--smoke-files-permissions"
                    || a == "--smoke-files-permissions-en"
                    || a == "--smoke-files-device"
                    || a == "--smoke-files-device-en"
            }),
        )?)
    } else {
        None
    };
    if let Some(f) = &upload {
        Rc::get_mut(&mut choices)
            .ok_or("fixture choices unexpectedly shared")?
            .files = files::Runtime::new(
            Arc::new(host.clone()),
            f.store(),
            f.task_store(),
            f.permission_store(),
            Arc::new(host.clone()),
            executor.handle().clone(),
        );
    }
    let devices = if std::env::args()
        .any(|a| a == "--smoke-files-device" || a == "--smoke-files-device-en")
    {
        let f = devices::Fixture::new(host.clone());
        Rc::get_mut(&mut choices)
            .ok_or("device choices shared")?
            .devices = f.controller(executor.handle().clone());
        Some(f)
    } else {
        None
    };
    let c = terminal
        .file_connection()
        .ok_or("live SSH file target missing")?;
    let probe = Probe {
        state: Default::default(),
        terminal: terminal.clone(),
        other,
        app: app.clone(),
        home: c.home,
        started: Instant::now(),
        appearance: appearance.clone(),
        screen: terminal.screen().unwrap(),
        generation: terminal.generation(),
        clipboard: clipboard.clone(),
        desktop: choices.desktop.clone(),
        upload,
        devices,
    };
    let result = crate::show_window(
        app.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            files: Some(probe.clone()),
            duration: Some(Duration::from_secs(100)),
            ..Default::default()
        },
    );
    for (_, pending) in chooser_for_cleanup.requests.lock().unwrap().iter_mut() {
        if let Some(tx) = pending.take() {
            let _ = tx.send(Ok(
                fstty_core::desktop_actions::Outcome::TransferDestination(None),
            ));
        }
    }
    clipboard.release();
    executor.block_on(choices.desktop.shutdown());
    executor.block_on(choices.history.management.shutdown());
    let window = executor.block_on(choices.window.shutdown());
    let layout = executor.block_on(choices.layout.shutdown());
    let sessions = executor.block_on(choices.sessions.shutdown());
    let prefs = executor.block_on(choices.prefs.shutdown());
    let cleanup = executor.block_on(app.shutdown());
    let mut report =
        String::from("phase\topen\tdirectory\trows\tterminal_width\tpanel_width\ttheme\n");
    report.push_str(&probe.state.borrow().records.join("\n"));
    std::fs::write(data.join("files-ui.tsv"), report)?;
    result?;
    window?;
    layout?;
    sessions?;
    prefs?;
    cleanup?;
    if let Some(e) = &probe.state.borrow().error {
        return Err(e.clone().into());
    }
    check(probe.state.borrow().done, "file UI acceptance incomplete")
        .map_err(std::io::Error::other)?;
    println!("Real approved SSH/Broker/SFTP -> NativeHost -> per-tab browse controller -> Slint file panel passed. Home/parent/path, missing path and retry, stale row rejection, dormant local isolation, reopen and resize, multi-selection, read-only menus, keyboard/composition/repeat, immutable copy and stale action guards, clipboard failure and late result isolation (fake clipboard, no system clipboard changes), eight themes; SDK screen/session/generation retained and connection closed. Read-only remote queries; compiled callbacks, not physical keyboard/IME/DPI acceptance.");
    Ok(())
}

fn rows_selected(ui: &NativeWindow, index: usize) -> bool {
    ui.get_files_rows()
        .row_data(index)
        .is_some_and(|r| r.selected)
}
fn selected(ui: &NativeWindow) -> Vec<usize> {
    ui.get_files_rows()
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.selected.then_some(i))
        .collect()
}
fn pick(ui: &NativeWindow, index: usize, ctrl: bool, shift: bool) {
    let r = ui.get_files_rows().row_data(index).unwrap();
    ui.invoke_files_select(r.path, r.token, ctrl, shift);
}
fn context(ui: &NativeWindow, index: usize) {
    let r = ui.get_files_rows().row_data(index).unwrap();
    ui.invoke_files_context(r.path, r.token, ui.get_files_panel_x() + 20., 170.);
}
fn menu_item(ui: &NativeWindow, id: i32) -> crate::WorkMenuItem {
    ui.get_file_menu_items()
        .iter()
        .find(|r| r.action == id)
        .expect("expected menu action")
}
fn action(ui: &NativeWindow, id: i32) {
    let r = menu_item(ui, id);
    ui.invoke_file_menu_action(r.action, r.token);
}
#[derive(Default)]
struct Clipboard {
    writes: Mutex<Vec<String>>,
    fail: AtomicBool,
    pause: AtomicBool,
    entered: AtomicBool,
    released: tokio::sync::Notify,
}
impl Clipboard {
    fn release(&self) {
        self.pause.store(false, Ordering::Release);
        self.released.notify_one();
    }
}
impl fstty_core::desktop_actions::Platform for Clipboard {
    fn perform(
        &self,
        request: fstty_core::desktop_actions::Request,
    ) -> fstty_core::desktop_actions::ResultFuture<'_> {
        Box::pin(async move {
            use fstty_core::{
                desktop_actions::{Outcome, Request},
                models::AppError,
            };
            let Request::CopyText(text) = request else {
                return Err(AppError::Validation(
                    "unexpected file fixture request".into(),
                ));
            };
            let wait = self.released.notified();
            if self.pause.load(Ordering::Acquire) {
                self.entered.store(true, Ordering::Release);
                wait.await;
            }
            if self.fail.load(Ordering::Acquire) {
                return Err(AppError::Internal("fixture clipboard unavailable".into()));
            }
            self.writes.lock().unwrap().push(text);
            Ok(Outcome::Copied)
        })
    }
}

fn pointer(ui: &NativeWindow, index: usize, button: slint::platform::PointerEventButton) {
    use slint::platform::WindowEvent;
    let position = slint::LogicalPosition::new(
        ui.get_files_panel_x() + 40.,
        ui.get_files_rows_origin_y() + ui.get_files_scroll_y() + index as f32 * 28. + 14.,
    );
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
}

type DestinationReply = tokio::sync::oneshot::Sender<
    Result<fstty_core::desktop_actions::Outcome, fstty_core::models::AppError>,
>;
#[derive(Default)]
struct Chooser {
    requests: Mutex<
        Vec<(
            fstty_core::desktop_actions::Request,
            Option<DestinationReply>,
        )>,
    >,
}
impl Chooser {
    fn len(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
    fn last(&self) -> fstty_core::desktop_actions::Request {
        self.requests.lock().unwrap().last().unwrap().0.clone()
    }
    fn reply(
        &self,
        result: Result<fstty_core::desktop_actions::Outcome, fstty_core::models::AppError>,
    ) -> Result<(), String> {
        self.requests
            .lock()
            .unwrap()
            .last_mut()
            .and_then(|(_, tx)| tx.take())
            .ok_or("destination reply missing")?
            .send(result)
            .map_err(|_| "destination observer closed".into())
    }
}
struct Desktop {
    clipboard: Arc<Clipboard>,
    chooser: Arc<Chooser>,
}
impl fstty_core::desktop_actions::Platform for Desktop {
    fn perform(
        &self,
        request: fstty_core::desktop_actions::Request,
    ) -> fstty_core::desktop_actions::ResultFuture<'_> {
        if matches!(
            request,
            fstty_core::desktop_actions::Request::TransferDestination { .. }
        ) {
            Box::pin(async move {
                let (tx, rx) = tokio::sync::oneshot::channel();
                self.chooser
                    .requests
                    .lock()
                    .unwrap()
                    .push((request, Some(tx)));
                rx.await.map_err(|_| {
                    fstty_core::models::AppError::Internal(
                        "fixture destination channel closed".into(),
                    )
                })?
            })
        } else {
            fstty_core::desktop_actions::Platform::perform(self.clipboard.as_ref(), request)
        }
    }
}
