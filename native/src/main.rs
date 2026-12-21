#![cfg_attr(windows, windows_subsystem = "windows")]
mod about;
mod about_probe;
mod agent_setup;
mod agent_setup_probe;
mod appearance;
mod application_input;
mod application_probe;
#[cfg(feature = "sdk-next")]
mod budget_probe;
mod catalogue;
mod catalogue_probe;
mod credentials;
mod credentials_probe;
mod devices;
mod editor_probe;
mod file_navigation_probe;
mod files;
#[cfg(feature = "sdk-next")]
mod files_probe;
mod form_probe;
mod general_settings;
mod group_probe;
mod history;
mod history_management;
mod history_probe;
mod host;
#[cfg(feature = "sdk-next")]
mod input_probe;
mod input_state;
mod installation;
mod lifecycle;
mod lifecycle_probe;
mod management_probe;
#[cfg(feature = "sdk-next")]
mod manual_shell_probe;
mod mcp_permissions;
mod mcp_permissions_probe;
mod mcp_transport;
mod mcp_transport_probe;
mod menu_probe;
mod pane_model;
mod policy_editor;
mod policy_editor_probe;
mod preferences;
mod remote_shell;
mod runtime;
mod session_editor;
mod session_identity;
mod settings_probe;
mod shell_integration;
#[cfg(feature = "sdk-next")]
mod shell_probe;
#[cfg(feature = "sdk-next")]
mod soak_probe;
#[cfg(feature = "sdk-next")]
mod ssh_light_probe;
#[cfg(feature = "sdk-next")]
mod ssh_probe;
mod startup;
mod startup_probe;
mod tab_strip_probe;
mod updates;
mod window_preferences;
mod workspace_menu;
mod workspace_probe;
mod workspace_state;

use fstty_backend::native::{LocalSession, LocalShell, NativeHost};
use runtime::{Open, Phase, TerminalHandle, TerminalInput, ViewEvent, Workspace};
use slint::language::{KeyboardModifiers, PointerEventButton as PB, PointerEventKind as PK};
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel};
use slint_term::core::{Button, Modifiers, MouseAction, TerminalSize};
#[cfg(not(feature = "sdk-next"))]
use slint_term::install_window_input;
#[cfg(feature = "sdk-next")]
use slint_term::{install_window_input_with_host, HostInputEvent, InputDisposition};
use slint_term::{position_ime, Action, TerminalBinding};
use std::cell::Cell;
use std::{cell::RefCell, io, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

slint::include_modules!();
fn window_owner(ui: &NativeWindow) -> usize {
    #[cfg(windows)]
    {
        use slint::winit_030::{
            winit::raw_window_handle::{HasWindowHandle, RawWindowHandle},
            WinitWindowAccessor,
        };
        ui.window()
            .with_winit_window(|w| {
                w.window_handle().ok().and_then(|h| match h.as_raw() {
                    RawWindowHandle::Win32(h) => Some(h.hwnd.get() as usize),
                    _ => None,
                })
            })
            .flatten()
            .unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        let _ = ui;
        0
    }
}
type KeyHandler =
    Rc<dyn Fn(&NativeWindow, &str, fstty_core::font_input::Modifiers, bool, bool) -> bool>;

struct TabView {
    terminal: TerminalHandle,
    binding: Option<Rc<RefCell<TerminalBinding>>>,
    events: tokio::sync::broadcast::Receiver<ViewEvent>,
}
impl TabView {
    fn new(terminal: TerminalHandle) -> Self {
        Self {
            events: terminal.subscribe_view(),
            terminal,
            binding: None,
        }
    }
}
impl Drop for TabView {
    fn drop(&mut self) {
        if let Some(binding) = &self.binding {
            binding.borrow_mut().set_attached(false);
        }
    }
}
#[derive(Clone)]
struct AppearanceProbe {
    displayed: tokio::sync::watch::Sender<Option<fstty_core::appearance::Appearance>>,
    done: Arc<std::sync::atomic::AtomicBool>,
}
fn terminal_input_blocked(ui: &NativeWindow) -> bool {
    input_state::blocked(ui, input_state::Owner::Terminal)
}
fn surface_input_allowed(ui: &NativeWindow, index: i32) -> bool {
    index >= 0 && index == ui.get_active_tab() && !terminal_input_blocked(ui)
}
#[derive(Clone)]
struct ViewFactory {
    appearance: appearance::Runtime,
    menu_queue: workspace_menu::Queue,
    window_active: Rc<Cell<bool>>,
}
impl ViewFactory {
    fn ensure(&self, tab: &mut TabView, ui: &NativeWindow) -> bool {
        if tab.binding.is_some() {
            return false;
        }
        let Some(screen) = tab.terminal.screen() else {
            return false;
        };
        let terminal = tab.terminal.clone();
        let weak = ui.as_weak();
        let context_requests = self.menu_queue.clone();
        let binding = Rc::new(RefCell::new(TerminalBinding::attach(
            screen,
            move |action| {
                let result = match action {
                    Action::Write(bytes) => terminal.try_input(TerminalInput::Write(bytes)),
                    Action::Resize(size) => terminal.try_input(TerminalInput::Resize(size)),
                    Action::ContextMenu(x, y) => {
                        if let Some(screen) = terminal.screen() {
                            let epoch = screen.lock().unwrap().view_epoch();
                            *context_requests.borrow_mut() = Some(workspace_menu::Context {
                                terminal: terminal.clone(),
                                generation: terminal.generation(),
                                epoch,
                                x,
                                y,
                            });
                        }
                        Ok(())
                    }
                    Action::Error(error) => Err(io::Error::other(error)),
                    _ => Ok(()),
                };
                if let Err(error) = result {
                    terminal.report_issue(Some(error.to_string()));
                    if let Some(ui) = weak.upgrade() {
                        ui.set_status(error.to_string().into());
                    }
                }
            },
        )));

        binding.borrow_mut().wheel_shortcuts.clear();
        #[cfg(feature = "sdk-next")]
        binding.borrow_mut().shortcuts.retain(|(_, _, a)| {
            !matches!(
                a,
                slint_term::Shortcut::History
                    | slint_term::Shortcut::HistorySearch
                    | slint_term::Shortcut::Copy
                    | slint_term::Shortcut::Paste
            )
        });
        #[cfg(feature = "sdk-next")]
        binding.borrow_mut().window_focus(self.window_active.get());
        {
            let value = self.appearance.controller.status().value;
            let mut view = binding.borrow_mut();
            view.set_font(self.appearance.font_family(value.font), value.size as f32);
            view.set_theme(appearance::terminal(value, self.appearance.system_dark()));
            view.focus(!ui.get_workspace_controls_focused());
            view.fit(
                ui.get_terminal_width(),
                ui.get_terminal_height(),
                ui.window().scale_factor(),
            );
        }
        tab.binding = Some(binding);

        true
    }
    // Resolve on the UI input path too: a newly selected or detached view must
    // not wait for the next presentation tick before accepting its first input.
    fn active(
        &self,
        ui: &NativeWindow,
        tabs: &Rc<RefCell<Vec<TabView>>>,
        require_focus: bool,
    ) -> Option<Rc<RefCell<TerminalBinding>>> {
        if terminal_input_blocked(ui) || (require_focus && ui.get_workspace_controls_focused()) {
            return None;
        }
        let mut tabs = tabs.borrow_mut();
        let tab = tabs.get_mut(ui.get_active_tab() as usize)?;
        self.ensure(tab, ui);
        let binding = tab.binding.clone()?;
        {
            let mut view = binding.borrow_mut();
            view.set_attached(true);
            if require_focus
                && (self.window_active.get() || cfg!(not(feature = "sdk-next")))
                && !view.is_focused()
            {
                #[cfg(feature = "sdk-next")]
                view.window_focus(self.window_active.get());
                view.focus(true);
                view.fit(
                    ui.get_terminal_width(),
                    ui.get_terminal_height(),
                    ui.window().scale_factor(),
                );
            } else if !require_focus {
                view.fit(
                    ui.get_terminal_width(),
                    ui.get_terminal_height(),
                    ui.window().scale_factor(),
                );
            }
        }
        Some(binding)
    }
}
fn modifiers(m: KeyboardModifiers) -> Modifiers {
    Modifiers {
        ctrl: m.control,
        shift: m.shift,
        alt: m.alt,
    }
}
fn local(shell: LocalShell, elevated: bool) -> Open {
    Open::Quick(LocalSession {
        id: uuid::Uuid::new_v4().to_string(),
        name: format!("{shell:?}"),
        group: String::new(),
        tags: vec![],
        shell,
        starting_directory: String::new(),
        run_as_admin: elevated,
    })
}
fn append_tab(
    terminal: TerminalHandle,
    tabs: &Rc<RefCell<Vec<TabView>>>,
    models: &Rc<VecModel<TerminalPane>>,
    ui: &NativeWindow,
) {
    models.push(TerminalPane {
        key: terminal.id().to_string().into(),
        title: terminal.snapshot().title.into(),
        ..session_identity::pane(&terminal, &terminal.snapshot(), ui.get_settings_english())
    });
    tabs.borrow_mut().push(TabView::new(terminal));
    ui.set_active_tab(tabs.borrow().len() as i32 - 1);
}

#[derive(Default)]
struct WindowChecks {
    #[cfg(feature = "sdk-next")]
    manual_shell: Option<manual_shell_probe::Probe>,
    #[cfg(feature = "sdk-next")]
    budget: Option<budget_probe::Probe>,
    #[cfg(feature = "sdk-next")]
    soak: Option<soak_probe::Probe>,
    #[cfg(feature = "sdk-next")]
    ssh: Option<ssh_probe::Probe>,
    #[cfg(feature = "sdk-next")]
    files: Option<files_probe::Probe>,
    workspace_state: Option<workspace_probe::Probe>,
    tab_strip: Option<tab_strip_probe::Probe>,
    management: Option<management_probe::Probe>,
    lifecycle: Option<lifecycle::Runtime>,
    lightweight: Option<Rc<dyn lifecycle_probe::Observer>>,
    duration: Option<Duration>,
    appearance: Option<AppearanceProbe>,
    about: Option<about_probe::Probe>,
    startup: Option<startup_probe::Probe>,
    mcp: Option<mcp_permissions_probe::Probe>,
    policy: Option<policy_editor_probe::Probe>,
    transport: Option<mcp_transport_probe::Probe>,
    agent: Option<agent_setup_probe::Probe>,
    navigation: Option<file_navigation_probe::Probe>,
    credentials: Option<credentials_probe::Probe>,
    settings: Option<settings_probe::Probe>,
    catalogue: Option<catalogue_probe::Probe>,
    editor: Option<editor_probe::Probe>,
    groups: Option<group_probe::Probe>,
    form: Option<form_probe::Probe>,
    menus: Option<menu_probe::Probe>,
    history: Option<history_probe::Probe>,
    application: Option<application_probe::Probe>,
}
/// Dropping this window only drops views. The application retains Workspace.
fn show_window(
    workspace: Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: fstty_core::shortcuts::Controller,
    checks: WindowChecks,
) -> Result<(), Box<dyn std::error::Error>> {
    let WindowChecks {
        #[cfg(feature = "sdk-next")]
        manual_shell,
        #[cfg(feature = "sdk-next")]
        budget,
        #[cfg(feature = "sdk-next")]
        soak,
        #[cfg(feature = "sdk-next")]
        ssh,
        #[cfg(feature = "sdk-next")]
        files,
        workspace_state: layout_probe,
        tab_strip,
        management,
        lifecycle,
        lightweight,
        duration: test_duration,
        appearance: probe,
        about: about_probe,
        startup: startup_probe,
        mcp: mcp_probe,
        policy: policy_probe,
        transport: transport_probe,
        agent: agent_probe,
        navigation: navigation_probe,
        credentials: credential_probe,
        settings: settings_probe,
        catalogue: catalogue_probe,
        editor: editor_probe,
        groups: group_probe,
        form: form_probe,
        menus: menu_probe,
        history: history_probe,
        application: application_probe,
    } = checks;
    let ui = NativeWindow::new()?;
    // The window owns this transient notice timer; dropping the window cancels expiry.
    let notice_timer = Timer::default();
    let notice_window = ui.as_weak();
    ui.on_app_notice(move |message| {
        if let Some(ui) = notice_window.upgrade() {
            ui.set_app_notice_text(message);
            let expiry_window = ui.as_weak();
            notice_timer.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
                if let Some(ui) = expiry_window.upgrade() {
                    ui.set_app_notice_text("".into());
                }
            });
        }
    });
    let credentials_ui = credentials::Ui::new(&ui, choices.clone());
    let general_ui = general_settings::Ui::new(
        &ui,
        choices.general.clone(),
        workspace.clone(),
        choices.desktop.clone(),
    );
    let transport_ui =
        mcp_transport::Ui::new(&ui, choices.mcp_transport.clone(), choices.desktop.clone());
    let agent_ui = agent_setup::Ui::new(
        &ui,
        choices.agent_setup.clone(),
        choices.mcp_transport.clone(),
        transport_ui.clone(),
        choices.desktop.clone(),
    );
    let mcp_ui = mcp_permissions::Ui::new(&ui, choices.mcp_permissions.clone());
    let policy_ui = policy_editor::Ui::new(
        &ui,
        choices.mcp_permissions.clone(),
        choices.policy_files.clone(),
        choices.desktop.clone(),
    );
    let startup_ui = startup::Ui::new(&ui, choices.startup.clone());
    if let Some(installation) = &choices.installation {
        installation.attach(&ui);
    }
    let about_ui = about::Ui::new(&ui, choices.general.clone(), choices.desktop.clone());
    if let Some(updates) = &choices.updates {
        let choices = choices.clone();
        let workspace = workspace.clone();
        let appearance = appearance.clone();
        let shortcuts = shortcuts.clone();
        updates.attach(&ui, move |ui| {
            if choices.sessions.status().busy
                || choices.credentials.status().busy
                || choices.desktop.status().busy
                || ui.get_shortcuts_saving()
            {
                ui.invoke_app_notice(
                    "Finish the current operation first / 请先完成当前操作".into(),
                );
                return None;
            }
            if preferences::parse_size(&ui.get_settings_size_text()).is_err() {
                ui.invoke_app_notice("Invalid terminal font size / 请先修正终端字号".into());
                return None;
            }
            ui.invoke_size_commit(ui.get_settings_size_text());
            choices.window.observe(ui, true);
            choices.layout.observe(ui, &workspace, true);
            Some(Box::pin(lifecycle::pending_writes(
                &choices,
                &appearance,
                &shortcuts,
            )))
        });
    }
    let language = choices.general.status().value.language;
    let settings_ui =
        preferences::Ui::new(&ui, appearance.clone(), shortcuts.clone(), language.clone());
    let tabs = Rc::new(RefCell::new(Vec::<TabView>::new()));
    let models = Rc::new(VecModel::<TerminalPane>::default());
    ui.set_panes(models.clone().into());
    for terminal in workspace.terminals() {
        append_tab(terminal, &tabs, &models, &ui);
    }
    let launch = {
        let workspace = workspace.clone();
        let tabs = tabs.clone();
        let models = models.clone();
        let weak = ui.as_weak();
        Rc::new(move |target: Open| {
            if let Some(ui) = weak.upgrade() {
                match workspace.start(target) {
                    Ok(terminal) => append_tab(terminal, &tabs, &models, &ui),
                    Err(error) => ui.set_status(error.to_string().into()),
                }
            }
        })
    };
    let blur_tabs = tabs.clone();
    let list_ui = catalogue::Ui::new(
        &ui,
        choices.clone(),
        language == fstty_core::models::Language::EnUs,
        launch,
        Rc::new(move || {
            for tab in blur_tabs.borrow().iter() {
                if let Some(view) = &tab.binding {
                    view.borrow_mut().focus(false);
                }
            }
        }),
    );
    let editor_ui =
        session_editor::Ui::new(&ui, choices.clone(), list_ui.clone(), workspace.clone());
    let menu_queue: workspace_menu::Queue = Default::default();
    let work_menu = workspace_menu::Ui::new(
        &ui,
        workspace.clone(),
        tabs.clone(),
        models.clone(),
        menu_queue.clone(),
    );
    let history_ui = history::Ui::new(
        &ui,
        choices.history.clone(),
        workspace.clone(),
        tabs.clone(),
        choices.desktop.clone(),
        shortcuts.clone(),
    );
    {
        let app = workspace.clone();
        let weak = ui.as_weak();
        ui.on_connect_tab(move |id| {
            if let Some(ui) = weak.upgrade() {
                if ui.get_settings_open()
                    || (ui.get_light_blocking() || ui.get_shell_confirm_open())
                    || ui.get_editor_open()
                    || ui.get_group_open()
                    || ui.get_history_open()
                    || ui.get_work_menu_open()
                    || ui.get_context_open()
                    || !ui
                        .get_panes()
                        .row_data(ui.get_active_tab() as usize)
                        .is_some_and(|p| p.key == id)
                {
                    return;
                }
                if let Some(t) = app
                    .terminals()
                    .into_iter()
                    .find(|t| t.id().to_string() == id.as_str())
                {
                    if t.snapshot().phase == Phase::Restored && !t.restarting() {
                        match app.reconnect(t.id()) {
                            Ok(()) => ui.invoke_focus_terminal(),
                            Err(e) => ui.set_status(e.to_string().into()),
                        }
                    }
                }
            }
        });
    }
    let files_ui = files::Ui::new(
        &ui,
        choices.files.clone(),
        workspace.clone(),
        tabs.clone(),
        choices.desktop.clone(),
    );
    let _drop_site = files::local_drop::attach(&ui, files_ui.clone());
    let mut device_ui = devices::Ui::new(choices.devices.clone(), workspace.clone(), tabs.clone());
    let shell_ui = shell_integration::Ui::new(&ui, workspace.clone(), tabs.clone());
    let manager_ui = history_management::Ui::new(
        &ui,
        choices.history.management.clone(),
        choices.desktop.clone(),
    );
    let window_prefs = choices.window.clone();
    let layout_prefs = choices.layout.clone();
    let application_input = application_input::Ui::new(
        tabs.clone(),
        workspace.clone(),
        shortcuts.clone(),
        editor_ui.clone(),
    );
    let lifecycle_ui = lifecycle.clone().map(|mode| lifecycle::Ui::new(&ui, mode));
    let window_active = Rc::new(Cell::new(false));
    let view_factory = ViewFactory {
        appearance: appearance.clone(),
        menu_queue: menu_queue.clone(),
        window_active: window_active.clone(),
    };
    let keyboard: KeyHandler = {
        let factory = view_factory.clone();
        let shell = shell_ui.clone();
        let manager = manager_ui.clone();
        let mode = lifecycle_ui.clone();
        let list = tabs.clone();
        let prefs = shortcuts.clone();
        let editor = settings_ui.clone();
        let session_editor = editor_ui.clone();
        let menu = work_menu.clone();
        let history = history_ui.clone();
        let terminal_list = list_ui.clone();
        let files = files_ui.clone();
        let application_input = application_input.clone();
        let credentials = credentials_ui.clone();
        let about = about_ui.clone();
        let policy = policy_ui.clone();
        let transport = transport_ui.clone();
        let agent = agent_ui.clone();
        let save = appearance.controller.clone();
        Rc::new(move |ui, code, m, repeat, composing| {
            if ui.global::<UpdatePanel>().get_installing() {
                return true;
            }
            if agent.key(ui, code, m, repeat, composing) {
                return true;
            }
            if ui.get_agent_open() {
                return false;
            }
            if transport.key(ui, code, m, repeat, composing) {
                return true;
            }
            if ui.get_config_open() {
                return false;
            }
            if policy.key(ui, code, m, repeat, composing) {
                return true;
            }
            if ui.get_policy_open() {
                return false;
            }
            if about.key(ui, code, m, repeat, composing) {
                return true;
            }
            if ui.get_about_history_open() {
                return false;
            }
            if credentials.key(ui, code, m, repeat, composing) {
                return true;
            }
            if ui.get_file_edit_open() || ui.get_upload_open() || ui.get_permission_open() {
                return files.key(ui, code, m, repeat, composing);
            }
            if shell.key(ui, code, m, repeat, composing) {
                return true;
            }
            if mode
                .as_ref()
                .is_some_and(|mode| mode.key(ui, code, m, repeat, composing))
            {
                return true;
            }
            if manager.key(ui, code, m, repeat, composing) {
                return true;
            }
            // Editing/recording and modal controls own input before any application shortcut.
            if editor.key(ui, code, m, repeat, composing) {
                return true;
            }
            if ui.get_settings_open() {
                return false;
            }
            if session_editor.key(ui, code, repeat, composing) {
                return true;
            }
            if ui.get_editor_open() || ui.get_group_open() || ui.get_context_open() {
                return false;
            }
            let focused = factory
                .active(ui, &list, true)
                .is_some_and(|b| b.borrow().is_focused());
            if history.key(ui, code, m, repeat, composing, focused) {
                return true;
            }
            if ui.get_history_open() {
                return false;
            }
            if menu.key(ui, code, m, repeat, composing) {
                return true;
            }
            if ui.get_work_menu_open() {
                return false;
            }
            if terminal_list.key(ui, code, m, repeat, composing) {
                return true;
            }
            if application_input.key(ui, code, m, repeat, composing, focused) {
                return true;
            }
            if files.key(ui, code, m, repeat, composing) {
                return true;
            }
            if let Some(step) =
                fstty_core::font_input::key_step(&prefs.status().value, code, m, focused, composing)
            {
                if let Err(error) = save.adjust_size(step) {
                    ui.set_status(error.to_string().into());
                }
                return true;
            }
            false
        })
    };
    let desktop_operations = choices.desktop.clone();
    let session_operations = choices.sessions.clone();
    let credential_operations = choices.credentials.clone();
    let update_operations = choices.updates.clone();
    let mode = lifecycle.clone();
    ui.window().on_close_requested(move || {
        if update_operations.as_ref().is_some_and(|u| u.installing())
            || session_operations.status().busy
            || desktop_operations.status().busy
            || credential_operations.status().busy
        {
            slint::CloseRequestResponse::KeepWindowShown
        } else if let Some(mode) = &mode {
            mode.exit();
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });
    let list = tabs.clone();
    let weak = ui.as_weak();
    let factory = view_factory.clone();
    let active_binding = move || {
        let ui = weak.upgrade()?;
        factory.active(&ui, &list, true)
    };
    #[cfg(feature = "sdk-next")]
    {
        let active = window_active.clone();
        let weak = ui.as_weak();
        let editor = settings_ui.clone();
        let terminal_list = list_ui.clone();
        let menu = work_menu.clone();
        let application_input = application_input.clone();
        let keyboard = keyboard.clone();
        let shell = shell_ui.clone();
        install_window_input_with_host(ui.window(), active_binding, move |event| {
            if let HostInputEvent::Focus(focused) = event {
                active.set(*focused);
                if !focused {
                    terminal_list.reset_keys();
                    application_input.reset();
                    if let Some(ui) = weak.upgrade() {
                        editor.cancel(&ui, false);
                        menu.cancel(&ui, false);
                        shell.cancel(&ui, false);
                        ui.invoke_files_drag_cancel();
                    }
                }
            }
            if let HostInputEvent::Key {
                physical_code: Some(code),
                modifiers,
                meta,
                composing,
                repeat,
                ..
            } = event
            {
                let Some(ui) = weak.upgrade() else {
                    return InputDisposition::Continue;
                };
                let m = fstty_core::font_input::Modifiers {
                    ctrl: modifiers.ctrl,
                    alt: modifiers.alt,
                    shift: modifiers.shift,
                    meta: *meta,
                };
                if keyboard(&ui, code, m, *repeat, *composing) {
                    return InputDisposition::Consumed;
                }
            }
            if editor.recording()
                && matches!(
                    event,
                    HostInputEvent::Preedit(_)
                        | HostInputEvent::Commit(_)
                        | HostInputEvent::Key { .. }
                )
            {
                return InputDisposition::Consumed;
            }
            InputDisposition::Continue
        });
    }
    #[cfg(not(feature = "sdk-next"))]
    install_window_input(ui.window(), active_binding);
    let list = tabs.clone();
    let weak = ui.as_weak();
    ui.on_focus_pane(move |index, focused| {
        let focused = focused
            && weak.upgrade().is_some_and(|ui| {
                !ui.get_settings_open()
                    && !ui.get_workspace_controls_focused()
                    && ui.get_active_tab() == index
            });
        if let Some(binding) = list
            .borrow()
            .get(index as usize)
            .and_then(|tab| tab.binding.as_ref())
        {
            let mut view = binding.borrow_mut();
            if focused {
                view.set_attached(true);
            }
            view.focus(focused);
        }
    });
    let list = tabs.clone();
    let weak = ui.as_weak();
    let menu = work_menu.clone();
    let factory = view_factory.clone();
    ui.on_pointer(move |index, x, y, event| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if !surface_input_allowed(&ui, index) {
            return;
        }
        let id = list
            .borrow()
            .get(index as usize)
            .map(|tab| tab.terminal.id().to_string());
        let Some(id) = id else {
            return;
        };
        if let Some(binding) = factory.active(&ui, &list, false) {
            let button = match event.button {
                PB::Left => Button::Left,
                PB::Right => Button::Right,
                PB::Middle => Button::Middle,
                _ => Button::None,
            };
            let action = match event.kind {
                PK::Down => MouseAction::Press,
                PK::Up => MouseAction::Release,
                _ => return,
            };
            binding
                .borrow_mut()
                .pointer(x, y, action, button, modifiers(event.modifiers));
        } else if event.button == PB::Right && event.kind == PK::Up {
            menu.empty_content(
                &ui,
                &id,
                ui.get_terminal_origin_x() + x,
                ui.get_terminal_origin_y() + y,
            );
        }
    });
    let list = tabs.clone();
    let weak = ui.as_weak();
    let factory = view_factory.clone();
    ui.on_motion(move |index, x, y| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if !surface_input_allowed(&ui, index) {
            return;
        }
        let binding = {
            let mut tabs = list.borrow_mut();
            let Some(tab) = tabs.get_mut(index as usize) else {
                return;
            };
            factory.ensure(tab, &ui);
            tab.binding.clone()
        };
        if let Some(binding) = binding {
            let mut view = binding.borrow_mut();
            // Motion may be the first event after selection; reattach without
            // fitting on every mouse move. The presentation path owns regular fit.
            view.set_attached(true);
            view.motion(x, y);
        }
    });
    let list = tabs.clone();
    let weak = ui.as_weak();
    let save = appearance.controller.clone();
    let mut wheel = fstty_core::font_input::Wheel::new(60.);
    let mut wheel_terminal = None;
    let mut wheel_revision = 0;
    let factory = view_factory.clone();
    ui.on_wheel(move |index, x, y, delta, m| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if !surface_input_allowed(&ui, index) {
            return;
        }
        let target = factory.active(&ui, &list, false).and_then(|binding| {
            list.borrow()
                .get(index as usize)
                .map(|tab| (tab.terminal.id(), binding))
        });
        if let Some((id, binding)) = target {
            let current_shortcuts = shortcuts.status();
            if wheel_terminal != Some(id) || wheel_revision != current_shortcuts.revision {
                wheel_revision = current_shortcuts.revision;
                // Slint 1.19 maps each Winit LineDelta unit to 60 logical pixels.
                wheel = fstty_core::font_input::Wheel::new(60.);
                wheel_terminal = Some(id);
            }
            let modifiers = fstty_core::font_input::Modifiers {
                ctrl: m.control,
                alt: m.alt,
                shift: m.shift,
                meta: m.meta,
            };
            match wheel.step(
                &current_shortcuts.value,
                delta,
                modifiers,
                true,
                std::time::Instant::now(),
            ) {
                Some(steps) => {
                    if steps != 0 {
                        if let Err(error) = save.adjust_size(steps) {
                            ui.set_status(error.to_string().into());
                        }
                    }
                }
                None => binding.borrow_mut().wheel(x, y, delta, crate::modifiers(m)),
            }
        }
    });
    let list = tabs.clone();
    let weak = ui.as_weak();
    let factory = view_factory.clone();
    ui.on_scroll_to(move |index, value| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if !surface_input_allowed(&ui, index) {
            return;
        }
        if let Some(binding) = factory.active(&ui, &list, false) {
            binding.borrow_mut().scroll_to(value);
        }
    });
    let timer = Timer::default();
    let weak = ui.as_weak();
    let views = tabs.clone();
    let live_workspace = workspace.clone();
    let mut previous = None;
    let mut settings_was_open = false;
    let close_settings = settings_ui.clone();
    let close_general = general_ui.clone();
    let close_transport = transport_ui.clone();
    let mut previous_appearance: Option<(fstty_core::appearance::Appearance, bool)> = None;
    let mut appearance_settled: Option<std::time::Instant> = None;
    let probe_choices = choices.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        #[cfg(feature = "sdk-next")]
        let frame_started = soak.as_ref().map(|_| std::time::Instant::now());
        #[cfg(feature = "sdk-next")]
        let mut frame_trace = soak
            .as_ref()
            .zip(frame_started)
            .map(|(p, start)| p.begin_ui_frame(start, window_active.get()));
        #[cfg(feature = "sdk-next")]
        let mut fit_elapsed = Duration::ZERO;
        #[cfg(feature = "sdk-next")]
        let mut refresh_elapsed = Duration::ZERO;
        general_ui.sync(&ui);
        startup_ui.sync(&ui);
        mcp_ui.sync(&ui);
        transport_ui.sync(&ui);
        agent_ui.sync(&ui);
        if let Some(probe) = &navigation_probe {
            probe.tick(&ui, &keyboard);
        }
        if navigation_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if let Some(probe) = &agent_probe {
            probe.tick(&ui, &keyboard);
        }
        if agent_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if let Some(probe) = &transport_probe {
            probe.tick(&ui, &keyboard);
        }
        if transport_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        policy_ui.sync(&ui);
        if let Some(probe) = &policy_probe {
            probe.tick(&ui, &keyboard);
        }
        if let Some(probe) = &mcp_probe {
            probe.tick(&ui);
        }
        if let Some(probe) = &startup_probe {
            probe.tick(&ui);
        }
        credentials_ui.sync(&ui);
        about_ui.sync(&ui);
        if let Some(updates) = &probe_choices.updates {
            updates.poll(&ui);
            if updates.exit_requested() {
                // The deployment tool retained the caller token and now waits for
                // this process. Use the normal shutdown path, including file jobs.
                if let Some(mode) = &lifecycle_ui {
                    mode.runtime().exit();
                } else {
                    let _ = slint::quit_event_loop();
                }
            }
        }
        if let Some(installation) = &probe_choices.installation {
            installation.poll(&ui);
        }
        if let Some(probe) = &about_probe {
            probe.tick(&ui, &keyboard);
        }
        if let Some(probe) = &credential_probe {
            probe.tick(&ui, &keyboard);
        }
        if let Some(mode) = &lifecycle_ui {
            mode.sync(&ui);
        }
        manager_ui.sync(&ui);
        window_prefs.observe(&ui, false);
        if let Some(p) = &management {
            p.tick(&ui, &probe_choices, &keyboard);
            if p.finished() {
                let _ = slint::quit_event_loop();
            }
        }
        settings_ui.finish_focus(&ui);
        if let Some(probe) = &settings_probe {
            probe.tick(&ui, &settings_ui, &keyboard, || {
                views
                    .borrow()
                    .get(ui.get_active_tab() as usize)
                    .and_then(|tab| tab.binding.as_ref())
                    .map_or(0, |view| view.borrow().view_epoch())
            });
        }
        if let Some(probe) = &catalogue_probe {
            probe.tick(&ui, &list_ui, &views);
        }
        if let Some(probe) = &editor_probe {
            probe.tick(&ui, &editor_ui, &list_ui);
        }
        if let Some(probe) = &group_probe {
            probe.tick(&ui, &editor_ui, &list_ui);
        }
        if let Some(probe) = &form_probe {
            probe.tick(&ui, &editor_ui, &list_ui);
        }
        if let Some(probe) = &menu_probe {
            probe.tick(&ui, &work_menu, &views, &menu_queue);
        }
        if let Some(probe) = &history_probe {
            probe.tick(&ui, &history_ui, &views);
        }
        if let Some(p) = &application_probe {
            p.tick(&ui, &keyboard, &views);
        }
        work_menu.sync(&ui);
        history_ui.sync(&ui);
        settings_ui.sync(&ui);
        list_ui.sync(&ui);
        editor_ui.sync(&ui);
        let resumed = settings_was_open && !ui.get_settings_open();
        settings_was_open = ui.get_settings_open();
        let current = appearance.controller.status();
        let dark = appearance.system_dark();
        let key = (
            current.value,
            dark && current.value.theme == fstty_core::models::ThemePreference::System,
        );
        let changed = previous_appearance != Some(key);
        let font_changed = previous_appearance.is_none_or(|(old, _)| {
            old.font != current.value.font || old.size != current.value.size
        });
        previous_appearance = Some(key);
        if changed {
            appearance::apply(&ui, current.value, dark);
            ui.set_app_font_family(appearance.font_family(current.value.font).into());
        }
        // End controls/appearance region; following region reconciles and refreshes views.
        #[cfg(feature = "sdk-next")]
        if let Some(trace) = frame_trace.as_mut() {
            trace.checkpoint();
        }
        let live = live_workspace.terminals();
        let selected = views
            .borrow()
            .get(ui.get_active_tab() as usize)
            .map(|t| t.terminal.id());
        let count = views.borrow().len();
        for index in (0..count).rev() {
            let id = views.borrow()[index].terminal.id();
            if !live.iter().any(|t| t.id() == id) {
                views.borrow_mut().remove(index);
                models.remove(index);
            }
        }
        let mut added = false;
        for terminal in live {
            let existing = views
                .borrow()
                .iter()
                .position(|t| t.terminal.id() == terminal.id());
            if let Some(index) = existing {
                let replaced = !views.borrow()[index].terminal.same_instance(&terminal);
                if replaced {
                    models.set_row_data(
                        index,
                        TerminalPane {
                            key: terminal.id().to_string().into(),
                            title: terminal.snapshot().title.into(),
                            ..session_identity::pane(
                                &terminal,
                                &terminal.snapshot(),
                                ui.get_settings_english(),
                            )
                        },
                    );
                    views.borrow_mut()[index] = TabView::new(terminal);
                }
            } else {
                append_tab(terminal, &views, &models, &ui);
                added = true;
            }
        }
        if !added {
            if let Some(id) = selected {
                let next = views.borrow().iter().position(|t| t.terminal.id() == id);
                if let Some(next) = next {
                    ui.set_active_tab(next as i32);
                } else {
                    ui.set_active_tab(ui.get_active_tab().min(views.borrow().len() as i32 - 1));
                }
            }
        }
        let mut tabs = views.borrow_mut();
        let active = ui.get_active_tab();
        if !(0..tabs.len() as i32).contains(&active) {
            ui.set_status("".into());
            ui.set_terminal_directory("".into());
            ui.set_previous_directory("".into());
        }
        let selected_id = tabs.get(active as usize).map(|tab| tab.terminal.id());
        let restored_id = tabs
            .get(active as usize)
            .filter(|t| t.terminal.snapshot().phase == Phase::Restored)
            .map(|t| t.terminal.id().to_string())
            .unwrap_or_default();
        ui.set_restored_tab_id(restored_id.into());
        let active_changed = selected_id != previous;
        previous = selected_id;
        for (index, tab) in tabs.iter_mut().enumerate() {
            let snapshot = tab.terminal.snapshot();
            // Metadata refresh does not allocate a view or open a dormant connection.
            let identity =
                session_identity::pane(&tab.terminal, &snapshot, ui.get_settings_english());
            if let Some(mut pane) = models.row_data(index) {
                if pane.title != identity.title
                    || pane.kind != identity.kind
                    || pane.administrator != identity.administrator
                    || pane.status != identity.status
                    || pane.status_label != identity.status_label
                {
                    pane.title = identity.title.clone();
                    pane.kind = identity.kind;
                    pane.administrator = identity.administrator;
                    pane.status = identity.status;
                    pane.status_label = identity.status_label.clone();
                    models.set_row_data(index, pane);
                }
            }
            let selected = active == index as i32;
            let presented = selected && !ui.get_settings_open();
            #[cfg(feature = "sdk-next")]
            let ensure_started = if presented {
                frame_started.map(|_| std::time::Instant::now())
            } else {
                None
            };
            let created = presented && view_factory.ensure(tab, &ui);
            #[cfg(feature = "sdk-next")]
            if let (Some(trace), Some(start)) = (frame_trace.as_mut(), ensure_started) {
                trace.view_ensured(index, start.elapsed(), created);
            }
            if selected {
                ui.set_status(
                    session_identity::status_text(&snapshot, ui.get_settings_english()).into(),
                );
                ui.set_terminal_directory(snapshot.directory.unwrap_or_default().into());
                ui.set_previous_directory(snapshot.previous_directory.unwrap_or_default().into());
            }
            let Some(binding) = &tab.binding else {
                continue;
            };
            let mut view = binding.borrow_mut();
            view.set_attached(presented);
            if created || font_changed {
                view.set_font(
                    appearance.font_family(current.value.font),
                    current.value.size as f32,
                );
            }
            if created || changed || (selected && active_changed) {
                view.set_theme(appearance::terminal(current.value, dark));
            }
            loop {
                match tab.events.try_recv() {
                    Ok(ViewEvent::Clipboard {
                        generation,
                        epoch,
                        text,
                    }) if Some(generation) == tab.terminal.generation()
                        && epoch == view.view_epoch()
                        && view.is_focused()
                        && live_workspace.remote_clipboard_allowed() =>
                    {
                        view.copy_text(text);
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                        if selected {
                            ui.set_status(
                                if ui.get_settings_english() {
                                    "Clipboard request expired"
                                } else {
                                    "剪贴板请求已过期"
                                }
                                .into(),
                            );
                        }
                    }
                    Err(_) => break,
                }
            }
            if presented {
                if active_changed || created || resumed {
                    view.focus(!ui.get_workspace_controls_focused());
                }
                #[cfg(feature = "sdk-next")]
                let fit_started = frame_started.map(|_| std::time::Instant::now());
                view.fit(
                    ui.get_terminal_width(),
                    ui.get_terminal_height(),
                    ui.window().scale_factor(),
                );
                #[cfg(feature = "sdk-next")]
                if let Some(started) = fit_started {
                    fit_elapsed += started.elapsed();
                }
                #[cfg(feature = "sdk-next")]
                let refresh_started = frame_started.map(|_| std::time::Instant::now());
                view.refresh();
                #[cfg(feature = "sdk-next")]
                if let Some(started) = refresh_started {
                    refresh_elapsed += started.elapsed();
                }
                if probe.is_some() {
                    assert_eq!(view.font_size(), current.value.size as f32);
                    assert_eq!(
                        ui.get_controls_dark(),
                        appearance::surface(current.value.theme, dark).1 == 2
                    );
                    #[cfg(feature = "sdk-next")]
                    assert_eq!(
                        view.font_family(),
                        appearance.font_family(current.value.font)
                    );
                    assert_eq!(
                        ui.get_app_font_family().as_str(),
                        appearance.font_family(current.value.font)
                    );
                    assert_eq!(
                        ui.get_content_text_color(),
                        appearance::color(appearance::terminal(current.value, dark).foreground)
                    );
                }
                let (width, height) = view.cell_size();
                let (history, offset) = view.history();
                let (col, row) = view.cursor_position();
                let published = pane_model::publish(
                    models.as_ref(),
                    index,
                    TerminalPane {
                        key: tab.terminal.id().to_string().into(),
                        title: snapshot.title.into(),
                        bands: view.model(),
                        line_height: height,
                        cell_width: width,
                        history: history as i32,
                        offset: offset as i32,
                        col,
                        row,
                        preedit: view.preedit.clone().into(),
                        kind: identity.kind,
                        administrator: identity.administrator,
                        status: identity.status,
                        status_label: identity.status_label,
                    },
                );
                #[cfg(feature = "sdk-next")]
                if let Some(probe) = &soak {
                    probe.record_pane_publication(published);
                }
                #[cfg(not(feature = "sdk-next"))]
                let _ = published;
                position_ime(
                    ui.window(),
                    &view,
                    (ui.get_terminal_origin_x(), ui.get_terminal_origin_y()),
                );
            }
        }
        // Release view mutations before invoking application callbacks (which may select/focus tabs).
        drop(tabs);
        #[cfg(feature = "sdk-next")]
        if let (Some(probe), Some(started)) = (&soak, frame_started) {
            probe.record_ui_frame(started, fit_elapsed, refresh_elapsed);
        }
        #[cfg(feature = "sdk-next")]
        if let Some(trace) = frame_trace.as_mut() {
            trace.workspace_finished(fit_elapsed, refresh_elapsed);
        }
        shell_ui.sync(&ui);
        files_ui.sync(&ui);
        device_ui.sync(&ui);
        #[cfg(feature = "sdk-next")]
        if let Some(p) = &files {
            p.tick(&ui, &files_ui, &views, &keyboard);
        }
        #[cfg(feature = "sdk-next")]
        if let Some(trace) = frame_trace.as_mut() {
            trace.checkpoint();
        }
        // Inspect/capture the current frame only after fit, refresh and model updates.
        if let Some(probe) = &probe {
            if changed {
                appearance_settled = Some(std::time::Instant::now());
            }
            // Acceptance only: sample after standard-widget palette animations settle.
            if appearance_settled.is_some_and(|since| since.elapsed() >= Duration::from_millis(250))
            {
                if let Some(directory) = std::env::var_os("FSTTY_NATIVE_CAPTURE_DIR") {
                    let path = PathBuf::from(directory).join(format!(
                        "appearance-{}-{:?}-{}-{:?}",
                        ui.get_appearance_kind(),
                        current.value.font,
                        current.value.size,
                        current.value.colors,
                    ));
                    application_probe::capture(&ui, &path);
                }
                probe.displayed.send_replace(Some(current.value));
                appearance_settled = None;
            }
        }
        if let (Some(probe), Some(mode)) = (&lightweight, &lifecycle_ui) {
            probe.visible(&ui, mode, &views, &keyboard);
        }
        #[cfg(feature = "sdk-next")]
        if let Some(p) = &budget {
            p.tick(&ui, &views);
        }
        #[cfg(feature = "sdk-next")]
        if let Some(p) = &soak {
            p.tick(&ui, &views);
        }
        #[cfg(feature = "sdk-next")]
        if let Some(p) = &ssh {
            p.tick(&ui, &views);
        }
        #[cfg(feature = "sdk-next")]
        if let Some(p) = &manual_shell {
            p.tick(&ui, &keyboard, &live_workspace);
        }
        if policy_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if mcp_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if startup_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if about_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if credential_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if application_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if history_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if menu_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if form_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if group_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if editor_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if catalogue_probe.as_ref().is_some_and(|p| p.finished()) {
            let _ = slint::quit_event_loop();
        }
        if settings_probe
            .as_ref()
            .is_some_and(|probe| probe.finished())
        {
            let _ = slint::quit_event_loop();
        }
        if probe
            .as_ref()
            .is_some_and(|probe| probe.done.load(std::sync::atomic::Ordering::Acquire))
        {
            let _ = slint::quit_event_loop();
        }
        if current.value.font == fstty_core::models::FontFamilyPreference::JetBrainsMono {
            if let Some(issue) = appearance.font_issue() {
                ui.set_status(issue.into());
            }
        }
        // End acceptance/probe region. Drop records the remaining preference/status work.
        #[cfg(feature = "sdk-next")]
        if let Some(trace) = frame_trace.as_mut() {
            trace.checkpoint();
        }
        layout_prefs.observe(&ui, &live_workspace, false);
        if let Some(probe) = &tab_strip {
            probe.tick(&ui, &live_workspace, &keyboard);
        }
        if let Some(probe) = &layout_probe {
            probe.tick(&ui, &probe_choices, &live_workspace);
        }
        if let Some(error) = layout_prefs.error() {
            ui.set_status(error.to_string().into());
        }
        if let Some(error) = window_prefs.error() {
            ui.set_status(error.to_string().into());
        }
        if let Some(error) = current.error {
            ui.set_status(error.to_string().into());
        }
    });
    if let Some(duration) = test_duration {
        slint::Timer::single_shot(duration, || {
            let _ = slint::quit_event_loop();
        });
    }
    choices.layout.apply(&ui);
    choices.window.apply(&ui);
    if let Some(mode) = &lifecycle {
        mode.apply_view(&ui);
    }
    let result = ui.run();
    choices.layout.finish(&ui, &workspace);
    choices.window.finish(&ui);
    close_general.commit_before_close(&ui);
    close_transport.commit_before_close(&ui);
    if ui.get_settings_open() {
        ui.invoke_size_commit(ui.get_settings_size_text());
    }
    close_settings.cancel(&ui, false);
    choices.history.controller.close();
    choices.devices.pause();
    timer.stop();
    // The timer owns the tab views. Release it before returning to lightweight mode.
    drop(timer);
    tabs.borrow_mut().clear();
    result?;
    Ok(())
}

async fn wait_running(terminal: &TerminalHandle) -> io::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match terminal.snapshot().phase {
                Phase::Running => return Ok(()),
                Phase::Failed(error) => return Err(io::Error::other(error)),
                Phase::Closed | Phase::Exited(_) => return Err(io::ErrorKind::NotConnected.into()),
                _ => {}
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(io::Error::other)?
}
async fn wait_text(terminal: &TerminalHandle, text: &str) -> io::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(screen) = terminal.screen() {
                let terminal = screen.lock().unwrap();
                if (0..terminal.size().rows() as usize).any(|row| {
                    terminal
                        .row(row)
                        .into_iter()
                        .map(|cell| cell.text)
                        .collect::<String>()
                        .trim()
                        == text
                }) {
                    return Ok(());
                }
            }
            if let Phase::Failed(error) = terminal.snapshot().phase {
                return Err(io::Error::other(error));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(io::Error::other)?
}
async fn smoke_local(workspace: &Workspace) -> io::Result<()> {
    for shell in [LocalShell::Cmd, LocalShell::Powershell, LocalShell::GitBash] {
        let terminal = workspace.start(local(shell, false))?;
        wait_running(&terminal).await?;
        terminal
            .input(TerminalInput::Write(b"echo FSTTY_NATIVE_READY\r".to_vec()))
            .await?;
        wait_text(&terminal, "FSTTY_NATIVE_READY").await?;
        terminal
            .input(TerminalInput::Resize(TerminalSize::new(120, 40)))
            .await?;
        workspace.close_tab(terminal.id());
        terminal.closed().await?;
        println!("{shell:?}: application runtime input, output, resize, close passed");
    }
    Ok(())
}

mod runtime_probe;

struct DesktopLaunch<'a> {
    args: &'a [String],
    instance: Rc<fstty_backend::native::DesktopInstance>,
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    use fstty_backend::ProcessEntry;
    let args: Vec<String> = std::env::args().collect();
    match ProcessEntry::from_args(&args[1..]) {
        ProcessEntry::LocalTerminalHost(tail) => {
            return fstty_backend::run_local_terminal_host(tail).map_err(Into::into);
        }
        // Legacy NSIS checks only the exit code. Slint does not require WebView2.
        #[cfg(windows)]
        ProcessEntry::InstallerProbe => return Ok(()),
        ProcessEntry::McpStdio => {
            // The production service resolves its own profile and verifies the installed
            // runtime. Never silently ignore a request for an isolated test profile.
            if args[1..].iter().any(|arg| {
                matches!(arg.as_str(), "--data-dir" | "--probe-git-root")
                    || arg.starts_with("--smoke-")
            }) {
                return Err("--mcp-stdio cannot be combined with native acceptance options".into());
            }
            return fstty_backend::run_mcp_stdio().map_err(Into::into);
        }
        ProcessEntry::Desktop => {}
    }
    runtime_probe::configure(&args)?;
    // Only the registered, argument-free desktop can use the current user's store.
    // Explicit profiles, smoke tests and renamed preview copies stay isolated.
    let installed = if args.len() == 1 {
        fstty_backend::native::InstalledDesktop::current()?
    } else {
        None
    };
    let directory = match &installed {
        Some(desktop) => desktop.data_directory().to_owned(),
        None => args
            .windows(2)
            .find(|pair| pair[0] == "--data-dir")
            .filter(|pair| !pair[1].is_empty() && !pair[1].starts_with("--"))
            .map(|pair| PathBuf::from(&pair[1]))
            .ok_or("--data-dir must name an isolated acceptance directory")?,
    };
    // No settings writes, HTTP listener, host or Slint initialization in a secondary.
    // Keep the original handle here until the workers and stores have shut down.
    let diagnostic = args.iter().any(|a| a.starts_with("--smoke-"));
    let Some(primary) = fstty_backend::native::DesktopInstance::acquire(&directory, diagnostic)?
    else {
        return Ok(());
    };
    let instance = Rc::new(primary);
    if args.iter().any(|argument| {
        argument == "--smoke-file-lightweight-en"
            || argument == "--smoke-file-drop-en"
            || argument == "--smoke-file-drag-en"
            || argument == "--smoke-file-drag-controlled-en"
            || argument == "--smoke-file-move-en"
            || argument == "--smoke-file-delete-en"
            || argument == "--smoke-file-edit-en"
            || argument == "--smoke-file-navigation-en"
            || argument == "--smoke-agent-setup-en"
            || argument == "--smoke-mcp-transport-en"
            || argument == "--smoke-policy-editor-en"
            || argument == "--smoke-mcp-permissions-en"
            || argument == "--smoke-startup-en"
            || argument == "--smoke-about-en"
            || argument == "--smoke-credentials-en"
            || argument == "--smoke-tabs-en"
            || argument == "--smoke-settings-en"
            || argument == "--smoke-list-en"
            || argument == "--smoke-editor-en"
            || argument == "--smoke-groups-en"
            || argument == "--smoke-form-en"
            || argument == "--smoke-menus-en"
            || argument == "--smoke-history-en"
            || argument == "--smoke-history-cmd-en"
            || argument == "--smoke-application-en"
            || argument == "--smoke-lightweight-en"
            || argument == "--smoke-management-en"
            || argument == "--smoke-workspace-save-en"
            || argument == "--smoke-workspace-load-en"
            || argument == "--smoke-shell-manual-en"
            || argument == "--smoke-budget-en"
            || argument == "--smoke-files-ssh-en"
            || argument == "--smoke-files-upload-en"
            || argument == "--smoke-files-download-en"
            || argument == "--smoke-files-permissions-en"
            || argument == "--smoke-files-device-en"
            || argument == "--smoke-ssh-en"
            || argument == "--smoke-ssh-lightweight-en"
    }) {
        fstty_core::settings_service::SettingsService::load(&directory)
            .set_language(fstty_core::models::Language::EnUs)?;
    }
    let executor = tokio::runtime::Runtime::new()?;
    let host = match installed {
        Some(desktop) => desktop.open_host()?,
        None => NativeHost::new(directory)?,
    };
    if let Err(error) = executor.block_on(host.start_mcp_http()) {
        eprintln!("MCP HTTP startup failed: {error}");
    }
    let settings = host.settings()?;
    let workspace = Workspace::new(
        Arc::new(host.clone()),
        executor.handle().clone(),
        settings.allow_remote_clipboard_write,
    );
    let shortcuts = preferences::start(
        host.clone(),
        settings.shortcuts.clone(),
        executor.handle().clone(),
    );
    let mut choices = catalogue::Runtime::new_with_credentials(
        &host,
        if args.iter().any(|a| a.starts_with("--smoke-")) {
            Vec::new()
        } else {
            executor.block_on(host.sessions())?
        },
        executor.handle().clone(),
        workspace.clone(),
        if args
            .iter()
            .any(|a| a == "--smoke-form" || a == "--smoke-form-en")
        {
            Some(form_probe::fixture())
        } else if args
            .iter()
            .any(|a| a == "--smoke-policy-editor" || a == "--smoke-policy-editor-en")
        {
            Some(policy_editor_probe::platform())
        } else if args.iter().any(|a| {
            matches!(
                a.as_str(),
                "--smoke-history"
                    | "--smoke-history-en"
                    | "--smoke-history-cmd"
                    | "--smoke-history-cmd-en"
            )
        }) {
            Some(history_probe::platform())
        } else if args
            .iter()
            .any(|a| a == "--smoke-management" || a == "--smoke-management-en")
        {
            Some(management_probe::fixture())
        } else if args
            .iter()
            .any(|a| a == "--smoke-settings" || a == "--smoke-settings-en")
        {
            Some(settings_probe::platform())
        } else if args
            .iter()
            .any(|a| a == "--smoke-about" || a == "--smoke-about-en")
        {
            Some(about_probe::platform())
        } else {
            None
        },
        args.iter()
            .any(|a| {
                matches!(
                    a.as_str(),
                    "--smoke-credentials"
                        | "--smoke-credentials-en"
                        | "--smoke-lightweight"
                        | "--smoke-lightweight-en"
                        | "--smoke-workspace-save"
                        | "--smoke-workspace-save-en"
                        | "--smoke-workspace-load"
                        | "--smoke-workspace-load-en"
                )
            })
            .then(credentials_probe::stores),
        args.iter()
            .any(|a| a == "--smoke-startup" || a == "--smoke-startup-en")
            .then(|| startup_probe::platform() as Arc<dyn fstty_core::startup::Platform>),
    )?;
    if args
        .iter()
        .any(|a| a == "--smoke-about" || a == "--smoke-about-en")
    {
        about_probe::install(&mut choices);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-mcp-transport" || a == "--smoke-mcp-transport-en")
    {
        mcp_transport_probe::install(&mut choices, executor.handle().clone());
    }
    if args
        .iter()
        .any(|a| a == "--smoke-agent-setup" || a == "--smoke-agent-setup-en")
    {
        agent_setup_probe::install(&mut choices, executor.handle().clone(), host.agent_prompt());
    }
    choices
        .layout
        .restore(&workspace, &choices.sessions.status().groups)?;
    let (appearance, palette_worker) =
        appearance::start(host.clone(), workspace.clone(), executor.handle())?;
    let result = if args.iter().any(|argument| argument == "--smoke-local") {
        executor
            .block_on(smoke_local(&workspace))
            .map_err(Into::into)
    } else {
        desktop(
            &executor,
            &host,
            &workspace,
            appearance.clone(),
            shortcuts.clone(),
            choices.clone(),
            DesktopLaunch {
                args: &args,
                instance: instance.clone(),
            },
        )
    };
    let update_exit = choices.updates.as_ref().is_some_and(|u| u.exit_requested());
    executor.block_on(choices.files.edits.shutdown());
    executor.block_on(choices.credentials.shutdown());
    executor.block_on(choices.agent_setup.shutdown());
    if let Some(updates) = &choices.updates {
        executor.block_on(updates.shutdown());
    }
    if let Some(installation) = &choices.installation {
        executor.block_on(installation.shutdown());
    }
    executor.block_on(choices.desktop.shutdown());
    executor.block_on(choices.mcp_transport.shutdown());
    executor.block_on(choices.history.management.shutdown());
    if let Some(error) = choices.history.management.status().error {
        host.report_terminal_error("history management", &error.to_string());
    }
    let window_save = executor.block_on(choices.window.shutdown());
    if let Err(error) = &window_save {
        host.report_terminal_error("window preferences", &error.to_string());
    }
    let layout_save = executor.block_on(choices.layout.shutdown());
    if let Err(error) = &layout_save {
        host.report_terminal_error("workspace layout", &error.to_string());
    }
    let session_save = executor.block_on(choices.sessions.shutdown());
    let cleanup = executor.block_on(workspace.shutdown());
    let preferences = executor.block_on(appearance.controller.shutdown());
    let shortcut_save = executor.block_on(shortcuts.shutdown());
    let catalogue_save = executor.block_on(choices.prefs.shutdown());
    let general_save = executor.block_on(choices.general.shutdown());
    executor.block_on(choices.startup.shutdown());
    executor.block_on(choices.mcp_permissions.shutdown());
    executor.block_on(choices.policy_files.shutdown());
    palette_worker.abort();
    executor.block_on(async {
        let _ = palette_worker.await;
    });
    executor.shutdown_timeout(Duration::from_secs(3));
    result?;
    cleanup?;
    if update_exit {
        window_save?;
        layout_save?;
    }
    preferences?;
    shortcut_save?;
    catalogue_save?;
    general_save?;
    session_save?;
    Ok(())
}
fn desktop(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    appearance: appearance::Runtime,
    shortcuts: fstty_core::shortcuts::Controller,
    choices: Rc<catalogue::Runtime>,
    launch: DesktopLaunch<'_>,
) -> Result<(), Box<dyn std::error::Error>> {
    let args = launch.args;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_custom_application_handler(files::local_drop::Handler)
        .select()?;
    if let Err(error) = appearance.register_fonts() {
        host.report_terminal_error("font registration", &error);
    }
    if args.iter().any(|a| {
        (cfg!(feature = "sdk-next")
            && matches!(
                a.as_str(),
                "--smoke-file-drop"
                    | "--smoke-file-drop-en"
                    | "--smoke-file-lightweight"
                    | "--smoke-file-lightweight-en"
            ))
            || a == "--smoke-file-drag"
            || a == "--smoke-file-drag-en"
            || a == "--smoke-file-drag-controlled"
            || a == "--smoke-file-drag-controlled-en"
            || a == "--smoke-file-move"
            || a == "--smoke-file-move-en"
            || a == "--smoke-file-delete"
            || a == "--smoke-file-delete-en"
            || a == "--smoke-file-edit"
            || a == "--smoke-file-edit-en"
            || a == "--smoke-file-navigation"
            || a == "--smoke-file-navigation-en"
    }) {
        return file_navigation_probe::run(executor, host, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-agent-setup" || a == "--smoke-agent-setup-en")
    {
        return agent_setup_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-mcp-transport" || a == "--smoke-mcp-transport-en")
    {
        return mcp_transport_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-policy-editor" || a == "--smoke-policy-editor-en")
    {
        return policy_editor_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-mcp-permissions" || a == "--smoke-mcp-permissions-en")
    {
        return mcp_permissions_probe::run(
            executor, host, workspace, choices, appearance, shortcuts,
        );
    }
    if args
        .iter()
        .any(|a| a == "--smoke-startup" || a == "--smoke-startup-en")
    {
        return startup_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-about" || a == "--smoke-about-en")
    {
        return about_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-credentials" || a == "--smoke-credentials-en")
    {
        return credentials_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-lightweight" || a == "--smoke-lightweight-en")
    {
        return lifecycle_probe::run(
            executor,
            host,
            workspace,
            choices,
            appearance,
            shortcuts,
            launch.instance,
        );
    }
    if args
        .iter()
        .any(|a| a == "--smoke-application" || a == "--smoke-application-en")
    {
        return application_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--smoke-history"
                | "--smoke-history-en"
                | "--smoke-history-cmd"
                | "--smoke-history-cmd-en"
        )
    }) {
        return history_probe::run(
            executor,
            host,
            workspace,
            choices,
            appearance,
            shortcuts,
            host.settings()?.language == fstty_core::models::Language::EnUs,
        );
    }
    if args
        .iter()
        .any(|a| a == "--smoke-menus" || a == "--smoke-menus-en")
    {
        return menu_probe::run(
            executor,
            workspace,
            choices,
            appearance,
            shortcuts,
            host.settings()?.language == fstty_core::models::Language::EnUs,
        );
    }
    if args
        .iter()
        .any(|a| a == "--smoke-form" || a == "--smoke-form-en")
    {
        return form_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-groups" || a == "--smoke-groups-en")
    {
        return group_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-editor" || a == "--smoke-editor-en")
    {
        return editor_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|argument| argument == "--smoke-list" || argument == "--smoke-list-en")
    {
        return catalogue_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|argument| argument == "--smoke-settings" || argument == "--smoke-settings-en")
    {
        return settings_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    #[cfg(feature = "sdk-next")]
    if args.iter().any(|argument| argument == "--smoke-soak") {
        return soak_probe::run(executor, host, appearance, shortcuts);
    }
    #[cfg(feature = "sdk-next")]
    if args
        .iter()
        .any(|argument| argument == "--smoke-budget" || argument == "--smoke-budget-en")
    {
        return budget_probe::run(executor, host, appearance, shortcuts);
    }
    #[cfg(feature = "sdk-next")]
    if args.iter().any(|a| {
        a == "--smoke-files-ssh"
            || a == "--smoke-files-ssh-en"
            || a == "--smoke-files-upload"
            || a == "--smoke-files-upload-en"
            || a == "--smoke-files-download"
            || a == "--smoke-files-download-en"
            || a == "--smoke-files-permissions"
            || a == "--smoke-files-permissions-en"
            || a == "--smoke-files-device"
            || a == "--smoke-files-device-en"
    }) {
        return files_probe::run(executor, host, appearance, shortcuts);
    }
    #[cfg(feature = "sdk-next")]
    if args
        .iter()
        .any(|argument| argument == "--smoke-ssh" || argument == "--smoke-ssh-en")
    {
        return ssh_probe::run(executor, host, appearance, shortcuts);
    }
    #[cfg(feature = "sdk-next")]
    if args
        .iter()
        .any(|a| a == "--smoke-ssh-lightweight" || a == "--smoke-ssh-lightweight-en")
    {
        return ssh_light_probe::run(executor, host, appearance, shortcuts);
    }
    #[cfg(feature = "sdk-next")]
    if args.iter().any(|argument| argument == "--smoke-input") {
        return executor.block_on(input_probe::run(host, executor.handle().clone()));
    }
    #[cfg(feature = "sdk-next")]
    if args
        .iter()
        .any(|argument| argument == "--smoke-shell-manual" || argument == "--smoke-shell-manual-en")
    {
        return manual_shell_probe::run(executor, host, appearance, shortcuts);
    }
    #[cfg(feature = "sdk-next")]
    if args.iter().any(|argument| argument == "--smoke-shell") {
        return executor.block_on(shell_probe::run(host, executor.handle().clone()));
    }
    if args
        .iter()
        .any(|a| a == "--smoke-tabs" || a == "--smoke-tabs-en")
    {
        return tab_strip_probe::run(executor, workspace, choices, appearance, shortcuts);
    }
    if args.iter().any(|argument| argument == "--smoke-appearance") {
        return smoke_appearance(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-management" || a == "--smoke-management-en")
    {
        return management_probe::run(executor, host, workspace, choices, appearance, shortcuts);
    }
    if args
        .iter()
        .any(|a| a == "--smoke-layout-save" || a == "--smoke-layout-load")
    {
        return management_probe::layout(
            executor,
            workspace,
            choices,
            appearance,
            shortcuts,
            args.iter().any(|a| a == "--smoke-layout-load"),
        );
    }
    if args.iter().any(|a| a.starts_with("--smoke-workspace-")) {
        return workspace_probe::run(
            executor,
            workspace,
            choices,
            appearance,
            shortcuts,
            args.iter().any(|a| a.starts_with("--smoke-workspace-load")),
        );
    }
    let window_test = args.iter().any(|argument| argument == "--smoke-window");
    if window_test {
        workspace.start(local(LocalShell::Cmd, false))?;
    }
    let rebind = args.iter().any(|argument| argument == "--smoke-rebind");
    let mut retained = None;
    if rebind {
        let terminal = workspace.start(local(LocalShell::Cmd, false))?;
        executor.block_on(wait_running(&terminal))?;
        retained = Some((terminal.screen().unwrap(), terminal.generation(), terminal));
    }
    if !rebind && !window_test {
        let mode = lifecycle::Runtime::new(
            host.clone(),
            workspace.clone(),
            appearance.clone(),
            shortcuts.clone(),
            choices.clone(),
            executor.handle().clone(),
        )?;
        return lifecycle::run_windows(
            workspace,
            choices,
            appearance,
            shortcuts,
            mode.with_instance(launch.instance),
            None,
        );
    }
    let duration = if rebind {
        Some(Duration::from_secs(2))
    } else if window_test {
        Some(Duration::from_secs(120))
    } else {
        None
    };
    let result = show_window(
        workspace.clone(),
        choices.clone(),
        appearance.clone(),
        shortcuts.clone(),
        WindowChecks {
            duration,
            ..Default::default()
        },
    );
    let result = if result.is_ok() && rebind {
        let (screen, generation, terminal) = retained.unwrap();
        executor.block_on(async {
            terminal
                .input(TerminalInput::Write(b"echo FSTTY_WITHOUT_VIEW\r".to_vec()))
                .await?;
            wait_text(&terminal, "FSTTY_WITHOUT_VIEW").await
        })?;
        assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
        assert_eq!(generation, terminal.generation());
        executor.block_on(async {
            terminal
                .input(TerminalInput::Write(
                    b"for /L %i in (1,1,120) do @echo FSTTY_REBIND_ROW_%i\r".to_vec(),
                ))
                .await?;
            wait_text(&terminal, "FSTTY_REBIND_ROW_120").await
        })?;
        let viewport = {
            let mut terminal = screen.lock().unwrap();
            terminal.scroll(8);
            (
                terminal.offset(),
                terminal
                    .row(0)
                    .into_iter()
                    .map(|cell| cell.text)
                    .collect::<String>(),
                terminal.history_lines(),
            )
        };
        assert!(viewport.0 > 0);
        show_window(
            workspace.clone(),
            choices.clone(),
            appearance,
            shortcuts.clone(),
            WindowChecks {
                duration: Some(Duration::from_secs(2)),
                ..Default::default()
            },
        )?;
        assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
        assert_eq!(generation, terminal.generation());
        {
            let terminal = screen.lock().unwrap();
            // A late prompt can add history while the view is detached.
            // Preserve the logical top row, not its distance from the moving bottom.
            let history_delta = terminal.history_lines() as isize - viewport.2 as isize;
            assert_eq!(
                terminal.offset() as isize,
                viewport.0 as isize + history_delta
            );
            assert_eq!(
                terminal
                    .row(0)
                    .into_iter()
                    .map(|cell| cell.text)
                    .collect::<String>(),
                viewport.1
            );
        }
        println!("view recreation: same session, output and scroll anchor retained; output parsed without a window");
        Ok(())
    } else {
        result
    };
    let saved = executor.block_on(choices.prefs.wait());
    result?;
    saved?;
    Ok(())
}
fn smoke_appearance(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: fstty_core::shortcuts::Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    use fstty_core::{
        appearance::{Appearance, Change},
        models::{TerminalColorScheme as C, ThemePreference as T},
    };
    #[cfg(feature = "sdk-next")]
    {
        assert!(
            appearance.font_issue().is_none(),
            "bundled font registration failed: {:?}",
            appearance.font_issue()
        );
        assert_eq!(
            appearance.font_family(fstty_core::models::FontFamilyPreference::JetBrainsMono),
            slint_term::fonts::BUNDLED_FONT_FAMILY
        );
    }
    println!(
        "system application theme: dark={}",
        host.system_uses_dark_theme()
    );
    let terminal = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(wait_running(&terminal))?;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    let probe = AppearanceProbe {
        displayed: tokio::sync::watch::channel(None).0,
        done: Default::default(),
    };
    let signal = probe.clone();
    let controller = appearance.controller.clone();
    let scenario = executor.spawn(async move {
        let result = async {
            let mut displayed = signal.displayed.subscribe();
            use fstty_core::models::FontFamilyPreference as F;
            let themes = [
                T::System,
                T::Light,
                T::Dark,
                T::Terracotta,
                T::Mint,
                T::Lavender,
                T::IridescentGlass,
                T::IceGlass,
            ];
            let fonts = [
                F::Default,
                F::JetBrainsMono,
                F::CascadiaMono,
                F::CascadiaCode,
                F::Consolas,
                F::CourierNew,
                F::LucidaConsole,
                F::FiraCode,
                F::SourceCodePro,
            ];
            let cases = themes
                .into_iter()
                .enumerate()
                .map(|(index, theme)| {
                    (
                        theme,
                        if index % 2 == 0 {
                            F::Default
                        } else {
                            F::JetBrainsMono
                        },
                    )
                })
                .chain(fonts.into_iter().map(|font| (T::Light, font)));
            for (index, (theme, font)) in cases.enumerate() {
                controller.change(Change::Theme(theme), false)?;
                controller.change(Change::Font(font), false)?;
                controller.change(Change::Size(13 + (index % 3) as u8), false)?;
                controller.change(
                    Change::Colors(if index % 2 == 0 { C::Default } else { C::Nord }),
                    false,
                )?;
                controller.flush().await?;
                let expected = controller.status().value;
                tokio::time::timeout(Duration::from_secs(8), async {
                    loop {
                        if *displayed.borrow_and_update() == Some(expected) {
                            break;
                        }
                        displayed
                            .changed()
                            .await
                            .map_err(|_| io::ErrorKind::BrokenPipe)?;
                    }
                    Ok::<(), io::Error>(())
                })
                .await
                .map_err(io::Error::other)??;
            }
            Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
        }
        .await;
        signal
            .done
            .store(true, std::sync::atomic::Ordering::Release);
        result
    });
    let window = show_window(
        workspace.clone(),
        choices,
        appearance.clone(),
        shortcuts.clone(),
        WindowChecks {
            duration: Some(Duration::from_secs(30)),
            appearance: Some(probe),
            ..Default::default()
        },
    );
    let scenario = executor.block_on(scenario)?;
    window?;
    scenario.map_err(|error| io::Error::other(error.to_string()))?;
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    assert_eq!(
        Appearance::from(&host.settings()?),
        appearance.controller.status().value
    );
    println!("appearance: eight themes, nine font presets, size and manual ANSI live updates, saved settings and unchanged session passed");
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
