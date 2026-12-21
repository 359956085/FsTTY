//! Actual Win32 tray/message loop, compiled Slint callbacks and real CMD Hosts.
//! No injected OS keyboard/mouse input and no host profile changes.
use crate::{
    appearance, catalogue, lifecycle, local,
    runtime::{TerminalHandle, TerminalInput, Workspace},
    LocalShell, NativeHost, NativeWindow, TabView,
};
use fstty_backend::native::TrayEvent;
use fstty_core::{font_input::Modifiers, native_lifecycle::Phase, shortcuts::Controller};
use slint::ComponentHandle;
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
/// UI-thread acceptance observer. Production passes None; Workspace retains Session ownership.
pub trait Observer {
    fn visible(
        &self,
        ui: &NativeWindow,
        mode: &lifecycle::Ui,
        tabs: &Rc<RefCell<Vec<TabView>>>,
        keyboard: &crate::KeyHandler,
    );
    fn detached(&self, mode: &lifecycle::Runtime);
}
struct State {
    step: u8,
    started: Instant,
    after: Instant,
    terms: Vec<TerminalHandle>,
    generation: Vec<Option<u64>>,
    screens: Vec<usize>,
    window: Option<slint::Weak<NativeWindow>>,
    views: Vec<Weak<RefCell<slint_term::TerminalBinding>>>,
    top: String,
    selection: String,
    offset: usize,
    history: usize,
    output: Arc<AtomicBool>,
    data: PathBuf,
    #[cfg(windows)]
    secondary: Option<std::process::Child>,
}
#[cfg(windows)]
impl Drop for State {
    fn drop(&mut self) {
        if let Some(mut child) = self.secondary.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
#[derive(Clone)]
pub struct Probe {
    state: Rc<RefCell<State>>,
    workspace: Workspace,
    appearance: appearance::Runtime,
    executor: tokio::runtime::Handle,
}
fn top(t: &TerminalHandle) -> String {
    t.screen()
        .unwrap()
        .lock()
        .unwrap()
        .row(0)
        .into_iter()
        .map(|c| c.text)
        .collect()
}
pub(crate) fn visible_text(t: &TerminalHandle, want: &str) -> bool {
    let screen = t.screen().unwrap();
    let s = screen.lock().unwrap();
    (0..s.size().rows() as usize).any(|r| {
        s.row(r)
            .into_iter()
            .map(|c| c.text)
            .collect::<String>()
            .trim()
            == want
    })
}
fn fitted(ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>, index: usize) -> bool {
    let tabs = tabs.borrow();
    let Some(tab) = tabs.get(index) else {
        return false;
    };
    let Some(b) = &tab.binding else { return false };
    let (cw, ch) = b.borrow().cell_size();
    let Some(screen) = tab.terminal.screen() else {
        return false;
    };
    let expected = slint_term::core::TerminalSize::new(
        ((ui.get_terminal_width() - 8.) / cw).floor() as u16,
        (ui.get_terminal_height() / ch).floor() as u16,
    );
    let ready = screen.lock().unwrap().size() == expected;
    ready
}
/// Assert the very first logically fitted frame is already rasterized at the actual window DPI.
#[cfg(feature = "sdk-next")]
pub(super) fn check_first_frame_raster(
    ui: &NativeWindow,
    tabs: &Rc<RefCell<Vec<TabView>>>,
    index: usize,
) -> std::io::Result<()> {
    use slint::Model;
    let tabs = tabs.borrow();
    let tab = tabs
        .get(index)
        .ok_or_else(|| std::io::Error::other("missing raster tab"))?;
    let view = tab
        .binding
        .as_ref()
        .ok_or_else(|| std::io::Error::other("missing raster binding"))?
        .borrow();
    let screen = tab
        .terminal
        .screen()
        .ok_or_else(|| std::io::Error::other("missing raster screen"))?;
    let size = screen.lock().unwrap().size();
    let scale = ui.window().scale_factor();
    let (cw, ch) = view.cell_size();
    let width = (cw * scale).round() as u32 * u32::from(size.cols());
    let height = (ch * scale).round() as u32;
    let model = view.model();
    if model.row_count() != usize::from(size.rows()) {
        return Err(std::io::Error::other("first frame has missing rows"));
    }
    for row in 0..model.row_count() {
        let image = model
            .row_data(row)
            .ok_or_else(|| std::io::Error::other("first frame image missing"))?;
        if image.size().width != width || image.size().height != height {
            return Err(std::io::Error::other(format!(
                "first frame row {row}: image {:?}, expected {width}x{height} at DPI scale {scale}",
                image.size()
            )));
        }
    }
    eprintln!(
        "first-frame raster: scale={scale}, rows={}, image={width}x{height}, physical-size-match=true",
        model.row_count()
    );
    Ok(())
}
// Exercise each view explicitly; a never-presented background tab need not own one.
fn visit_missing_view(ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>) -> bool {
    let target = {
        tabs.borrow()
            .iter()
            .find(|tab| tab.binding.is_none())
            .map(|tab| tab.terminal.id())
    };
    if let Some(id) = target {
        ui.invoke_select_tab(id.to_string().into());
        true
    } else {
        false
    }
}
impl Probe {
    fn check_time(&self) {
        assert!(
            self.state.borrow().started.elapsed() < Duration::from_secs(75),
            "lightweight fixture timeout at step {}",
            self.state.borrow().step
        );
    }
    pub fn visible(
        &self,
        ui: &NativeWindow,
        mode: &lifecycle::Ui,
        tabs: &Rc<RefCell<Vec<TabView>>>,
        keyboard: &crate::KeyHandler,
    ) {
        self.check_time();
        let mode = mode.runtime();
        let mut s = self.state.borrow_mut();
        match s.step {
            1 => {
                assert!(
                    self.workspace.terminals().is_empty(),
                    "startup must not reconnect"
                );
                assert!(!ui.get_light_open());
                for _ in 0..2 {
                    s.terms
                        .push(self.workspace.start(local(LocalShell::Cmd, false)).unwrap());
                }
                s.step = 2;
            }
            2 => {
                if tabs.borrow().len() != 2
                    || s.terms
                        .iter()
                        .any(|t| !matches!(t.snapshot().phase, crate::Phase::Running))
                {
                    return;
                }
                if visit_missing_view(ui, tabs) {
                    return;
                }
                for t in &s.terms {
                    t.try_input(TerminalInput::Write(
                        b"for /L %i in (1,1,120) do @echo FSTTY_LIGHT_ROW_%i\r".to_vec(),
                    ))
                    .unwrap();
                }
                s.after = Instant::now();
                s.step = 3;
            }
            3 => {
                if s.after.elapsed() < Duration::from_millis(250)
                    || !visible_text(&s.terms[0], "FSTTY_LIGHT_ROW_120")
                {
                    return;
                }
                ui.invoke_select_tab(s.terms[0].id().to_string().into());
                ui.invoke_list_query_change("CMD".into());
                ui.set_list_query("CMD".into());
                ui.invoke_light_enter();
                assert_eq!(mode.phase(), Phase::Confirming);
                assert!(keyboard(ui, "Escape", Modifiers::default(), false, false));
                assert_eq!(mode.phase(), Phase::Normal);
                assert!(keyboard(ui, "Escape", Modifiers::default(), true, false));
                std::fs::create_dir(s.data.join("lightweight-mode.v1.json.tmp")).unwrap();
                ui.invoke_light_enter();
                assert!(
                    keyboard(ui, "KeyN", Modifiers::default(), false, false),
                    "dialog must consume unrelated terminal keys"
                );
                s.step = 13;
            }
            13 => {
                if !capture(ui, "confirm") {
                    return;
                }
                ui.invoke_light_confirm(true);
                s.step = 4;
            }
            4 => {
                if mode.phase() != Phase::Normal || mode.error().is_none() || !fitted(ui, tabs, 0) {
                    return;
                }
                let disk =
                    std::fs::read_to_string(s.data.join("lightweight-mode.v1.json")).unwrap();
                assert!(disk.contains("\"active\": false"));
                assert!(!mode.suppress());
                if !capture(ui, "save-failure") {
                    return;
                }
                std::fs::remove_dir(s.data.join("lightweight-mode.v1.json.tmp")).unwrap();
                ui.invoke_light_enter();
                ui.invoke_light_confirm(true);
                let screen = s.terms[0].screen().unwrap();
                {
                    let mut t = screen.lock().unwrap();
                    t.scroll(8);
                    s.offset = t.offset();
                    s.history = t.history_lines();
                }
                assert!(s.offset > 0);
                s.top = top(&s.terms[0]);
                let views = tabs.borrow();
                let b = views[0].binding.as_ref().unwrap();
                b.borrow_mut().action(slint_term::Shortcut::SelectAll);
                s.selection = screen.lock().unwrap().selection().unwrap();
                s.views = views
                    .iter()
                    .map(|t| Rc::downgrade(t.binding.as_ref().unwrap()))
                    .collect();
                s.window = Some(ui.as_weak());
                s.generation = s.terms.iter().map(|t| t.generation()).collect();
                s.screens = s
                    .terms
                    .iter()
                    .map(|t| Arc::as_ptr(&t.screen().unwrap()) as usize)
                    .collect();
                s.step = 5;
            }
            7 => {
                #[cfg(windows)]
                if let Some(child) = s.secondary.as_mut() {
                    let Some(status) = child.try_wait().unwrap() else {
                        return;
                    };
                    assert!(status.success(), "secondary exited with {status}");
                    s.secondary = None;
                    assert!(visible_text(&s.terms[1], "FSTTY_LIGHT_DETACHED_OUTPUT"));
                    println!("Secondary launch restored both live CMD sessions");
                }
                if tabs.borrow().len() != 2 {
                    return;
                }
                if visit_missing_view(ui, tabs) {
                    return;
                }
                if ui.get_active_tab() != 0 {
                    ui.invoke_select_tab(s.terms[0].id().to_string().into());
                    return;
                }
                if !fitted(ui, tabs, 0) {
                    return;
                }
                assert_eq!(ui.get_active_tab(), 0);
                assert_eq!(ui.get_list_query().as_str(), "CMD");
                assert_eq!(self.appearance.controller.status().value.size, 13);
                for (i, t) in s.terms.iter().enumerate() {
                    assert_eq!(t.generation(), s.generation[i]);
                    assert_eq!(Arc::as_ptr(&t.screen().unwrap()) as usize, s.screens[i]);
                    assert!(self.workspace.terminals()[i].same_instance(t));
                }
                let screen = s.terms[0].screen().unwrap();
                let t = screen.lock().unwrap();
                assert_eq!(
                    t.offset() as isize,
                    s.offset as isize + t.history_lines() as isize - s.history as isize
                );
                assert_eq!(t.selection().as_deref(), Some(s.selection.as_str()));
                drop(t);
                assert_eq!(top(&s.terms[0]), s.top);
                assert!(mode.error().is_none());
                #[cfg(feature = "sdk-next")]
                check_first_frame_raster(ui, tabs, 0).unwrap();
                if !capture(ui, "restored") {
                    return;
                }
                assert!(mode.suppress());
                s.window = Some(ui.as_weak());
                s.views = tabs
                    .borrow()
                    .iter()
                    .map(|t| Rc::downgrade(t.binding.as_ref().unwrap()))
                    .collect();
                self.appearance.controller.adjust_size(2).unwrap();
                ui.invoke_light_enter();
                assert_ne!(mode.phase(), Phase::Confirming);
                s.step = 8;
            }
            9 => {
                if mode.phase() != Phase::Normal || mode.error().is_none() {
                    return;
                }
                assert!(!ui.get_light_enabled());
                assert_eq!(self.workspace.terminals().len(), 2);
                if !capture(ui, "restore-save-failure") {
                    return;
                }
                std::fs::remove_dir(s.data.join("lightweight-mode.v1.json.tmp")).unwrap();
                mode.signal(TrayEvent::Restore).unwrap();
                s.step = 10;
            }
            10 => {
                if mode.phase() != Phase::Normal || mode.error().is_some() {
                    return;
                }
                assert!(ui.get_light_enabled());
                assert_eq!(ui.get_active_tab(), 0);
                ui.invoke_light_enter();
                assert_ne!(mode.phase(), Phase::Confirming);
                s.step = 11;
            }
            _ => {}
        }
    }
    pub fn detached(&self, mode: &lifecycle::Runtime) {
        self.check_time();
        let mut s = self.state.borrow_mut();
        match s.step {
            0 if mode.phase() == Phase::Detached => {
                assert!(self.workspace.terminals().is_empty());
                assert!(mode.available());
                mode.signal(TrayEvent::Restore).unwrap();
                mode.signal(TrayEvent::Restore).unwrap();
                s.step = 1;
            }
            5 if mode.phase() == Phase::Detached => {
                assert!(
                    s.window.as_ref().unwrap().upgrade().is_none(),
                    "main component must be destroyed"
                );
                assert!(
                    s.views.iter().all(|v| v.upgrade().is_none()),
                    "bindings/images must be released"
                );
                let t = s.terms[1].clone();
                let done = s.output.clone();
                self.executor.spawn(async move {
                    t.input(TerminalInput::Write(
                        b"echo FSTTY_LIGHT_DETACHED_OUTPUT\r".to_vec(),
                    ))
                    .await
                    .unwrap();
                    crate::wait_text(&t, "FSTTY_LIGHT_DETACHED_OUTPUT")
                        .await
                        .unwrap();
                    done.store(true, Ordering::Release);
                });
                s.step = 6;
            }
            6 if s.output.load(Ordering::Acquire) => {
                assert_eq!(mode.phase(), Phase::Detached);
                // No tray fallback here on Windows: only a second process may
                // wake this live workspace after its views have been destroyed.
                #[cfg(windows)]
                {
                    s.secondary = Some(
                        std::process::Command::new(std::env::current_exe().unwrap())
                            .arg("--data-dir")
                            .arg(&s.data)
                            .spawn()
                            .unwrap(),
                    );
                }
                #[cfg(not(windows))]
                mode.signal(TrayEvent::Restore).unwrap();
                s.after = Instant::now();
                s.step = 7;
            }
            8 if mode.phase() == Phase::Detached => {
                assert!(s.window.as_ref().unwrap().upgrade().is_none());
                assert!(s.views.iter().all(|v| v.upgrade().is_none()));
                let settings = std::fs::read_to_string(s.data.join("settings.v1.json")).unwrap();
                assert!(settings.contains("\"terminalFontSize\": 15"));
                std::fs::create_dir(s.data.join("lightweight-mode.v1.json.tmp")).unwrap();
                mode.signal(TrayEvent::Restore).unwrap();
                s.step = 9;
            }
            11 if mode.phase() == Phase::Detached => {
                mode.signal(TrayEvent::Exit).unwrap();
                s.step = 12;
            }
            _ => {}
        }
    }
}
impl Observer for Probe {
    fn visible(
        &self,
        ui: &NativeWindow,
        mode: &lifecycle::Ui,
        tabs: &Rc<RefCell<Vec<TabView>>>,
        keyboard: &crate::KeyHandler,
    ) {
        Probe::visible(self, ui, mode, tabs, keyboard);
    }
    fn detached(&self, mode: &lifecycle::Runtime) {
        Probe::detached(self, mode);
    }
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: Controller,
    instance: Rc<fstty_backend::native::DesktopInstance>,
) -> Result<(), Box<dyn std::error::Error>> {
    executor.block_on(host.save_lightweight_preferences(true, false))?;
    let data = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|a| a[0] == "--data-dir")
        .map(|a| PathBuf::from(&a[1]))
        .unwrap();
    let probe = Probe {
        state: Rc::new(RefCell::new(State {
            step: 0,
            started: Instant::now(),
            after: Instant::now(),
            terms: vec![],
            generation: vec![],
            screens: vec![],
            window: None,
            views: vec![],
            top: String::new(),
            selection: String::new(),
            offset: 0,
            history: 0,
            output: Default::default(),
            data,
            #[cfg(windows)]
            secondary: None,
        })),
        workspace: workspace.clone(),
        appearance: appearance.clone(),
        executor: executor.handle().clone(),
    };
    let mode = lifecycle::Runtime::new(
        host.clone(),
        workspace.clone(),
        appearance.clone(),
        shortcuts.clone(),
        choices.clone(),
        executor.handle().clone(),
    )?;
    lifecycle::run_windows(
        workspace,
        choices,
        appearance,
        shortcuts,
        mode.with_instance(instance),
        Some(Rc::new(probe.clone())),
    )?;
    assert_eq!(probe.state.borrow().step, 12);
    assert_eq!(host.lightweight_preferences()?, (true, true));
    println!("lightweight: actual Win32 tray roundtrip; tray-only startup without reconnect; compiled confirm/cancel/key isolation; atomic-save failure keeps window; flushed appearance; destroyed main window and TerminalBindings; real CMD output with no view; same session/screen/generation/order/active/query/scroll/selection after restore; duplicate restore; suppressed entry; failed restore stays reachable and retries; detached exit. Physical tray clicks/Explorer restart/DPI remain pending.");
    Ok(())
}
fn capture(ui: &NativeWindow, name: &str) -> bool {
    let Some(dir) = std::env::var_os("FSTTY_NATIVE_CAPTURE_DIR") else {
        return true;
    };
    let Ok(image) = ui.window().take_snapshot() else {
        return false;
    };
    let (w, h) = (image.width(), image.height());
    let mut out = vec![];
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + w * h * 4).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for p in image.as_bytes().chunks_exact(4) {
        out.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        PathBuf::from(dir).join(format!(
            "lightweight-{name}-{}.bmp",
            if ui.get_settings_english() {
                "en"
            } else {
                "zh"
            }
        )),
        out,
    )
    .unwrap();
    true
}
