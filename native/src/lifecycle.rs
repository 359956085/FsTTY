//! App-owned native lifecycle. No SDK session is closed by a view transition.
use crate::{appearance, catalogue, preferences, runtime::Workspace, NativeWindow};
use fstty_backend::native::{DesktopInstance, NativeHost, NativeTray, TrayEvent};
use fstty_core::{
    models::{WorkspaceSession, WorkspaceSessionGroup},
    native_lifecycle::{Phase, State},
    session_editor::Action,
};
use slint::{ComponentHandle, Model};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
#[derive(Clone, Copy)]
struct Rect {
    width: u32,
    height: u32,
    x: i32,
    y: i32,
}
#[derive(Clone)]
struct View {
    active: Option<String>,
    order: Vec<String>,
    query: String,
    favorites: bool,
    selected: String,
    scroll: f32,
    settings: bool,
    settings_page: i32,
    rect: Rect,
    maximized: bool,
}
#[derive(Clone)]
pub struct Runtime {
    core: Arc<Mutex<State>>,
    instance: Option<Rc<DesktopInstance>>,
    tray: Rc<RefCell<Option<NativeTray>>>,
    available: Rc<Cell<bool>>,
    tray_error: Rc<RefCell<Option<String>>>,
    view: Rc<RefCell<Option<View>>>,
    normal_rect: Rc<Cell<Option<Rect>>>,
    known: Rc<RefCell<Vec<String>>>,
    host: NativeHost,
    workspace: Workspace,
    appearance: appearance::Runtime,
    shortcuts: fstty_core::shortcuts::Controller,
    choices: Rc<catalogue::Runtime>,
    executor: tokio::runtime::Handle,
    dirty: Arc<AtomicBool>,
}
pub fn keys(groups: &[WorkspaceSessionGroup]) -> Vec<String> {
    groups
        .iter()
        .flat_map(|g| g.sessions.iter())
        .map(|s| match s {
            WorkspaceSession::Ssh(s) => format!("ssh:{}", s.id),
            WorkspaceSession::Local(s) => format!("local:{}", s.id),
        })
        .collect()
}
struct Completion {
    core: Arc<Mutex<State>>,
    token: u64,
    prepare: Option<bool>,
    done: bool,
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.done {
            let mut s = self.core.lock().unwrap();
            if let Some(old) = self.prepare {
                s.prepared(self.token, Err("轻量模式准备被中断".into()), old);
            } else {
                s.restored(self.token, Some("轻量恢复被中断".into()));
            }
        }
    }
}
impl Runtime {
    pub fn new(
        host: NativeHost,
        workspace: Workspace,
        appearance: appearance::Runtime,
        shortcuts: fstty_core::shortcuts::Controller,
        choices: Rc<catalogue::Runtime>,
        executor: tokio::runtime::Handle,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let (active, suppress) = host.lightweight_preferences()?;
        let tray = NativeTray::new(appearance.language == fstty_core::models::Language::EnUs);
        let available = tray.is_ok();
        let error = tray.as_ref().err().map(|e| e.to_string());
        let this = Self {
            core: Arc::new(Mutex::new(State::new(active, suppress))),
            instance: None,
            tray: Rc::new(RefCell::new(tray.ok())),
            available: Rc::new(Cell::new(available)),
            tray_error: Rc::new(RefCell::new(error)),
            view: Default::default(),
            normal_rect: Default::default(),
            known: Rc::new(RefCell::new(keys(&choices.sessions.status().groups))),
            host,
            workspace,
            appearance,
            shortcuts,
            choices,
            executor,
            dirty: Arc::new(AtomicBool::new(false)),
        };
        if active && !available {
            this.restore();
        }
        Ok(this)
    }
    pub fn with_instance(mut self, instance: Rc<DesktopInstance>) -> Self {
        self.instance = Some(instance);
        self
    }
    pub fn phase(&self) -> Phase {
        self.core.lock().unwrap().phase
    }
    pub fn error(&self) -> Option<String> {
        self.core
            .lock()
            .unwrap()
            .error
            .clone()
            .or_else(|| self.tray_error.borrow().clone())
    }
    pub fn available(&self) -> bool {
        self.available.get()
    }
    pub fn suppress(&self) -> bool {
        self.core.lock().unwrap().suppress
    }
    pub fn exit(&self) {
        if self.choices.installing_update() {
            return;
        }
        self.core.lock().unwrap().exit();
    }
    pub fn window_failed(&self, error: String) {
        self.core.lock().unwrap().window_failed(error);
    }
    pub fn observe(&self, ui: &NativeWindow) {
        if !ui.window().is_maximized() && !ui.window().is_minimized() {
            let size = ui.window().size();
            let p = ui.window().position();
            if size.width > 0 && size.height > 0 {
                self.normal_rect.set(Some(Rect {
                    width: size.width,
                    height: size.height,
                    x: p.x,
                    y: p.y,
                }));
            }
        }
    }
    fn capture(&self, ui: &NativeWindow) {
        self.observe(ui);
        self.choices.window.observe(ui, true);
        self.choices.layout.observe(ui, &self.workspace, true);
        let rect = self.normal_rect.get().unwrap_or_else(|| {
            let size = ui.window().size();
            let p = ui.window().position();
            Rect {
                width: size.width,
                height: size.height,
                x: p.x,
                y: p.y,
            }
        });
        let panes = ui.get_panes();
        let order = panes.iter().map(|p| p.key.to_string()).collect::<Vec<_>>();
        *self.view.borrow_mut() = Some(View {
            active: order.get(ui.get_active_tab() as usize).cloned(),
            order,
            query: ui.get_list_query().to_string(),
            favorites: ui.get_list_favorites(),
            selected: ui.get_list_selected().to_string(),
            scroll: ui.get_list_scroll_y(),
            settings: ui.get_settings_open(),
            settings_page: ui.get_settings_page(),
            rect,
            maximized: ui.window().is_maximized(),
        });
        *self.known.borrow_mut() = keys(&self.choices.sessions.status().groups);
    }
    pub fn apply_view(&self, ui: &NativeWindow) {
        let Some(v) = self.view.borrow().clone() else {
            return;
        };
        ui.window()
            .set_size(slint::PhysicalSize::new(v.rect.width, v.rect.height));
        crate::window_preferences::set_visible_position(
            ui,
            fstty_core::window_preferences::Bounds {
                width: v.rect.width,
                height: v.rect.height,
                x: v.rect.x,
                y: v.rect.y,
            },
        );
        ui.window().set_maximized(v.maximized);
        ui.invoke_list_query_change(v.query.clone().into());
        ui.set_list_query(v.query.into());
        ui.invoke_list_filter_change(v.favorites);
        ui.set_list_favorites(v.favorites);
        ui.set_list_selected(v.selected.into());
        ui.set_list_scroll_y(v.scroll);
        let live = self
            .workspace
            .terminals()
            .iter()
            .map(|t| t.id().to_string())
            .collect::<Vec<_>>();
        let removed = v
            .order
            .iter()
            .filter(|id| !live.contains(id))
            .cloned()
            .collect::<Vec<_>>();
        let selected = fstty_core::workspace_actions::selection_after_close(
            &v.order,
            v.active.as_deref().unwrap_or(""),
            &removed,
        )
        .or_else(|| live.first().cloned());
        if let Some(id) = selected {
            ui.invoke_select_tab(id.into());
        }
        ui.set_settings_page(v.settings_page);
        if v.settings {
            ui.invoke_settings_toggle(true);
        }
    }
    fn allowed(&self, ui: &NativeWindow) -> bool {
        self.available()
            && !self.choices.installing_update()
            && self.phase() == Phase::Normal
            && !self.dirty.load(Ordering::Acquire)
            && !(ui.get_policy_open()
                || (ui.get_config_open() || ui.get_agent_open() || ui.get_agent_writing()))
            && !ui.get_file_edit_open()
            && !ui.get_upload_open()
            && !ui.get_permission_open()
            && !ui.get_file_menu_open()
            && !ui.get_files_drag_held()
            && !ui.get_files_local_hover()
            && !self.choices.files.choosing_download()
            && !self.choices.files.edits.status().busy
            && !ui.get_about_history_open()
            && !ui.get_credentials_open()
            && !self.choices.credentials.status().busy
            && ui.get_manage_confirm() < 0
            && !ui.get_manage_busy()
            && !ui.get_editor_open()
            && !ui.get_group_open()
            && !ui.get_context_open()
            && !ui.get_work_menu_open()
            && !ui.get_history_open()
            && !ui.get_shortcuts_saving()
            && ui.get_recording_action() < 0
            && !self.choices.sessions.status().busy
            && !self.choices.sessions.status().stale
            && !self.choices.desktop.status().busy
    }
    pub fn enter(&self, ui: &NativeWindow) {
        if !self.allowed(ui) {
            return;
        }
        if ui.get_settings_open() {
            if preferences::parse_size(&ui.get_settings_size_text()).is_err() {
                self.core.lock().unwrap().error =
                    Some("终端字号无效，请先修正后再进入轻量模式".into());
                return;
            }
            ui.invoke_size_commit(ui.get_settings_size_text());
        }
        self.capture(ui);
        let old = self.suppress();
        let ticket = self.core.lock().unwrap().enter();
        if let Some(t) = ticket {
            self.prepare(t, old);
        }
    }
    pub fn confirm(&self, ui: &NativeWindow, skip: bool) {
        if self.phase() != Phase::Confirming {
            return;
        }
        self.capture(ui);
        let old = self.suppress();
        let ticket = self.core.lock().unwrap().prepare(skip);
        if let Some(t) = ticket {
            self.prepare(t, old);
        }
    }
    pub fn cancel(&self) {
        self.core.lock().unwrap().cancel();
    }
    fn prepare(&self, token: u64, old: bool) {
        let core = self.core.clone();
        let host = self.host.clone();
        let saves = pending_writes(&self.choices, &self.appearance, &self.shortcuts);
        let suppress = self.suppress();
        self.executor.spawn(async move {
            let mut done = Completion {
                core: core.clone(),
                token,
                prepare: Some(old),
                done: false,
            };
            let result = async {
                saves.await?;
                host.save_lightweight_preferences(true, suppress).await
            }
            .await
            .map_err(|e: fstty_core::models::AppError| e.to_string());
            core.lock().unwrap().prepared(token, result, old);
            done.done = true;
        });
    }
    pub fn restore(&self) {
        let token = {
            let mut s = self.core.lock().unwrap();
            if s.phase == Phase::Normal && self.dirty.load(Ordering::Acquire) {
                s.retry_restore()
            } else {
                s.restore()
            }
        };
        let Some(token) = token else { return };
        let core = self.core.clone();
        let host = self.host.clone();
        let sessions = self.choices.sessions.clone();
        let known = self.known.borrow().clone();
        let app = self.workspace.clone();
        let dirty = self.dirty.clone();
        self.executor.spawn(async move {
            let mut done = Completion {
                core: core.clone(),
                token,
                prepare: None,
                done: false,
            };
            let suppress = core.lock().unwrap().suppress;
            let result = async {
                if let Err(e) = host.save_lightweight_preferences(false, suppress).await {
                    dirty.store(true, Ordering::Release);
                    return Err(e.to_string());
                }
                dirty.store(false, Ordering::Release);
                if core.lock().unwrap().exit_pending() {
                    return Ok(());
                }
                sessions.wait().await.map_err(|e| e.to_string())?;
                sessions
                    .submit(Action::Refresh)
                    .map_err(|e| e.to_string())?;
                sessions.wait().await.map_err(|e| e.to_string())?;
                let now = keys(&sessions.status().groups);
                let removed = known
                    .into_iter()
                    .filter(|k| !now.contains(k))
                    .collect::<Vec<_>>();
                if !removed.is_empty() {
                    app.disconnect_sources(&removed, true)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            }
            .await;
            core.lock().unwrap().restored(token, result.err());
            done.done = true;
        });
    }
    /// Returns true only when the existing normal window should be raised once.
    pub fn poll(&self) -> bool {
        let mut raise = false;
        // Both the visible window and the tray-only event loop drive this path.
        // Never depend on a working tray to activate an existing normal window.
        let mut activation =
            self.instance
                .as_ref()
                .and_then(|instance| match instance.take_activation() {
                    Ok(true) => Some(TrayEvent::Restore),
                    Ok(false) => None,
                    Err(error) => {
                        self.core.lock().unwrap().error = Some(error.to_string());
                        None
                    }
                });
        loop {
            let event = activation
                .take()
                .or_else(|| self.tray.borrow().as_ref().and_then(|t| t.poll()));
            let Some(event) = event else { break };
            match event {
                TrayEvent::Restore => match self.phase() {
                    Phase::Normal if !self.dirty.load(Ordering::Acquire) => raise = true,
                    Phase::Confirming => raise = true,
                    _ => self.restore(),
                },
                TrayEvent::Exit => {
                    if self.choices.installing_update() {
                        raise = true;
                    } else if self.choices.desktop.status().busy
                        || self.choices.sessions.status().busy
                    {
                        self.core.lock().unwrap().error =
                            Some("安全确认或资料保存正在进行，请完成后退出".into());
                        raise = true;
                    } else {
                        self.exit();
                    }
                }
                TrayEvent::Unavailable(e) => {
                    self.available.set(false);
                    *self.tray_error.borrow_mut() = Some(e);
                    if matches!(self.phase(), Phase::Detached | Phase::Preparing) {
                        self.restore();
                    }
                }
            }
        }
        let queued = self.core.lock().unwrap().take_queued_restore();
        if queued {
            self.restore();
        }
        raise
    }
    pub fn signal(&self, event: TrayEvent) -> Result<(), fstty_core::models::AppError> {
        self.tray
            .borrow()
            .as_ref()
            .ok_or_else(|| fstty_core::models::AppError::Internal("托盘不可用".into()))?
            .signal(event)
    }
    pub fn wait_detached(
        &self,
        probe: Option<Rc<dyn crate::lifecycle_probe::Observer>>,
    ) -> Result<(), slint::PlatformError> {
        let timer = slint::Timer::default();
        let this = self.clone();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(16),
            move || {
                this.poll();
                if let Some(p) = &probe {
                    p.detached(&this);
                }
                if matches!(this.phase(), Phase::Normal | Phase::Exiting) {
                    let _ = slint::quit_event_loop();
                }
            },
        );
        let result = slint::run_event_loop_until_quit();
        timer.stop();
        result
    }
}
/// Snapshot only worker handles. No Slint object crosses to the executor.
pub fn pending_writes(
    choices: &catalogue::Runtime,
    appearance: &appearance::Runtime,
    shortcuts: &fstty_core::shortcuts::Controller,
) -> impl std::future::Future<Output = Result<(), fstty_core::models::AppError>> + Send + 'static {
    let appearance = appearance.controller.clone();
    let shortcuts = shortcuts.clone();
    let prefs = choices.prefs.clone();
    let general = choices.general.clone();
    let startup = choices.startup.clone();
    let mcp = choices.mcp_permissions.clone();
    let policy_files = choices.policy_files.clone();
    let transport = choices.mcp_transport.clone();
    let agent = choices.agent_setup.clone();
    let edits = choices.files.edits.clone();
    let layout = choices.layout.clone();
    let window = choices.window.clone();
    async move {
        appearance.flush().await?;
        shortcuts.wait().await?;
        prefs.wait().await?;
        general.wait().await?;
        startup.wait().await;
        mcp.wait().await;
        policy_files.wait().await;
        edits.wait().await;
        agent.wait().await;
        transport.wait().await;
        layout.flush().await?;
        window.flush().await
    }
}

#[derive(Clone)]
pub struct Ui {
    runtime: Runtime,
    held: Rc<RefCell<Option<String>>>,
    last_phase: Rc<Cell<Phase>>,
}
impl Ui {
    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    pub fn new(ui: &NativeWindow, runtime: Runtime) -> Self {
        let phase = runtime.phase();
        let this = Self {
            runtime,
            last_phase: Rc::new(Cell::new(phase)),
            held: Default::default(),
        };
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_light_enter(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_light_skip(next.runtime.suppress());
                next.runtime.enter(&ui);
                next.sync(&ui);
                if next.runtime.phase() == Phase::Confirming {
                    ui.invoke_focus_light_dialog();
                }
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_light_confirm(move |skip| {
            if let Some(ui) = weak.upgrade() {
                next.runtime.confirm(&ui, skip);
                next.sync(&ui);
            }
        });
        let next = this.clone();
        let weak = ui.as_weak();
        ui.on_light_cancel(move || {
            next.runtime.cancel();
            if let Some(ui) = weak.upgrade() {
                next.sync(&ui);
                ui.invoke_focus_light_button();
            }
        });
        this.sync(ui);
        this
    }
    pub fn key(
        &self,
        ui: &NativeWindow,
        code: &str,
        m: fstty_core::font_input::Modifiers,
        repeat: bool,
        composing: bool,
    ) -> bool {
        if repeat && self.held.borrow().as_deref() == Some(code) {
            return true;
        }
        if !repeat {
            self.held.borrow_mut().take();
        }
        match self.runtime.phase() {
            Phase::Confirming => {
                if composing {
                    return matches!(code, "Enter" | "Escape" | "Space" | "Tab");
                }
                match code {
                    "Escape" => {
                        *self.held.borrow_mut() = Some(code.into());
                        if !repeat {
                            ui.invoke_light_cancel();
                        }
                        true
                    }
                    "Tab" => {
                        ui.invoke_light_advance(m.shift);
                        true
                    }
                    "Enter" | "Space" => {
                        *self.held.borrow_mut() = Some(code.into());
                        if !repeat {
                            match ui.get_light_focused() {
                                0 => ui.invoke_light_cancel(),
                                1 => ui.invoke_light_confirm(ui.get_light_skip()),
                                _ => ui.set_light_skip(!ui.get_light_skip()),
                            }
                        }
                        true
                    }
                    _ => true,
                }
            }
            Phase::Preparing | Phase::Restoring | Phase::Detached | Phase::Exiting => true,
            _ => false,
        }
    }
    pub fn sync(&self, ui: &NativeWindow) {
        self.runtime.observe(ui);
        let raise = self.runtime.poll();
        if raise {
            use slint::winit_030::WinitWindowAccessor;
            ui.window().set_minimized(false);
            let _ = ui.show();
            ui.window().with_winit_window(|w| w.focus_window());
        }
        let phase = self.runtime.phase();
        let previous = self.last_phase.replace(phase);
        ui.set_light_open(phase == Phase::Confirming);
        ui.set_light_blocking(phase != Phase::Normal);
        ui.set_light_enabled(self.runtime.allowed(ui));
        ui.set_mode_error(self.runtime.error().unwrap_or_default().into());
        if phase == Phase::Normal
            && matches!(previous, Phase::Preparing | Phase::Restoring)
            && self.runtime.error().is_some()
        {
            ui.invoke_focus_light_button();
        }
        if matches!(phase, Phase::Detached | Phase::Exiting) {
            let _ = slint::quit_event_loop();
        }
    }
}

/// Production and acceptance share the same window destruction/recreation loop.
pub fn run_windows(
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: fstty_core::shortcuts::Controller,
    mode: Runtime,
    probe: Option<Rc<dyn crate::lifecycle_probe::Observer>>,
) -> Result<(), Box<dyn std::error::Error>> {
    loop {
        match mode.phase() {
            Phase::Normal => {
                if let Err(error) = crate::show_window(
                    workspace.clone(),
                    choices.clone(),
                    appearance.clone(),
                    shortcuts.clone(),
                    crate::WindowChecks {
                        lifecycle: Some(mode.clone()),
                        lightweight: probe.clone(),
                        ..Default::default()
                    },
                ) {
                    if !mode.available() {
                        return Err(error);
                    }
                    mode.host
                        .report_terminal_error("native window restore", &error.to_string());
                    mode.window_failed(error.to_string());
                }
            }
            Phase::Detached | Phase::Restoring => mode.wait_detached(probe.clone())?,
            Phase::Exiting => break,
            _ => {
                return Err(std::io::Error::other(
                    "native window ended before transition completed",
                )
                .into())
            }
        }
    }
    Ok(())
}
