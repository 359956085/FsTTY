//! Real approved SSH through the production window destruction/recreation and Win32 tray loop.
//! Explicit opt-in only; local stores isolated, no remote files or credential/trust overrides.
use crate::{
    appearance, catalogue, lifecycle,
    lifecycle_probe::Observer,
    runtime::{Phase as TransportPhase, TerminalHandle, TerminalInput, Workspace},
    ssh_probe::{data_directory, open_shell, top, visible_line, Confirmation},
    NativeHost, NativeWindow, TabView,
};
use fstty_backend::native::TrayEvent;
use fstty_core::{native_lifecycle::Phase, shortcuts::Controller};
use slint::ComponentHandle;
use std::{
    cell::RefCell,
    io,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Prepare,
    Seed,
    WaitSeed,
    IdleDetached,
    IdleRestored,
    BackgroundDetached,
    WaitBackground,
    BackgroundRestored,
    Bottom,
    ExitDetached,
    Done,
}
struct State {
    step: Step,
    error: Option<String>,
    window: Option<slint::Weak<NativeWindow>>,
    views: Vec<Weak<RefCell<slint_term::TerminalBinding>>>,
    offset: usize,
    history: usize,
    selection: String,
    top: String,
    records: Vec<String>,
    confirmation: Confirmation,
}
#[derive(Clone)]
pub struct Probe {
    state: Rc<RefCell<State>>,
    terminal: TerminalHandle,
    app: Workspace,
    screen: Arc<Mutex<slint_term_core::Terminal>>,
    generation: Option<u64>,
    nonce: String,
    executor: tokio::runtime::Handle,
    completion: Arc<Mutex<Option<Result<(), String>>>>,
    started: Instant,
}
fn check(ok: bool, message: &str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(message))
    }
}
impl Probe {
    fn marker(&self, phase: &str) -> String {
        format!("FSTTY_LIGHT_{}_{}", self.nonce, phase)
    }
    fn send(&self, phase: &str, prefix: &str) {
        *self.completion.lock().unwrap() = None;
        let marker = self.marker(phase);
        let tail = marker.strip_prefix("FSTTY_").unwrap();
        let command = format!("{prefix} && printf '%s%s\\n' 'FSTTY_' '{tail}'\r");
        let terminal = self.terminal.clone();
        let completion = self.completion.clone();
        let background = phase == "BACKGROUND";
        self.executor.spawn(async move {
            let result = async {
                terminal
                    .input(TerminalInput::Write(command.into_bytes()))
                    .await?;
                tokio::time::timeout(Duration::from_secs(20), async {
                    while if background {
                        terminal.snapshot().directory.as_deref() != Some("/tmp")
                    } else {
                        !visible_line(&terminal, &marker)
                    } {
                        check(
                            terminal.snapshot().phase == TransportPhase::Running,
                            "SSH stopped while waiting for output",
                        )?;
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Ok::<_, io::Error>(())
                })
                .await
                .map_err(io::Error::other)??;
                Ok::<_, io::Error>(())
            }
            .await;
            *completion.lock().unwrap() = Some(result.map_err(|e| e.to_string()));
        });
    }
    fn completed(&self) -> io::Result<bool> {
        match self.completion.lock().unwrap().as_ref() {
            None => Ok(false),
            Some(Ok(())) => Ok(true),
            Some(Err(error)) => Err(io::Error::other(error.clone())),
        }
    }
    fn identity(&self) -> io::Result<()> {
        let screen = self
            .terminal
            .screen()
            .ok_or_else(|| io::Error::other("SSH screen lost"))?;
        check(
            self.terminal.snapshot().phase == TransportPhase::Running
                && self.terminal.generation() == self.generation
                && Arc::ptr_eq(&screen, &self.screen)
                && self
                    .app
                    .terminals()
                    .iter()
                    .any(|t| t.same_instance(&self.terminal)),
            "SSH transport, runtime, screen or generation replaced",
        )?;
        check(
            self.started.elapsed() < Duration::from_secs(90),
            &format!(
                "SSH lightweight timeout at {:?}, integration={:?}",
                self.state.borrow().step,
                self.terminal.snapshot().remote_shell
            ),
        )
    }
    fn view_ready(&self, ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>) -> bool {
        let tabs = tabs.borrow();
        let Some((index, tab)) = tabs
            .iter()
            .enumerate()
            .find(|(_, t)| t.terminal.same_instance(&self.terminal))
        else {
            return false;
        };
        if ui.get_active_tab() != index as i32 {
            drop(tabs);
            ui.invoke_select_tab(self.terminal.id().to_string().into());
            return false;
        }
        let Some(view) = &tab.binding else {
            return false;
        };
        let (cw, ch) = view.borrow().cell_size();
        let expected = slint_term_core::TerminalSize::new(
            ((ui.get_terminal_width() - 8.) / cw).floor() as u16,
            (ui.get_terminal_height() / ch).floor() as u16,
        );
        self.screen.lock().unwrap().size() == expected
    }
    fn remember(&self, ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>) {
        let screen = self.screen.lock().unwrap();
        let mut state = self.state.borrow_mut();
        state.offset = screen.offset();
        state.history = screen.history_lines();
        state.selection = screen.selection().unwrap_or_default();
        drop(screen);
        state.top = top(&self.terminal);
        state.window = Some(ui.as_weak());
        state.views = tabs
            .borrow()
            .iter()
            .filter_map(|t| t.binding.as_ref().map(Rc::downgrade))
            .collect();
    }
    fn released(&self) -> io::Result<()> {
        let state = self.state.borrow();
        check(
            state.window.as_ref().is_some_and(|w| w.upgrade().is_none()),
            "main SSH window was not destroyed",
        )?;
        check(
            !state.views.is_empty() && state.views.iter().all(|v| v.upgrade().is_none()),
            "old SSH bindings/images remained alive",
        )
    }
    fn anchor(&self, grew: bool) -> io::Result<()> {
        let screen = self.screen.lock().unwrap();
        let state = self.state.borrow();
        let expected =
            state.offset as isize + screen.history_lines() as isize - state.history as isize;
        check(
            screen.offset() as isize == expected
                && screen.selection().as_deref() == Some(state.selection.as_str()),
            "SSH scroll anchor or selection changed during window recreation",
        )?;
        if grew {
            check(
                screen.history_lines() > state.history,
                "no SSH output was parsed without a view",
            )?;
        } else {
            check(
                screen.history_lines() == state.history,
                "unexpected idle SSH history change",
            )?;
        }
        drop(screen);
        check(
            top(&self.terminal) == state.top,
            "SSH top line changed during window recreation",
        )
    }
    fn record(&self, name: &str, mode: &lifecycle::Runtime, released: bool) -> io::Result<()> {
        let screen = self.screen.lock().unwrap();
        let output = self
            .terminal
            .output_stats()
            .ok_or_else(|| io::Error::other("output stats missing"))?;
        self.state.borrow_mut().records.push(format!(
            "{name}\t{:?}\t{:?}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            mode.phase(),
            self.terminal.snapshot().phase,
            screen.view_epoch(),
            screen.history_lines(),
            screen.offset(),
            usize::from(released),
            screen.selection().map_or(0, |s| s.chars().count()),
            output.queued_bytes,
            output.peak_queued_bytes,
            output.accepted_bytes
        ));
        Ok(())
    }
    fn fail(&self, mode: &lifecycle::Runtime, error: io::Error, ui: Option<&NativeWindow>) {
        self.state.borrow_mut().error = Some(error.to_string());
        if let Some(ui) = ui {
            crate::workspace_probe::capture(ui, "ssh-light-failure");
        }
        mode.exit();
    }
    fn visible_step(
        &self,
        ui: &NativeWindow,
        mode: &lifecycle::Runtime,
        tabs: &Rc<RefCell<Vec<TabView>>>,
    ) -> io::Result<()> {
        self.identity()?;
        if !self.view_ready(ui, tabs) {
            return Ok(());
        }
        let step = self.state.borrow().step;
        match step {
            Step::Prepare => {
                if !self.completed()? {
                    return Ok(());
                }
                let ready = self
                    .state
                    .borrow_mut()
                    .confirmation
                    .poll(ui, &self.terminal)?;
                if ready {
                    self.state.borrow_mut().step = Step::Seed;
                }
            }
            Step::Seed => {
                let command=format!("test \"$$\" = \"$FSTTY_M2_PID\" && printf 'FSTTY_LIGHT_{}_SEED_%03d 中文\\n' {{1..120}}",self.nonce);
                self.send("SEED", &command);
                self.state.borrow_mut().step = Step::WaitSeed;
            }
            Step::WaitSeed => {
                if !self.completed()? {
                    return Ok(());
                }
                check(
                    mode.available() && mode.phase() == Phase::Normal,
                    "actual Win32 tray unavailable",
                )?;
                {
                    let mut screen = self.screen.lock().unwrap();
                    screen.scroll(8);
                    screen.select((0, 0), (12, 1));
                    check(screen.offset() > 0, "SSH history not scrollable")?;
                }
                ui.invoke_list_query_change("ssh-light-probe".into());
                ui.set_list_query("ssh-light-probe".into());
                self.remember(ui, tabs);
                if !crate::workspace_probe::capture(ui, "ssh-light-before-idle") {
                    return Ok(());
                }
                self.record("before-idle", mode, false)?;
                ui.invoke_light_enter();
                check(
                    mode.phase() == Phase::Confirming,
                    "first SSH lightweight entry must ask for confirmation",
                )?;
                ui.invoke_light_confirm(true);
                self.state.borrow_mut().step = Step::IdleDetached;
            }
            Step::IdleRestored => {
                self.released()?;
                self.anchor(false)?;
                check(
                    ui.get_list_query().as_str() == "ssh-light-probe",
                    "restored SSH list state lost",
                )?;
                crate::lifecycle_probe::check_first_frame_raster(
                    ui,
                    tabs,
                    ui.get_active_tab() as usize,
                )?;
                if !crate::workspace_probe::capture(ui, "ssh-light-idle-restored") {
                    return Ok(());
                }
                self.record("idle-restored", mode, false)?;
                self.remember(ui, tabs);
                check(
                    self.terminal.snapshot().directory.as_deref() != Some("/tmp"),
                    "background directory oracle already satisfied",
                )?;
                ui.invoke_light_enter();
                check(
                    mode.phase() != Phase::Confirming,
                    "suppressed SSH entry asked twice",
                )?;
                self.state.borrow_mut().step = Step::BackgroundDetached;
            }
            Step::BackgroundRestored => {
                self.released()?;
                self.anchor(true)?;
                check(
                    ui.get_list_query().as_str() == "ssh-light-probe",
                    "background restore lost list state",
                )?;
                crate::lifecycle_probe::check_first_frame_raster(
                    ui,
                    tabs,
                    ui.get_active_tab() as usize,
                )?;
                if !crate::workspace_probe::capture(ui, "ssh-light-background-restored") {
                    return Ok(());
                }
                self.record("background-restored", mode, false)?;
                self.screen.lock().unwrap().scroll_bottom();
                self.state.borrow_mut().step = Step::Bottom;
            }
            Step::Bottom => {
                check(
                    visible_line(&self.terminal, &self.marker("BACKGROUND")),
                    "real SSH background completion marker absent",
                )?;
                if !crate::workspace_probe::capture(ui, "ssh-light-background-bottom") {
                    return Ok(());
                }
                self.record("background-bottom", mode, false)?;
                self.remember(ui, tabs);
                ui.invoke_light_enter();
                check(
                    mode.phase() != Phase::Confirming,
                    "detached exit preparation asked twice",
                )?;
                self.state.borrow_mut().step = Step::ExitDetached;
            }
            _ => {}
        }
        Ok(())
    }
    fn detached_step(&self, mode: &lifecycle::Runtime) -> io::Result<()> {
        self.identity()?;
        let step = self.state.borrow().step;
        match step {
            Step::IdleDetached if mode.phase() == Phase::Detached => {
                self.released()?;
                self.anchor(false)?;
                self.record("idle-detached", mode, true)?;
                self.state.borrow_mut().step = Step::IdleRestored;
                mode.signal(TrayEvent::Restore).map_err(io::Error::other)?;
                mode.signal(TrayEvent::Restore).map_err(io::Error::other)?;
            }
            Step::BackgroundDetached if mode.phase() == Phase::Detached => {
                self.released()?;
                self.record("background-detached", mode, true)?;
                let command=format!("test \"$$\" = \"$FSTTY_M2_PID\" && cd /tmp && printf 'FSTTY_LIGHT_{}_BACKGROUND_%03d 中文\\n' {{1..120}}",self.nonce);
                self.send("BACKGROUND", &command);
                self.state.borrow_mut().step = Step::WaitBackground;
            }
            Step::WaitBackground => {
                if !self.completed()? {
                    return Ok(());
                }
                self.released()?;
                self.anchor(true)?;
                self.record("detached-output", mode, true)?;
                self.state.borrow_mut().step = Step::BackgroundRestored;
                mode.signal(TrayEvent::Restore).map_err(io::Error::other)?;
                mode.signal(TrayEvent::Restore).map_err(io::Error::other)?;
            }
            Step::ExitDetached if mode.phase() == Phase::Detached => {
                self.released()?;
                self.record("exit-detached", mode, true)?;
                self.state.borrow_mut().step = Step::Done;
                mode.signal(TrayEvent::Exit).map_err(io::Error::other)?;
            }
            _ => {}
        }
        Ok(())
    }
}
impl Observer for Probe {
    fn visible(
        &self,
        ui: &NativeWindow,
        mode: &lifecycle::Ui,
        tabs: &Rc<RefCell<Vec<TabView>>>,
        _: &crate::KeyHandler,
    ) {
        if let Err(error) = self.visible_step(ui, mode.runtime(), tabs) {
            self.fail(mode.runtime(), error, Some(ui));
        }
    }
    fn detached(&self, mode: &lifecycle::Runtime) {
        if let Err(error) = self.detached_step(mode) {
            self.fail(mode, error, None);
        }
    }
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    appearance: appearance::Runtime,
    shortcuts: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let data: PathBuf = data_directory()?;
    let (app, terminal) = open_shell(executor, host)?;
    let screen = terminal.screen().unwrap();
    let probe = Probe {
        state: Rc::new(RefCell::new(State {
            step: Step::Prepare,
            error: None,
            window: None,
            views: vec![],
            offset: 0,
            history: 0,
            selection: String::new(),
            top: String::new(),
            records: vec![],
            confirmation: Confirmation::default(),
        })),
        terminal: terminal.clone(),
        app: app.clone(),
        screen: screen.clone(),
        generation: terminal.generation(),
        nonce: uuid::Uuid::new_v4().simple().to_string(),
        executor: executor.handle().clone(),
        completion: Default::default(),
        started: Instant::now(),
    };
    let result = (|| {
        let choices =
            catalogue::Runtime::new(host, vec![], executor.handle().clone(), app.clone(), None)?;
        let entered = (|| {
            executor.block_on(host.save_lightweight_preferences(false, false))?;
            let mode = lifecycle::Runtime::new(
                host.clone(),
                app.clone(),
                appearance.clone(),
                shortcuts.clone(),
                choices.clone(),
                executor.handle().clone(),
            )?;
            check(mode.available(), "real Win32 tray required")?;
            probe.send("PREPARED", "HISTFILE=/dev/null; FSTTY_M2_PID=$$");
            lifecycle::run_windows(
                &app,
                choices.clone(),
                appearance,
                shortcuts,
                mode,
                Some(Rc::new(probe.clone())),
            )
        })();
        executor.block_on(choices.desktop.shutdown());
        executor.block_on(choices.history.management.shutdown());
        let window = executor.block_on(choices.window.shutdown());
        let layout = executor.block_on(choices.layout.shutdown());
        let sessions = executor.block_on(choices.sessions.shutdown());
        let prefs = executor.block_on(choices.prefs.shutdown());
        entered?;
        window?;
        layout?;
        sessions?;
        prefs?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })();
    let cleanup = executor.block_on(app.shutdown());
    let mut report=String::from("phase\tlifecycle\ttransport\tview_epoch\thistory_rows\tscroll_offset\told_views_released\tselected_chars\tqueued_bytes\tpeak_queued_bytes\taccepted_bytes\n");
    report.push_str(&probe.state.borrow().records.join("\n"));
    report.push('\n');
    std::fs::write(data.join("ssh-lightweight.tsv"), report)?;
    result?;
    cleanup?;
    if let Some(error) = &probe.state.borrow().error {
        return Err(error.clone().into());
    }
    check(
        probe.state.borrow().step == Step::Done,
        "SSH lightweight roundtrip incomplete",
    )?;
    executor.block_on(terminal.closed())?;
    check(
        terminal.generation() == probe.generation
            && Arc::ptr_eq(&screen, &terminal.screen().unwrap()),
        "closed SSH observer lost original generation/screen",
    )?;
    let history = executor.block_on(host.list_command_history(probe.nonce.clone(), None))?;
    check(
        history
            .entries
            .iter()
            .filter(|e| e.command.contains("SEED_%03d"))
            .count()
            == 1
            && history
                .entries
                .iter()
                .filter(|e| e.command.contains("BACKGROUND_%03d"))
                .count()
                == 1,
        "seed/background SSH history counts differ",
    )?;
    eprintln!(
        "SSH confirmation totals: attempts={}, rejections={}",
        probe.state.borrow().confirmation.attempts(),
        probe.state.borrow().confirmation.rejections()
    );
    println!("Real SSH/Broker lightweight: idle and background Win32 tray roundtrips; main windows and bindings destroyed, same SSH shell PID/runtime/screen/generation; 120 seed + 120 no-window Unicode rows, anchored scroll/selection, cwd /tmp, duplicate restore, list state, background marker and distinct history records; detached Exit awaited. integration confirmations={}. Compiled callbacks/signalled actual tray queue; physical tray clicks, IME/UAC/DPI remain pending.",probe.state.borrow().confirmation.attempts());
    Ok(())
}
