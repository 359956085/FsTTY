//! Saved application actions; no UI framework or terminal protocol encoding.
use crate::{
    font_input::Modifiers,
    models::{AppError, ShortcutBinding, ShortcutSettings},
    settings_service::validate_shortcut_settings,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Action {
    Increase = 0,
    Decrease = 1,
    Copy = 2,
    Paste = 3,
    History = 4,
    Search = 5,
    New = 6,
    Next = 7,
    Previous = 8,
}
impl Action {
    pub const ALL: [Self; 9] = [
        Self::Copy,
        Self::Paste,
        Self::History,
        Self::Search,
        Self::New,
        Self::Next,
        Self::Previous,
        Self::Increase,
        Self::Decrease,
    ];
    pub fn from_index(index: i32) -> Result<Self, AppError> {
        Self::ALL
            .into_iter()
            .find(|a| a.index() == index)
            .ok_or_else(|| AppError::Validation("未知快捷键".into()))
    }
    pub fn index(self) -> i32 {
        self as i32
    }
    pub fn font(self) -> bool {
        matches!(self, Self::Increase | Self::Decrease)
    }
    pub fn clearable(self) -> bool {
        self.font() || matches!(self, Self::New | Self::Next | Self::Previous)
    }
    pub fn binding(self, s: &ShortcutSettings) -> Option<ShortcutBinding> {
        match self {
            Self::Increase => s.terminal_font_increase.clone(),
            Self::Decrease => s.terminal_font_decrease.clone(),
            Self::Copy => Some(s.terminal_copy.clone()),
            Self::Paste => Some(s.terminal_paste.clone()),
            Self::History => Some(s.command_history.clone()),
            Self::Search => Some(s.command_history_search.clone()),
            Self::New => s.new_session.clone(),
            Self::Next => s.next_tab.clone(),
            Self::Previous => s.previous_tab.clone(),
        }
    }
    pub fn edit(
        self,
        s: &ShortcutSettings,
        b: Option<ShortcutBinding>,
    ) -> Result<ShortcutSettings, AppError> {
        if b.is_none() && !self.clearable() {
            return Err(AppError::Validation("此快捷键不能清除".into()));
        }
        let mut n = s.clone();
        match self {
            Self::Increase => n.terminal_font_increase = b,
            Self::Decrease => n.terminal_font_decrease = b,
            Self::New => n.new_session = b,
            Self::Next => n.next_tab = b,
            Self::Previous => n.previous_tab = b,
            Self::Copy => n.terminal_copy = b.unwrap(),
            Self::Paste => n.terminal_paste = b.unwrap(),
            Self::History => n.command_history = b.unwrap(),
            Self::Search => n.command_history_search = b.unwrap(),
        }
        validate_shortcut_settings(&n)?;
        Ok(n)
    }
    pub fn reset(self, s: &ShortcutSettings) -> Result<ShortcutSettings, AppError> {
        self.edit(s, self.binding(&ShortcutSettings::default()))
    }
    pub fn matches(self, s: &ShortcutSettings, code: &str, m: Modifiers) -> bool {
        !m.meta
            && self.binding(s).is_some_and(|b| {
                b.code == code && b.ctrl == m.ctrl && b.alt == m.alt && b.shift == m.shift
            })
    }
    pub fn label(self, en: bool) -> &'static str {
        match (self, en) {
            (Self::Increase, false) => "终端字体放大",
            (Self::Increase, true) => "Increase terminal font size",
            (Self::Decrease, false) => "终端字体缩小",
            (Self::Decrease, true) => "Decrease terminal font size",
            (Self::Copy, false) => "终端复制",
            (Self::Copy, true) => "Copy in terminal",
            (Self::Paste, false) => "终端粘贴",
            (Self::Paste, true) => "Paste in terminal",
            (Self::History, false) => "终端命令历史列表",
            (Self::History, true) => "Command history",
            (Self::Search, false) => "终端命令历史搜索",
            (Self::Search, true) => "Search command history",
            (Self::New, false) => "新建终端",
            (Self::New, true) => "New terminal",
            (Self::Next, false) => "下一个标签",
            (Self::Next, true) => "Next tab",
            (Self::Previous, false) => "上一个标签",
            (Self::Previous, true) => "Previous tab",
        }
    }
}
impl From<super::FontAction> for Action {
    fn from(f: super::FontAction) -> Self {
        match f {
            super::FontAction::Increase => Self::Increase,
            super::FontAction::Decrease => Self::Decrease,
        }
    }
}
pub fn reset_all() -> ShortcutSettings {
    ShortcutSettings::default()
}
/// Workspace actions are global except in editable controls/popups. Clipboard actions need terminal focus.
pub fn route(
    s: &ShortcutSettings,
    code: &str,
    m: Modifiers,
    workspace: bool,
    terminal: bool,
    selection: bool,
    composing: bool,
) -> Option<Action> {
    if composing {
        return None;
    }
    [
        Action::New,
        Action::Next,
        Action::Previous,
        Action::Copy,
        Action::Paste,
    ]
    .into_iter()
    .find(|a| {
        a.matches(s, code, m)
            && match a {
                Action::Copy => terminal && selection,
                Action::Paste => terminal,
                _ => workspace,
            }
    })
}
pub fn adjacent(count: usize, active: i32, next: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let index = usize::try_from(active)
        .ok()
        .filter(|i| *i < count)
        .unwrap_or(0);
    Some(if next {
        (index + 1) % count
    } else {
        (index + count - 1) % count
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_actions_edit_reset_and_clear_rules_keep_other_fields() {
        let original = ShortcutSettings::default();
        for action in Action::ALL {
            let b = ShortcutBinding {
                code: "KeyQ".into(),
                ctrl: true,
                alt: true,
                shift: true,
            };
            let n = action.edit(&original, Some(b.clone())).unwrap();
            assert_eq!(action.binding(&n), Some(b));
            assert_eq!(action.reset(&n).unwrap(), original);
            assert_eq!(action.edit(&original, None).is_ok(), action.clearable());
            assert!(
                action
                    .edit(&original, Some(original.terminal_copy.clone()))
                    .is_err()
                    || action == Action::Copy
            );
        }
        assert!(Action::from_index(9).is_err());
    }
    #[test]
    fn routing_respects_saved_bindings_selection_focus_and_ime() {
        let mut s = ShortcutSettings::default();
        let m = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(route(&s, "KeyC", m, true, true, false, false), None);
        assert_eq!(
            route(&s, "KeyC", m, true, true, true, false),
            Some(Action::Copy)
        );
        assert_eq!(route(&s, "KeyV", m, true, false, true, false), None);
        assert_eq!(
            route(&s, "Tab", m, true, false, false, false),
            Some(Action::Next)
        );
        assert_eq!(route(&s, "Tab", m, false, false, false, false), None);
        assert_eq!(route(&s, "Tab", m, true, true, false, true), None);
        s.next_tab = None;
        assert_eq!(route(&s, "Tab", m, true, true, false, false), None);
        s.terminal_copy.code = "KeyJ".into();
        assert_eq!(route(&s, "KeyC", m, true, true, true, false), None);
    }
    #[test]
    fn tab_cycle_handles_empty_single_missing_active_and_wrap() {
        assert_eq!(adjacent(0, 0, true), None);
        assert_eq!(adjacent(1, -1, false), Some(0));
        assert_eq!(adjacent(3, 2, true), Some(0));
        assert_eq!(adjacent(3, 0, false), Some(2));
        assert_eq!(adjacent(3, 99, true), Some(1));
    }
}
