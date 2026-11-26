//! App-authored callback/message-loop acceptance; not physical mouse/keyboard testing.
use crate::{
    appearance, local, runtime::Workspace, show_window, wait_running, LocalShell, NativeHost,
    NativeWindow,
};
use fstty_core::{font_input::Modifiers, models::ShortcutSettings, shortcuts::Controller};
use std::{
    io,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::oneshot;
type Request = (Command, oneshot::Sender<Snapshot>);
type Requests = mpsc::Receiver<Request>;
struct Finish(Arc<AtomicBool>);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
#[derive(Clone)]
pub struct Probe {
    commands: Arc<Mutex<Requests>>,
    done: Arc<AtomicBool>,
}
#[derive(Clone)]
struct Driver {
    sender: mpsc::SyncSender<Request>,
}
#[derive(Debug)]
enum Command {
    Open(bool),
    Theme(i32),
    Font(i32),
    Colors(i32),
    Size(String),
    EditSize(String),
    Record(i32),
    Key(&'static str, Modifiers, bool, bool),
    Wheel(f32, Modifiers),
    TerminalWheel(f32, Modifiers),
    Clear(i32),
    Reset(i32),
    ResetAll,
    Read,
}
struct Snapshot {
    open: bool,
    recording: i32,
    size: i32,
    size_text: String,
    theme: i32,
    font: i32,
    error: String,
    bindings: ShortcutSettings,
    english: bool,
    recorder_focused: bool,
    shortcut_focused: i32,
    terminal_focused: bool,
    view_epoch: u64,
    history_open: bool,
}
impl Driver {
    async fn focus(&self, index: i32) -> io::Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let snapshot = self.send(Command::Read).await?;
            if snapshot.shortcut_focused == index {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(io::Error::other(format!(
                    "shortcut focus expected {index}, actual {}, recording {}, capture {}",
                    snapshot.shortcut_focused, snapshot.recording, snapshot.recorder_focused
                )));
            }
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
    }
    async fn send(&self, command: Command) -> io::Result<Snapshot> {
        let (tx, rx) = oneshot::channel();
        self.sender
            .send((command, tx))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .map_err(io::Error::other)?
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}
impl Probe {
    fn new() -> (Self, Driver) {
        let (tx, rx) = mpsc::sync_channel(1);
        (
            Self {
                commands: Arc::new(Mutex::new(rx)),
                done: Default::default(),
            },
            Driver { sender: tx },
        )
    }
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    pub fn tick(
        &self,
        ui: &NativeWindow,
        editor: &crate::preferences::Ui,
        keyboard: &crate::KeyHandler,
        epoch: impl Fn() -> u64,
    ) {
        let request = self.commands.lock().unwrap().try_recv();
        let Ok((command, reply)) = request else {
            return;
        };
        let keyboard_modifiers = |m: Modifiers| {
            let mut result = slint::language::KeyboardModifiers::default();
            result.control = m.ctrl;
            result.alt = m.alt;
            result.shift = m.shift;
            result.meta = m.meta;
            result
        };
        match command {
            Command::Open(open) => ui.invoke_settings_toggle(open),
            Command::Theme(index) => ui.invoke_theme_change(index),
            Command::Font(index) => ui.invoke_font_change(index),
            Command::Colors(index) => ui.invoke_colors_change(index),
            Command::Size(text) => {
                ui.set_settings_size_text(text.clone().into());
                ui.invoke_size_commit(text.into());
            }
            Command::EditSize(text) => ui.set_settings_size_text(text.into()),
            Command::Record(index) => ui.invoke_shortcut_record(index),
            Command::Key(code, m, repeat, composing) => {
                keyboard(ui, code, m, repeat, composing);
            }
            Command::Wheel(delta, m) => ui.invoke_recording_wheel(delta, keyboard_modifiers(m)),
            Command::TerminalWheel(delta, m) => {
                ui.invoke_wheel(ui.get_active_tab(), 10., 10., delta, keyboard_modifiers(m))
            }
            Command::Clear(index) => ui.invoke_shortcut_clear(index),
            Command::Reset(index) => ui.invoke_shortcut_reset(index),
            Command::ResetAll => ui.invoke_shortcuts_reset(),
            Command::Read => {}
        }
        editor.sync(ui);
        let _ = reply.send(Snapshot {
            open: ui.get_settings_open(),
            recording: ui.get_recording_action(),
            size: ui.get_settings_size(),
            size_text: ui.get_settings_size_text().to_string(),
            theme: ui.get_settings_theme(),
            font: ui.get_settings_font(),
            error: ui.get_settings_error().to_string(),
            bindings: editor.shortcuts.status().value,
            english: ui.get_settings_english(),
            recorder_focused: ui.get_recording_focused(),
            shortcut_focused: ui.get_shortcut_focused(),
            terminal_focused: ui.get_terminal_scope_focused(),
            view_epoch: epoch(),
            history_open: ui.get_history_open(),
        });
    }
}
async fn scenario(
    driver: Driver,
    appearance: appearance::Runtime,
    shortcuts: Controller,
    english: bool,
    directory: std::path::PathBuf,
    terminal: crate::runtime::TerminalHandle,
) -> io::Result<()> {
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let chord = Modifiers {
        shift: true,
        ..ctrl
    };
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    let original = shortcuts.status().value;
    let opened = driver.send(Command::Open(true)).await?;
    assert!(opened.open);
    assert_eq!(opened.english, english);
    terminal
        .input(crate::runtime::TerminalInput::Write(
            b"echo FSTTY_SETTINGS_BACKGROUND\r".to_vec(),
        ))
        .await?;
    crate::wait_text(&terminal, "FSTTY_SETTINGS_BACKGROUND").await?;
    driver.send(Command::Theme(4)).await?;
    driver.send(Command::Font(1)).await?;
    driver.send(Command::Colors(7)).await?;
    driver.send(Command::Size("22".into())).await?;
    appearance
        .controller
        .flush()
        .await
        .map_err(io::Error::other)?;
    let value = driver.send(Command::Read).await?;
    assert_eq!((value.theme, value.font, value.size), (4, 1, 22));
    let invalid = driver.send(Command::Size("33".into())).await?;
    assert!(!invalid.error.is_empty());
    assert_eq!(invalid.size_text, "22");
    driver.send(Command::Size("20".into())).await?;
    appearance
        .controller
        .flush()
        .await
        .map_err(io::Error::other)?;
    let recording = driver.send(Command::Record(0)).await?;
    assert_eq!(recording.recording, 0);
    assert!(recording.recorder_focused);
    assert_eq!(
        driver
            .send(Command::Key("Equal", chord, true, false))
            .await?
            .recording,
        0
    );
    assert_eq!(
        driver
            .send(Command::Key("Equal", chord, false, true))
            .await?
            .recording,
        0
    );
    assert_eq!(
        driver
            .send(Command::Key("Escape", Modifiers::default(), false, false))
            .await?
            .recording,
        -1
    );
    driver.focus(0).await?;
    driver.send(Command::Record(0)).await?;
    driver
        .send(Command::Key("Equal", chord, false, false))
        .await?;
    shortcuts.wait().await.map_err(io::Error::other)?;
    let changed = driver.send(Command::Read).await?;
    assert_eq!(
        changed
            .bindings
            .terminal_font_increase
            .as_ref()
            .unwrap()
            .code,
        "Equal"
    );
    assert_eq!(changed.bindings.terminal_copy, original.terminal_copy);
    driver.send(Command::Record(0)).await?;
    let conflict = driver
        .send(Command::Key("KeyC", ctrl, false, false))
        .await?;
    assert!(!conflict.error.is_empty());
    assert_eq!(conflict.recording, 0);
    assert_eq!(
        conflict.bindings.terminal_font_increase,
        changed.bindings.terminal_font_increase
    );
    driver
        .send(Command::Key("Escape", Modifiers::default(), false, false))
        .await?;
    driver.send(Command::Record(1)).await?;
    assert_eq!(driver.send(Command::Wheel(30., alt)).await?.recording, 1);
    driver.send(Command::Wheel(30., alt)).await?;
    shortcuts.wait().await.map_err(io::Error::other)?;
    let wheel = driver.send(Command::Read).await?;
    assert_eq!(
        wheel.bindings.terminal_font_decrease.as_ref().unwrap().code,
        "WheelUp"
    );
    assert!(wheel.bindings.terminal_font_decrease.as_ref().unwrap().alt);
    driver.send(Command::Open(false)).await?;
    driver.send(Command::TerminalWheel(60., alt)).await?;
    appearance
        .controller
        .flush()
        .await
        .map_err(io::Error::other)?;
    assert_eq!(appearance.controller.status().value.size, 19);
    driver.send(Command::TerminalWheel(60., ctrl)).await?;
    assert_eq!(appearance.controller.status().value.size, 19);
    driver.send(Command::Open(true)).await?;
    driver.send(Command::Clear(0)).await?;
    shortcuts.wait().await.map_err(io::Error::other)?;
    assert!(shortcuts.status().value.terminal_font_increase.is_none());
    driver.send(Command::Reset(0)).await?;
    shortcuts.wait().await.map_err(io::Error::other)?;
    assert_eq!(
        shortcuts.status().value.terminal_font_increase,
        original.terminal_font_increase
    );
    driver.send(Command::ResetAll).await?;
    shortcuts.wait().await.map_err(io::Error::other)?;
    assert_eq!(shortcuts.status().value, original);
    driver.send(Command::Record(5)).await?;
    let recorded = driver
        .send(Command::Key("KeyF", ctrl, false, false))
        .await?;
    assert!(!recorded.history_open);
    shortcuts.wait().await.map_err(io::Error::other)?;
    for action in fstty_core::shortcuts::Action::ALL {
        driver.send(Command::Record(action.index())).await?;
        if !action.font() {
            let wheel = driver.send(Command::Wheel(60., ctrl)).await?;
            assert_eq!(wheel.recording, action.index());
            assert!(!wheel.error.is_empty());
        }
        driver
            .send(Command::Key(
                "KeyQ",
                Modifiers {
                    ctrl: true,
                    alt: true,
                    shift: true,
                    meta: false,
                },
                false,
                false,
            ))
            .await?;
        shortcuts.wait().await.map_err(io::Error::other)?;
        assert_eq!(
            action.binding(&shortcuts.status().value).unwrap().code,
            "KeyQ"
        );
        driver.focus(action.index()).await?;
        if !action.clearable() {
            let before = shortcuts.status().value;
            let rejected = driver.send(Command::Clear(action.index())).await?;
            assert!(!rejected.error.is_empty());
            assert_eq!(rejected.bindings, before);
        } else {
            driver.send(Command::Clear(action.index())).await?;
            shortcuts.wait().await.map_err(io::Error::other)?;
            assert!(action.binding(&shortcuts.status().value).is_none());
        }
        driver.send(Command::Reset(action.index())).await?;
        shortcuts.wait().await.map_err(io::Error::other)?;
    }
    driver.send(Command::ResetAll).await?;
    shortcuts.wait().await.map_err(io::Error::other)?;
    assert_eq!(shortcuts.status().value, original);
    // Block only this isolated task's empty temporary path. Never remove an existing file.
    appearance
        .controller
        .flush()
        .await
        .map_err(io::Error::other)?;
    let primary = directory.join("settings.v1.json");
    let unchanged = std::fs::read(&primary)?;
    let blocker = SaveBlocker::new(directory.join("settings.v1.json.tmp"))?;
    driver.send(Command::Clear(0)).await?;
    assert!(shortcuts.wait().await.is_err());
    let failed = driver.send(Command::Read).await?;
    assert!(!failed.error.is_empty());
    assert_eq!(failed.bindings, original);
    assert_eq!(std::fs::read(&primary)?, unchanged);
    drop(blocker);
    driver.send(Command::Clear(0)).await?;
    shortcuts.wait().await.map_err(io::Error::other)?;
    driver.send(Command::ResetAll).await?;
    shortcuts.wait().await.map_err(io::Error::other)?;
    let unchanged = std::fs::read(&primary)?;
    let blocker = SaveBlocker::new(directory.join("settings.v1.json.tmp"))?;
    driver.send(Command::Size("21".into())).await?;
    assert!(appearance.controller.flush().await.is_err());
    let failed = driver.send(Command::Read).await?;
    assert!(!failed.error.is_empty());
    assert_eq!(failed.size, 19);
    assert_eq!(failed.size_text, "19");
    assert_eq!(std::fs::read(&primary)?, unchanged);
    let draft = driver.send(Command::EditSize("2".into())).await?;
    assert_eq!(draft.size_text, "2");
    assert_eq!(driver.send(Command::Read).await?.size_text, "2");
    drop(blocker);
    driver.send(Command::Size("20".into())).await?;
    appearance
        .controller
        .flush()
        .await
        .map_err(io::Error::other)?;
    driver.send(Command::Size("19".into())).await?;
    appearance
        .controller
        .flush()
        .await
        .map_err(io::Error::other)?;
    let before_close = driver.send(Command::Record(0)).await?;
    let closed = driver.send(Command::Open(false)).await?;
    assert!(!closed.open);
    assert!(closed.terminal_focused);
    assert!(
        closed.view_epoch > before_close.view_epoch,
        "return must attach the view before the next refresh"
    );
    assert_eq!(closed.recording, -1);
    assert_eq!(driver.send(Command::Open(true)).await?.recording, -1);
    driver.send(Command::EditSize("20".into())).await?;
    Ok(())
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    choices: Rc<crate::catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let terminal = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(wait_running(&terminal))?;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    let (probe, driver) = Probe::new();
    let done = probe.done.clone();
    let state = appearance.clone();
    let bindings = shortcuts.clone();
    let english = appearance.language == fstty_core::models::Language::EnUs;
    let directory = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|pair| pair[0] == "--data-dir")
        .map(|pair| std::path::PathBuf::from(&pair[1]))
        .ok_or("missing acceptance directory")?
        .canonicalize()?;
    let background_terminal = terminal.clone();
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        let result = scenario(
            driver,
            state,
            bindings,
            english,
            directory,
            background_terminal,
        )
        .await;
        result
    });
    let window = show_window(
        workspace.clone(),
        choices,
        appearance.clone(),
        shortcuts.clone(),
        crate::WindowChecks {
            duration: Some(Duration::from_secs(75)),
            settings: Some(probe),
            ..Default::default()
        },
    );
    let scenario = executor.block_on(task)?;
    window?;
    scenario?;
    executor.block_on(appearance.controller.flush())?;
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    executor.block_on(crate::wait_text(&terminal, "FSTTY_SETTINGS_BACKGROUND"))?;
    assert_eq!(host.settings()?.shortcuts, shortcuts.status().value);
    assert_eq!(host.settings()?.terminal_font_size, 20);
    println!("settings: callbacks/message loop, theme/font/colors/size, invalid input, keyboard/wheel recording, conflicts, clear/reset/cancel, live bindings, disk save failure/retry, logical focus, close-time flush and same session passed; english={english}");
    Ok(())
}

struct SaveBlocker(std::path::PathBuf);
impl SaveBlocker {
    fn new(path: std::path::PathBuf) -> io::Result<Self> {
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for SaveBlocker {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir(&self.0) {
            log_cleanup(error, &self.0);
        }
    }
}
fn log_cleanup(error: io::Error, path: &std::path::Path) {
    eprintln!(
        "acceptance temporary blocker cleanup failed: {}: {error}",
        path.display()
    );
}
