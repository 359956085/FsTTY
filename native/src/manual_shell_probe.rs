//! Actual unmarked Git Bash/ConPTY + Slint callbacks. Not external SSH or physical input acceptance.
use crate::{
    appearance, catalogue,
    runtime::{Open, Phase, TerminalHandle, TerminalInput, Workspace},
    shell_probe::ShellHost,
    KeyHandler, NativeHost, NativeWindow, WindowChecks,
};
use fstty_core::{font_input::Modifiers, remote_shell::Status, shortcuts::Controller};
use slint::ComponentHandle;
use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
#[derive(Clone)]
pub struct Probe {
    step: Rc<Cell<u8>>,
    delay: Rc<Cell<u8>>,
    done: Rc<Cell<bool>>,
    terminal: TerminalHandle,
    other: uuid::Uuid,
    app: Workspace,
    host: Arc<ShellHost>,
    executor: tokio::runtime::Handle,
    completed: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    destination: String,
}
impl Probe {
    fn send(&self, command: String, marker: &'static str) {
        self.completed.store(false, Ordering::Release);
        let t = self.terminal.clone();
        let completed = self.completed.clone();
        let error = self.error.clone();
        let host = self.host.clone();
        self.executor.spawn(async move {
            let result = async {
                t.input(TerminalInput::Write(format!("{command}\r").into_bytes()))
                    .await?;
                crate::wait_text(&t, marker).await?;
                tokio::time::sleep(Duration::from_millis(150)).await;
                Ok::<_, std::io::Error>(())
            }
            .await;
            if let Err(e) = result {
                let rows = t.screen().map(|s| {
                    let s = s.lock().unwrap();
                    (0..s.size().rows() as usize)
                        .map(|y| s.row(y).into_iter().map(|c| c.text).collect::<String>())
                        .collect::<Vec<_>>()
                });
                *error.lock().unwrap() = Some(format!(
                    "{marker}: {e}; phase={:?}; rows={rows:?}; inputs={:?}",
                    t.snapshot().phase,
                    host.input_trace()
                ));
            }
            completed.store(true, Ordering::Release);
        });
    }
    pub fn tick(&self, ui: &NativeWindow, key: &KeyHandler, app: &Workspace) {
        assert!(app
            .terminals()
            .iter()
            .any(|t| t.same_instance(&self.terminal)));
        if self.delay.get() > 0 {
            self.delay.set(self.delay.get() - 1);
            return;
        }
        let error = self.error.lock().unwrap().clone();
        if let Some(error) = error {
            eprintln!("{error}");
            crate::workspace_probe::capture(ui, "shell-manual-failure");
            let _ = slint::quit_event_loop();
            return;
        }
        let mods = Modifiers::default();
        match self.step.get() {
            0 => {
                if self.terminal.snapshot().remote_shell != Status::TimedOut {
                    return;
                }
                assert_eq!(self.host.hook_count(), 0);
                if ui.get_active_tab() != 0 {
                    ui.invoke_select_tab(self.terminal.id().to_string().into());
                    return;
                }
                if !ui.get_shell_integration_enabled() {
                    return;
                }
                if ui.window().size().width as f32 / ui.window().scale_factor() > 1000. {
                    ui.window().set_size(slint::LogicalSize::new(960., 640.));
                    ui.invoke_resize_sidebar(420);
                    self.delay.set(8);
                    return;
                }
                if !crate::workspace_probe::capture(ui, "shell-manual-idle-narrow") {
                    return;
                }
                ui.invoke_shell_integration_open();
                assert!(ui.get_shell_confirm_open());
                self.step.set(1);
                self.delay.set(8);
            }
            1 => {
                assert_eq!(ui.get_shell_confirm_focused(), 0);
                if !crate::workspace_probe::capture(ui, "shell-manual-confirm") {
                    return;
                }
                assert!(key(ui, "KeyA", mods, false, false));
                assert!(key(ui, "Enter", mods, false, true));
                assert!(ui.get_shell_confirm_open());
                assert!(key(ui, "Escape", mods, false, false));
                assert!(!ui.get_shell_confirm_open());
                assert!(key(ui, "Escape", mods, true, false));
                assert_eq!(self.host.hook_count(), 0);
                ui.invoke_shell_integration_open();
                assert!(ui.get_shell_confirm_open());
                ui.invoke_select_tab(self.other.to_string().into());
                ui.invoke_shell_integration_confirm(true);
                assert_eq!(self.host.hook_count(), 0);
                assert!(!ui.get_shell_confirm_open());
                ui.invoke_select_tab(self.terminal.id().to_string().into());
                self.step.set(2);
                self.delay.set(8);
            }
            2 => {
                ui.invoke_shell_integration_open();
                assert!(ui.get_shell_confirm_open());
                self.send(
                    "echo FSTTY_MANUAL_BEFORE_CONFIRM".into(),
                    "FSTTY_MANUAL_BEFORE_CONFIRM",
                );
                self.step.set(3);
            }
            3 => {
                if !self.completed.load(Ordering::Acquire) {
                    return;
                }
                assert!(!ui.get_shell_confirm_open());
                assert_eq!(self.host.hook_count(), 0);
                self.step.set(4);
                self.delay.set(12);
            }
            4 => {
                ui.invoke_shell_integration_open();
                assert!(ui.get_shell_confirm_open());
                assert!(key(ui, "Tab", mods, false, false));
                assert_eq!(ui.get_shell_confirm_focused(), 1);
                assert!(key(
                    ui,
                    "Space",
                    Modifiers { ctrl: true, ..mods },
                    false,
                    false
                ));
                assert!(key(
                    ui,
                    "Enter",
                    Modifiers { alt: true, ..mods },
                    false,
                    false
                ));
                assert!(ui.get_shell_confirm_open());
                assert_eq!(self.host.hook_count(), 0);
                assert!(key(ui, "Enter", mods, false, false));
                assert!(!ui.get_shell_confirm_open());
                assert!(key(ui, "Enter", mods, true, false));
                self.step.set(5);
            }
            5 => {
                if self.terminal.snapshot().remote_shell != Status::Managed {
                    return;
                }
                assert_eq!(self.host.hook_count(), 1);
                assert!(!ui.get_shell_integration_enabled());
                ui.invoke_shell_integration_open();
                assert!(!ui.get_shell_confirm_open());
                let path = self.destination.replace('\'', "'\\''");
                self.send(
                    format!("cd -- '{path}'; echo FSTTY_MANUAL_REMOTE_OK"),
                    "FSTTY_MANUAL_REMOTE_OK",
                );
                self.step.set(6);
            }
            6 => {
                if !self.completed.load(Ordering::Acquire)
                    || self.terminal.snapshot().directory.as_deref()
                        != Some(self.destination.as_str())
                {
                    return;
                }
                assert_eq!(self.host.hook_count(), 1);
                assert!(self.app.terminals().iter().any(|t| t.id() == self.other
                    && t.snapshot().phase == Phase::Restored
                    && t.screen().is_none()));
                if !crate::workspace_probe::capture(ui, "shell-manual-managed") {
                    return;
                }
                self.done.set(true);
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
    }
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    store: &NativeHost,
    appearance: appearance::Runtime,
    shortcuts: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().collect::<Vec<_>>();
    let data = PathBuf::from(&args[args.iter().position(|s| s == "--data-dir").unwrap() + 1]);
    let host = ShellHost::fixture(store, &data);
    let app = Workspace::new(host.clone(), executor.handle().clone(), false);
    let t = app.start(Open::Ssh("manual-controlled-bash".into()))?;
    executor.block_on(crate::wait_running(&t))?;
    let screen = t.screen().unwrap();
    let generation = t.generation();
    let other = uuid::Uuid::new_v4();
    app.restore(
        other,
        Open::Ssh("never-start".into()),
        "Dormant".into(),
        None,
    )?;
    let target = data.join("manual directory 中文");
    std::fs::create_dir_all(&target)?;
    let windows = std::fs::canonicalize(target)?
        .to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("//?/")
        .to_owned();
    let destination = format!("/{}/{}", windows[..1].to_lowercase(), &windows[3..]);
    let choices =
        catalogue::Runtime::new(store, vec![], executor.handle().clone(), app.clone(), None)?;
    let probe = Probe {
        step: Rc::new(Cell::new(0)),
        delay: Rc::new(Cell::new(8)),
        done: Default::default(),
        terminal: t.clone(),
        other,
        app: app.clone(),
        host: host.clone(),
        executor: executor.handle().clone(),
        completed: Arc::new(AtomicBool::new(false)),
        error: Default::default(),
        destination,
    };
    let done = probe.done.clone();
    let probe_error = probe.error.clone();
    let result = crate::show_window(
        app.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            manual_shell: Some(probe),
            duration: Some(Duration::from_secs(65)),
            ..Default::default()
        },
    );
    executor.block_on(choices.desktop.shutdown());
    executor.block_on(choices.history.management.shutdown());
    executor.block_on(choices.window.shutdown())?;
    executor.block_on(choices.layout.shutdown())?;
    executor.block_on(choices.sessions.shutdown())?;
    executor.block_on(choices.prefs.shutdown())?;
    let cleanup = executor.block_on(app.shutdown());
    host.save_trace(&data)?;
    result?;
    cleanup?;
    if let Some(error) = probe_error.lock().unwrap().clone() {
        return Err(error.into());
    }
    assert!(done.get(), "manual Shell fixture did not finish");
    assert_eq!(t.generation(), generation);
    assert!(Arc::ptr_eq(&screen, &t.screen().unwrap()));
    let history =
        executor.block_on(store.list_command_history("FSTTY_MANUAL_REMOTE_OK".into(), None))?;
    assert_eq!(history.entries.len(), 1);
    assert!(!history.entries[0].command.contains("__fstty_cwd_"));
    println!("Unmarked real Git Bash/ConPTY: no automatic injection after timeout; explicit same-Shell attestation; cancel/default focus/composition/repeat and stale tab/input isolation; one SDK hook with authenticated ack; actual Chinese/space cd and one SQLite history row; same terminal/screen/generation. Compiled Slint callbacks, not physical input or external SSH/Zsh/UAC acceptance.");
    Ok(())
}
