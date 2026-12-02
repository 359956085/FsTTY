//! UI-thread application policy. The active panel may handle its own input;
//! every other modal owns focus before terminal or workspace actions.
use crate::NativeWindow;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Terminal,
    History,
    WorkMenu,
    ShellConfirmation,
}
pub fn blocked(ui: &NativeWindow, owner: Owner) -> bool {
    ui.get_settings_open()
        || ui.get_editor_open()
        || ui.get_group_open()
        || ui.get_context_open()
        || ui.get_light_blocking()
        || ui.get_manage_confirm() >= 0
        || (owner != Owner::ShellConfirmation && ui.get_shell_confirm_open())
        || (owner != Owner::History && ui.get_history_open())
        || (owner != Owner::WorkMenu && ui.get_work_menu_open())
}
