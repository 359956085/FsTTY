//! UI-thread application policy. The active panel may handle its own input;
//! every other modal owns focus before terminal or workspace actions.
use crate::NativeWindow;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Terminal,
    History,
    WorkMenu,
    ShellConfirmation,
    Files,
    FileMenu,
    Upload,
    Permissions,
    FileEdit,
}
pub fn blocked(ui: &NativeWindow, owner: Owner) -> bool {
    (owner != Owner::FileEdit && ui.get_file_edit_open())
        || (owner != Owner::Permissions && ui.get_permission_open())
        || (owner != Owner::Upload && ui.get_upload_open())
        || (ui.get_policy_open()
            || (ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing()))
        || ui.get_about_history_open()
        || ui.get_credentials_open()
        || ui.get_settings_open()
        || ui.get_editor_open()
        || ui.get_group_open()
        || ui.get_context_open()
        || ui.get_light_blocking()
        || ui.get_manage_confirm() >= 0
        || (owner != Owner::ShellConfirmation && ui.get_shell_confirm_open())
        || (owner != Owner::History && ui.get_history_open())
        || (owner != Owner::FileMenu && ui.get_file_menu_open())
        || (owner != Owner::WorkMenu && ui.get_work_menu_open())
}
