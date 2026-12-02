//! FsTTY workspace menus. SDK emits context requests and owns all terminal encoding/selection.
use crate::{
    runtime::{Phase, TerminalHandle, Workspace},
    NativeWindow, TabView, TerminalPane, WorkMenuItem,
};
use fstty_core::workspace_actions::{self, Close};
use slint::{ComponentHandle, VecModel};
use slint_term::Shortcut;
use std::{cell::RefCell, rc::Rc};
#[derive(Clone)]
pub struct Context {
    pub terminal: TerminalHandle,
    pub generation: Option<u64>,
    pub epoch: u64,
    pub x: f32,
    pub y: f32,
}
pub type Queue = Rc<RefCell<Option<Context>>>;
#[derive(Clone)]
struct Target {
    terminal: TerminalHandle,
    generation: Option<u64>,
    epoch: Option<u64>,
    content: bool,
    selection_present: bool,
}
#[derive(Default)]
struct State {
    target: Option<Target>,
    token: u64,
    items: Vec<(i32, String, bool)>,
    held_tab_key: Option<String>,
}
#[derive(Clone)]
pub struct Ui {
    app: Workspace,
    tabs: Rc<RefCell<Vec<TabView>>>,
    models: Rc<VecModel<TerminalPane>>,
    queue: Queue,
    state: Rc<RefCell<State>>,
}
impl Ui {
    pub fn new(
        ui: &NativeWindow,
        app: Workspace,
        tabs: Rc<RefCell<Vec<TabView>>>,
        models: Rc<VecModel<TerminalPane>>,
        queue: Queue,
    ) -> Self {
        let this = Self {
            app,
            tabs,
            models,
            queue,
            state: Default::default(),
        };
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_tab_context(move |id, x, y| {
            if let Some(ui) = weak.upgrade() {
                next.open(&ui, &id, false, x, y, None);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_work_menu_action(move |a, token| {
            if let Some(ui) = weak.upgrade() {
                next.action(&ui, a, &token);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_work_menu_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                next.cancel(&ui, true);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_work_menu_move(move |direction| {
            if let Some(ui) = weak.upgrade() {
                next.navigate(&ui, direction);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_select_tab(move |id| {
            if let Some(ui) = weak.upgrade() {
                if let Some(index) = next
                    .tabs
                    .borrow()
                    .iter()
                    .position(|t| t.terminal.id().to_string() == id.as_str())
                {
                    ui.set_active_tab(index as i32);
                    ui.invoke_focus_terminal();
                }
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_close_tab(move |id| {
            if let Some(ui) = weak.upgrade() {
                next.close(&ui, &id, Close::Current);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_tab_navigate(move |id, direction| {
            if let Some(ui) = weak.upgrade() {
                next.navigate_tab(&ui, &id, direction);
            }
        });
        this
    }
    fn blocked(ui: &NativeWindow) -> bool {
        crate::input_state::blocked(ui, crate::input_state::Owner::WorkMenu)
    }
    fn resolve(&self, t: &Target) -> Option<Rc<RefCell<slint_term::TerminalBinding>>> {
        if !self
            .app
            .terminals()
            .iter()
            .any(|a| a.same_instance(&t.terminal))
        {
            return None;
        }
        let tabs = self.tabs.borrow();
        let tab = tabs
            .iter()
            .find(|tab| tab.terminal.same_instance(&t.terminal))?;
        if t.terminal.generation() != t.generation {
            return None;
        }
        if t.content {
            if Some(t.terminal.screen()?.lock().unwrap().view_epoch()) != t.epoch {
                return None;
            }
            let binding = tab.binding.clone()?;
            if Some(binding.borrow().view_epoch()) != t.epoch {
                return None;
            }
            Some(binding)
        } else {
            tab.binding.clone()
        }
    }
    fn valid(&self, ui: &NativeWindow, t: &Target) -> bool {
        if !self
            .app
            .terminals()
            .iter()
            .any(|a| a.same_instance(&t.terminal))
        {
            return false;
        }
        if !t.content {
            return self
                .tabs
                .borrow()
                .iter()
                .any(|tab| tab.terminal.same_instance(&t.terminal));
        }
        self.tabs
            .borrow()
            .get(ui.get_active_tab() as usize)
            .is_some_and(|tab| tab.terminal.same_instance(&t.terminal))
            && if t.generation.is_none() {
                t.terminal.generation().is_none() && t.epoch.is_none()
            } else {
                self.resolve(t).is_some()
            }
    }
    fn open(
        &self,
        ui: &NativeWindow,
        id: &str,
        content: bool,
        x: f32,
        y: f32,
        expected: Option<&Context>,
    ) {
        if Self::blocked(ui) || ui.get_work_menu_open() {
            return;
        }
        let target = {
            let tabs = self.tabs.borrow();
            let Some(tab) = tabs.iter().find(|t| t.terminal.id().to_string() == id) else {
                return;
            };
            Target {
                terminal: tab.terminal.clone(),
                generation: tab.terminal.generation(),
                epoch: tab.binding.as_ref().map(|b| b.borrow().view_epoch()),
                content,
                selection_present: content
                    && tab.terminal.screen().is_some_and(|s| {
                        s.lock().unwrap().selection().is_some_and(|s| !s.is_empty())
                    }),
            }
        };
        if let Some(e) = expected {
            if !target.terminal.same_instance(&e.terminal)
                || target.generation != e.generation
                || target.epoch != Some(e.epoch)
            {
                return;
            }
        }
        if !self.valid(ui, &target) {
            return;
        }
        if content && target.generation.is_some() && self.resolve(&target).is_none() {
            return;
        }
        for tab in self.tabs.borrow().iter() {
            if let Some(b) = &tab.binding {
                b.borrow_mut().focus(false);
            }
        }
        {
            let mut state = self.state.borrow_mut();
            state.token = state.token.wrapping_add(1);
            state.target = Some(target);
            state.items.clear();
        }
        ui.set_work_menu_x(x);
        ui.set_work_menu_y(y);
        ui.set_work_menu_open(true);
        ui.set_work_menu_active(0);
        self.refresh(ui);
        ui.invoke_focus_work_menu();
    }
    fn items(&self, ui: &NativeWindow, t: &Target) -> Vec<(i32, String, bool)> {
        let en = ui.get_settings_english();
        let item = |a, zh: &str, en_text: &str, enabled| {
            (a, if en { en_text } else { zh }.into(), enabled)
        };
        if !t.content {
            return vec![
                item(0, "关闭当前标签", "Close current tab", true),
                item(
                    1,
                    "关闭其他标签",
                    "Close other tabs",
                    self.app.terminals().len() > 1,
                ),
                item(2, "关闭全部标签", "Close all tabs", true),
            ];
        }
        let has_screen = t.terminal.screen().is_some();
        // Pointer selection is frozen while the menu owns input. Avoid copying full history every frame.
        let selected = t.selection_present;
        let running = t.terminal.accepts_input();
        let phase = t.terminal.snapshot().phase;
        let restart = !matches!(phase, Phase::Opening | Phase::Running) && !t.terminal.restarting();
        let local = t.terminal.is_local();
        vec![
            item(10, "复制", "Copy", selected),
            item(11, "粘贴", "Paste", running),
            item(12, "全选", "Select all", has_screen),
            item(13, "清屏", "Clear terminal", has_screen),
            item(
                14,
                if local { "重启" } else { "重新连接" },
                if local { "Restart" } else { "Reconnect" },
                restart,
            ),
            item(
                15,
                if local { "停止" } else { "断开连接" },
                if local { "Stop" } else { "Disconnect" },
                running,
            ),
        ]
    }
    fn refresh(&self, ui: &NativeWindow) {
        let target = self.state.borrow().target.clone();
        let Some(t) = target else {
            return;
        };
        let items = self.items(ui, &t);
        let mut state = self.state.borrow_mut();
        if state.items == items {
            return;
        }
        state.items = items.clone();
        ui.set_work_menu_items(
            Rc::new(VecModel::from(
                items
                    .iter()
                    .map(|(action, label, enabled)| WorkMenuItem {
                        action: *action,
                        label: label.clone().into(),
                        enabled: *enabled,
                        token: state.token.to_string().into(),
                    })
                    .collect::<Vec<_>>(),
            ))
            .into(),
        );
        let active = ui.get_work_menu_active() as usize;
        if items.get(active).is_none_or(|i| !i.2) {
            ui.set_work_menu_active(items.iter().position(|i| i.2).unwrap_or(0) as i32);
        }
    }
    pub fn empty_content(&self, ui: &NativeWindow, id: &str, x: f32, y: f32) {
        let terminal = self
            .tabs
            .borrow()
            .iter()
            .find(|t| t.terminal.id().to_string() == id)
            .map(|t| t.terminal.clone());
        if terminal.is_some_and(|t| t.generation().is_none()) {
            self.open(ui, id, true, x, y, None);
        }
    }
    pub fn sync(&self, ui: &NativeWindow) {
        let request = self.queue.borrow_mut().take();
        if let Some(e) = request {
            self.open(
                ui,
                &e.terminal.id().to_string(),
                true,
                ui.get_terminal_origin_x() + e.x,
                ui.get_terminal_origin_y() + e.y,
                Some(&e),
            );
        }
        if ui.get_work_menu_open() {
            let t = self.state.borrow().target.clone();
            if Self::blocked(ui) || t.as_ref().is_none_or(|t| !self.valid(ui, t)) {
                let blocked = Self::blocked(ui);
                self.cancel(ui, false);
                if !blocked {
                    self.focus_survivor(ui);
                }
            } else {
                self.refresh(ui);
            }
        }
    }
    pub fn cancel(&self, ui: &NativeWindow, restore: bool) {
        ui.set_work_menu_open(false);
        let target = self.state.borrow_mut().target.take();
        self.state.borrow_mut().items.clear();
        if !restore || Self::blocked(ui) {
            return;
        }
        if let Some(t) = target {
            if self.valid(ui, &t) {
                if t.content {
                    ui.invoke_focus_terminal();
                } else {
                    ui.invoke_focus_tab(t.terminal.id().to_string().into());
                }
                return;
            }
        }
        self.focus_survivor(ui);
    }
    fn focus_survivor(&self, ui: &NativeWindow) {
        let live = self.app.terminals();
        let tabs = self.tabs.borrow();
        let active = ui.get_active_tab() as usize;
        let found = tabs
            .get(active)
            .filter(|t| live.iter().any(|a| a.same_instance(&t.terminal)))
            .map(|t| (active, t.terminal.id().to_string()))
            .or_else(|| {
                tabs.iter()
                    .enumerate()
                    .find(|(_, t)| live.iter().any(|a| a.same_instance(&t.terminal)))
                    .map(|(i, t)| (i, t.terminal.id().to_string()))
            });
        drop(tabs);
        if let Some((index, id)) = found {
            ui.set_active_tab(index as i32);
            ui.invoke_focus_tab(id.into());
        } else {
            ui.invoke_focus_new_terminal();
        }
    }
    pub fn close(&self, ui: &NativeWindow, anchor: &str, mode: Close) {
        self.close_checked(ui, anchor, mode, None);
    }
    fn close_checked(
        &self,
        ui: &NativeWindow,
        anchor: &str,
        mode: Close,
        expected: Option<&TerminalHandle>,
    ) {
        let order = self
            .tabs
            .borrow()
            .iter()
            .map(|t| t.terminal.id().to_string())
            .collect::<Vec<_>>();
        let selected = order
            .get(ui.get_active_tab() as usize)
            .cloned()
            .unwrap_or_default();
        let Some(ids) = workspace_actions::targets(&order, anchor, mode) else {
            return;
        };
        let next = workspace_actions::selection_after_close(&order, &selected, &ids);
        let parsed = ids
            .iter()
            .filter_map(|s| uuid::Uuid::parse_str(s).ok())
            .collect::<Vec<_>>();
        if let Some(old) = expected {
            if !self.app.close_if_current(old, &parsed) {
                self.cancel(ui, false);
                self.focus_survivor(ui);
                return;
            }
        } else {
            self.app.close_tabs(&parsed);
        }
        {
            let mut tabs = self.tabs.borrow_mut();
            for index in (0..tabs.len()).rev() {
                if ids.contains(&tabs[index].terminal.id().to_string()) {
                    tabs.remove(index);
                    self.models.remove(index);
                }
            }
            let index = next
                .and_then(|id| tabs.iter().position(|t| t.terminal.id().to_string() == id))
                .map_or(-1, |i| i as i32);
            ui.set_active_tab(index);
        }
        self.cancel(ui, false);
        self.focus_survivor(ui);
    }
    pub fn action(&self, ui: &NativeWindow, action: i32, token: &str) {
        // A modal can appear after the menu was rendered, before this callback arrives.
        if Self::blocked(ui) {
            self.cancel(ui, false);
            return;
        }
        let state = self.state.borrow();
        if !ui.get_work_menu_open() || state.token.to_string() != token {
            return;
        }
        let target = state.target.clone();
        drop(state);
        let Some(t) = target else {
            return;
        };
        if !self.valid(ui, &t)
            || !self
                .items(ui, &t)
                .iter()
                .any(|(a, _, enabled)| *a == action && *enabled)
        {
            return;
        }
        if !t.content {
            let mode = match action {
                0 => Close::Current,
                1 => Close::Others,
                2 => Close::All,
                _ => return,
            };
            self.close_checked(ui, &t.terminal.id().to_string(), mode, Some(&t.terminal));
            return;
        }
        t.terminal.report_issue(None);
        match action {
            10..=13 => {
                if let Some(b) = self.resolve(&t) {
                    b.borrow_mut().action(match action {
                        10 => Shortcut::Copy,
                        11 => Shortcut::Paste,
                        12 => Shortcut::SelectAll,
                        _ => Shortcut::Clear,
                    });
                }
            }
            14 => {
                if let Err(e) = self.app.reconnect(t.terminal.id()) {
                    t.terminal.report_issue(Some(e.to_string()));
                }
            }
            15 => t.terminal.request_close(),
            _ => return,
        }
        if action == 14 {
            self.cancel(ui, false);
            ui.invoke_focus_terminal();
        } else {
            self.cancel(ui, true);
        }
    }
    pub fn navigate(&self, ui: &NativeWindow, direction: i32) {
        let state = self.state.borrow();
        let enabled = state
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.2)
            .map(|(i, _)| i as i32)
            .collect::<Vec<_>>();
        if enabled.is_empty() {
            return;
        }
        let at = enabled
            .iter()
            .position(|i| *i == ui.get_work_menu_active())
            .unwrap_or(0);
        let next = match direction {
            -2 => 0,
            2 => enabled.len() - 1,
            -1 => (at + enabled.len() - 1) % enabled.len(),
            _ => (at + 1) % enabled.len(),
        };
        ui.set_work_menu_active(enabled[next]);
    }
    pub fn navigate_tab(&self, ui: &NativeWindow, id: &str, direction: i32) {
        let ids = self
            .tabs
            .borrow()
            .iter()
            .map(|t| t.terminal.id().to_string())
            .collect::<Vec<_>>();
        let Some(at) = ids.iter().position(|s| s == id) else {
            return;
        };
        let next = match direction {
            -2 => 0,
            2 => ids.len() - 1,
            -1 => at.saturating_sub(1),
            _ => (at + 1).min(ids.len() - 1),
        };
        ui.set_active_tab(next as i32);
        ui.invoke_focus_tab(ids[next].clone().into());
    }
    pub fn key(
        &self,
        ui: &NativeWindow,
        code: &str,
        modifiers: fstty_core::font_input::Modifiers,
        repeat: bool,
        composing: bool,
    ) -> bool {
        if Self::blocked(ui) {
            self.state.borrow_mut().held_tab_key = None;
            self.cancel(ui, false);
            return false;
        }
        {
            let mut state = self.state.borrow_mut();
            if repeat && state.held_tab_key.as_deref() == Some(code) {
                return true;
            }
            if !repeat {
                state.held_tab_key = None;
            }
        }
        if !Self::blocked(ui)
            && !ui.get_work_menu_open()
            && !ui.get_tab_focus_key().is_empty()
            && !modifiers.meta
            && !modifiers.ctrl
            && !modifiers.alt
        {
            let id = ui.get_tab_focus_key().to_string();
            let exists = self
                .tabs
                .borrow()
                .iter()
                .any(|t| t.terminal.id().to_string() == id);
            if exists && matches!(code, "Enter" | "NumpadEnter" | "Space") {
                if !repeat && !composing {
                    self.state.borrow_mut().held_tab_key = Some(code.into());
                    let index = self
                        .tabs
                        .borrow()
                        .iter()
                        .position(|t| t.terminal.id().to_string() == id);
                    if let Some(index) = index {
                        ui.set_active_tab(index as i32);
                        ui.invoke_focus_terminal();
                    }
                }
                return true;
            }
            if exists && matches!(code, "ArrowLeft" | "ArrowRight" | "Home" | "End") {
                if !composing {
                    self.navigate_tab(
                        ui,
                        &id,
                        match code {
                            "ArrowLeft" => -1,
                            "ArrowRight" => 1,
                            "Home" => -2,
                            _ => 2,
                        },
                    );
                }
                return true;
            }
        }
        if ui.get_work_menu_open() {
            let handled = matches!(
                code,
                "Escape"
                    | "ArrowUp"
                    | "ArrowDown"
                    | "Home"
                    | "End"
                    | "Tab"
                    | "Enter"
                    | "NumpadEnter"
                    | "Space"
            );
            if !handled {
                return true;
            }
            if composing {
                return true;
            }
            match code {
                "Escape" if !repeat => {
                    self.state.borrow_mut().held_tab_key = Some(code.into());
                    self.cancel(ui, true)
                }
                "ArrowUp" => self.navigate(ui, -1),
                "ArrowDown" => self.navigate(ui, 1),
                "Home" => self.navigate(ui, -2),
                "End" => self.navigate(ui, 2),
                "Tab" => self.navigate(ui, if modifiers.shift { -1 } else { 1 }),
                "Enter" | "NumpadEnter" | "Space" if !repeat => {
                    let s = self.state.borrow();
                    let action = s.items.get(ui.get_work_menu_active() as usize).map(|i| i.0);
                    let token = s.token.to_string();
                    drop(s);
                    if let Some(a) = action {
                        self.state.borrow_mut().held_tab_key = Some(code.into());
                        self.action(ui, a, &token);
                    }
                }
                _ => {}
            }
            return true;
        }
        if (code == "ContextMenu" || code == "Menu" || (code == "F10" && modifiers.shift))
            && !repeat
            && !composing
            && !Self::blocked(ui)
            && ui.get_tab_focus_key().is_empty()
            && !ui.get_workspace_controls_focused()
            && !modifiers.ctrl
            && !modifiers.alt
            && !modifiers.meta
        {
            let index = ui.get_active_tab();
            let binding = self
                .tabs
                .borrow()
                .get(index as usize)
                .and_then(|t| t.binding.clone());
            if let Some(b) = binding {
                if b.borrow().is_focused() {
                    let tab = self.tabs.borrow()[index as usize].terminal.clone();
                    let epoch = b.borrow().view_epoch();
                    let (x, y) = b.borrow().cursor_position();
                    let (w, h) = b.borrow().cell_size();
                    let e = Context {
                        terminal: tab.clone(),
                        generation: tab.generation(),
                        epoch,
                        x: x as f32 * w,
                        y: (y as f32 + 1.) * h,
                    };
                    self.open(
                        ui,
                        &tab.id().to_string(),
                        true,
                        ui.get_terminal_origin_x() + e.x,
                        ui.get_terminal_origin_y() + e.y,
                        Some(&e),
                    );
                    return true;
                }
            }
        }
        if (code == "ContextMenu" || code == "Menu" || (code == "F10" && modifiers.shift))
            && !repeat
            && !composing
            && !Self::blocked(ui)
            && !ui.get_workspace_controls_focused()
            && ui.get_terminal_scope_focused()
            && !modifiers.ctrl
            && !modifiers.alt
            && !modifiers.meta
        {
            let id = self
                .tabs
                .borrow()
                .get(ui.get_active_tab() as usize)
                .map(|t| t.terminal.id().to_string());
            if let Some(id) = id {
                self.empty_content(
                    ui,
                    &id,
                    ui.get_terminal_origin_x() + 8.,
                    ui.get_terminal_origin_y() + 8.,
                );
                return ui.get_work_menu_open();
            }
        }
        false
    }
}
