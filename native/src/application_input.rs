//! Application shortcut routing. SDK remains responsible for clipboard and key encoding.
use crate::{runtime::Workspace, NativeWindow, TabView};
use fstty_core::{
    font_input::Modifiers,
    shortcuts::{self, Action, Controller},
};
use std::{cell::RefCell, rc::Rc};
type Held = (String, Modifiers, Action);
#[derive(Clone)]
pub struct Ui {
    tabs: Rc<RefCell<Vec<TabView>>>,
    workspace: Workspace,
    settings: Controller,
    editor: crate::session_editor::Ui,
    held: Rc<RefCell<Option<Held>>>,
}
impl Ui {
    pub fn new(
        tabs: Rc<RefCell<Vec<TabView>>>,
        workspace: Workspace,
        settings: Controller,
        editor: crate::session_editor::Ui,
    ) -> Self {
        Self {
            tabs,
            workspace,
            settings,
            editor,
            held: Default::default(),
        }
    }
    pub fn reset(&self) {
        self.held.borrow_mut().take();
    }
    pub fn key(
        &self,
        ui: &NativeWindow,
        code: &str,
        m: Modifiers,
        repeat: bool,
        composing: bool,
        terminal_focused: bool,
    ) -> bool {
        if !repeat {
            self.reset();
        }
        let blocked = ui.get_settings_open()
            || ui.get_editor_open()
            || ui.get_group_open()
            || ui.get_context_open()
            || ui.get_work_menu_open()
            || ui.get_history_open();
        if blocked || ui.get_workspace_text_editing() || composing {
            return false;
        }
        if repeat
            && self.held.borrow().as_ref().is_some_and(|(c, mods, a)| {
                c == code && *mods == m && (*a == Action::New || terminal_focused)
            })
        {
            return true;
        }
        let settings = self.settings.status().value;
        let binding = self
            .tabs
            .borrow()
            .get(ui.get_active_tab() as usize)
            .and_then(|t| t.binding.clone());
        let selected = terminal_focused
            && Action::Copy.matches(&settings, code, m)
            && self
                .tabs
                .borrow()
                .get(ui.get_active_tab() as usize)
                .and_then(|t| t.terminal.screen())
                .is_some_and(|s| {
                    s.lock()
                        .unwrap()
                        .selection()
                        .is_some_and(|text| !text.is_empty())
                });
        let Some(action) =
            shortcuts::route(&settings, code, m, true, terminal_focused, selected, false)
        else {
            return false;
        };
        if matches!(action, Action::New | Action::Copy | Action::Paste) {
            *self.held.borrow_mut() = Some((code.into(), m, action));
            if repeat {
                return true;
            }
        }
        match action {
            Action::New => {
                let terminal = self
                    .tabs
                    .borrow()
                    .get(ui.get_active_tab() as usize)
                    .map(|t| t.terminal.clone());
                self.editor.new_from_workspace(ui, terminal);
            }
            Action::Next | Action::Previous => {
                let live = self.workspace.terminals();
                let tabs = self.tabs.borrow();
                let order = tabs
                    .iter()
                    .filter(|t| live.iter().any(|a| a.same_instance(&t.terminal)))
                    .map(|t| t.terminal.id().to_string())
                    .collect::<Vec<_>>();
                let selected = tabs
                    .get(ui.get_active_tab() as usize)
                    .map(|t| t.terminal.id().to_string());
                let active = selected
                    .and_then(|id| order.iter().position(|t| t == &id))
                    .map_or(-1, |i| i as i32);
                let next = shortcuts::adjacent(order.len(), active, action == Action::Next)
                    .map(|i| order[i].clone());
                drop(tabs);
                if let Some(id) = next {
                    ui.invoke_select_tab(id.into());
                }
            }
            Action::Copy | Action::Paste => {
                let running = self
                    .tabs
                    .borrow()
                    .get(ui.get_active_tab() as usize)
                    .is_some_and(|t| t.terminal.accepts_input());
                if action == Action::Copy || running {
                    if let Some(binding) = binding {
                        binding.borrow_mut().action(if action == Action::Copy {
                            slint_term::Shortcut::Copy
                        } else {
                            slint_term::Shortcut::Paste
                        });
                    }
                }
            }
            _ => unreachable!(),
        }
        true
    }
}
