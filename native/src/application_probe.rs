//! Compiled Slint callbacks and actual local Hosts; no OS input/clipboard changes.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalHandle, TerminalInput, Workspace},
    show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow, TabView,
    WindowChecks,
};
use fstty_core::{
    font_input::Modifiers,
    shortcuts::{Action, Controller},
};
use slint::{ComponentHandle, Model};
use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::oneshot;
#[derive(Clone, Default)]
struct Clipboard {
    value: Rc<RefCell<String>>,
    read: Rc<Cell<bool>>,
    write: Rc<Cell<bool>>,
}
impl slint_term::ClipboardProvider for Clipboard {
    fn read(&mut self) -> io::Result<String> {
        if self.read.get() {
            Err(io::Error::other("fixture read failed"))
        } else {
            Ok(self.value.borrow().clone())
        }
    }
    fn write(&mut self, text: String) -> io::Result<()> {
        if self.write.get() {
            Err(io::Error::other("fixture write failed"))
        } else {
            *self.value.borrow_mut() = text;
            Ok(())
        }
    }
}
type Message = (Command, oneshot::Sender<Snapshot>);
#[derive(Clone)]
pub struct Probe {
    rx: Arc<Mutex<mpsc::Receiver<Message>>>,
    done: Arc<AtomicBool>,
    clipboard: Clipboard,
}
#[derive(Clone)]
struct Driver(mpsc::SyncSender<Message>);
enum Command {
    Read,
    Key(&'static str, Modifiers, bool, bool, bool),
    Focus,
    SearchFocus,
    CancelEditor,
    SelectAll,
    Clipboard(String, bool, bool),
    Install,
    Settings(bool),
    Capture,
    Narrow,
    FocusShortcut(i32),
}
struct Snapshot {
    consumed: bool,
    active: i32,
    editor: bool,
    selection: bool,
    clipboard: String,
    issue: Option<String>,
    panes: usize,
    editing: bool,
}
impl Probe {
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    pub fn tick(
        &self,
        ui: &NativeWindow,
        keyboard: &crate::KeyHandler,
        tabs: &Rc<RefCell<Vec<TabView>>>,
    ) {
        let Ok((command, reply)) = self.rx.lock().unwrap().try_recv() else {
            return;
        };
        let mut consumed = false;
        match command {
            Command::Read => {}
            Command::FocusShortcut(a) => ui.invoke_focus_shortcut(a),
            Command::Narrow => {
                ui.window().set_size(slint::PhysicalSize::new(900, 740));
            }
            Command::Capture => {
                if let Some(dir) = std::env::var_os("FSTTY_NATIVE_CAPTURE_DIR") {
                    capture(ui, std::path::Path::new(&dir));
                }
            }
            Command::Key(code, m, repeat, ime, focused) => {
                if focused {
                    if let Some(b) = tabs
                        .borrow()
                        .get(ui.get_active_tab() as usize)
                        .and_then(|t| t.binding.as_ref())
                    {
                        b.borrow_mut().window_focus(true);
                    }
                }
                consumed = keyboard(ui, code, m, repeat, ime);
            }
            Command::Focus => {
                ui.invoke_focus_terminal();
                if let Some(b) = tabs
                    .borrow()
                    .get(ui.get_active_tab() as usize)
                    .and_then(|t| t.binding.as_ref())
                {
                    b.borrow_mut().window_focus(true);
                }
            }
            Command::SearchFocus => ui.invoke_focus_list_search(),
            Command::CancelEditor => ui.invoke_editor_cancel(),
            Command::SelectAll => {
                if let Some(b) = tabs
                    .borrow()
                    .get(ui.get_active_tab() as usize)
                    .and_then(|t| t.binding.as_ref())
                {
                    b.borrow_mut().action(slint_term::Shortcut::SelectAll);
                }
            }
            Command::Clipboard(text, read, write) => {
                *self.clipboard.value.borrow_mut() = text;
                self.clipboard.read.set(read);
                self.clipboard.write.set(write);
            }
            Command::Install => {
                for tab in tabs.borrow().iter() {
                    if let Some(b) = &tab.binding {
                        b.borrow_mut().set_clipboard(self.clipboard.clone());
                    }
                }
            }
            Command::Settings(open) => ui.invoke_settings_toggle(open),
        }
        let current = tabs
            .borrow()
            .get(ui.get_active_tab() as usize)
            .map(|t| t.terminal.clone());
        let _ = reply.send(Snapshot {
            consumed,
            active: ui.get_active_tab(),
            editor: ui.get_editor_open(),
            selection: current
                .as_ref()
                .and_then(|t| t.screen())
                .is_some_and(|s| s.lock().unwrap().selection().is_some_and(|s| !s.is_empty())),
            clipboard: self.clipboard.value.borrow().clone(),
            issue: current.and_then(|t| t.snapshot().issue),
            panes: ui.get_panes().row_count(),
            editing: ui.get_workspace_text_editing(),
        });
    }
}
impl Driver {
    async fn send(&self, c: Command) -> io::Result<Snapshot> {
        let (tx, rx) = oneshot::channel();
        self.0.send((c, tx)).map_err(io::Error::other)?;
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::other)
    }
}
struct Finish(Arc<AtomicBool>);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
async fn scenario(d: Driver, settings: Controller, terms: Vec<TerminalHandle>) -> io::Result<()> {
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let shift = Modifiers {
        shift: true,
        ..ctrl
    };
    let alt = Modifiers { alt: true, ..ctrl };
    let original = settings.status().value;
    let screens = terms
        .iter()
        .map(|t| t.screen().unwrap())
        .collect::<Vec<_>>();
    let generations = terms.iter().map(|t| t.generation()).collect::<Vec<_>>();
    d.send(Command::Focus).await?;
    d.send(Command::Install).await?;
    assert_eq!(d.send(Command::Read).await?.active, 2);
    for expected in [0, 1, 2] {
        let s = d.send(Command::Key("Tab", ctrl, true, false, true)).await?;
        assert!(s.consumed);
        assert_eq!(s.active, expected);
    }
    assert_eq!(
        d.send(Command::Key("Tab", shift, false, false, true))
            .await?
            .active,
        1
    );
    assert!(
        !d.send(Command::Key("Tab", ctrl, false, true, true))
            .await?
            .consumed
    );
    let search = d.send(Command::SearchFocus).await?;
    assert!(search.editing);
    assert!(
        !d.send(Command::Key("Tab", ctrl, false, false, false))
            .await?
            .consumed
    );
    assert!(
        !d.send(Command::Key("KeyT", shift, false, false, false))
            .await?
            .editor
    );
    d.send(Command::Focus).await?;
    let new = d
        .send(Command::Key("KeyT", shift, false, false, true))
        .await?;
    assert!(new.editor);
    assert_eq!(new.panes, 3);
    assert!(
        !d.send(Command::Key("Tab", ctrl, false, false, true))
            .await?
            .consumed
    );
    d.send(Command::CancelEditor).await?;
    assert!(
        !d.send(Command::Key("KeyT", shift, true, false, true))
            .await?
            .editor
    );
    settings
        .save(
            Action::Next
                .edit(
                    &settings.status().value,
                    Some(fstty_core::models::ShortcutBinding {
                        code: "KeyL".into(),
                        ctrl: true,
                        alt: true,
                        shift: false,
                    }),
                )
                .unwrap(),
        )
        .unwrap();
    settings.wait().await.map_err(io::Error::other)?;
    assert!(
        !d.send(Command::Key("Tab", ctrl, false, false, true))
            .await?
            .consumed
    );
    assert!(
        d.send(Command::Key("KeyL", alt, false, false, true))
            .await?
            .consumed
    );
    settings
        .save(Action::Next.edit(&settings.status().value, None).unwrap())
        .unwrap();
    settings.wait().await.map_err(io::Error::other)?;
    assert!(
        !d.send(Command::Key("KeyL", alt, false, false, true))
            .await?
            .consumed
    );
    let n = Action::Copy
        .edit(
            &settings.status().value,
            Some(fstty_core::models::ShortcutBinding {
                code: "KeyJ".into(),
                ctrl: true,
                alt: true,
                shift: false,
            }),
        )
        .unwrap();
    let n = Action::Paste
        .edit(
            &n,
            Some(fstty_core::models::ShortcutBinding {
                code: "KeyK".into(),
                ctrl: true,
                alt: true,
                shift: false,
            }),
        )
        .unwrap();
    settings.save(n).unwrap();
    settings.wait().await.map_err(io::Error::other)?;
    d.send(Command::Focus).await?;
    assert!(
        !d.send(Command::Key("KeyJ", alt, false, false, true))
            .await?
            .consumed
    );
    d.send(Command::SelectAll).await?;
    assert!(
        !d.send(Command::Key("KeyC", ctrl, false, false, true))
            .await?
            .consumed
    );
    d.send(Command::Clipboard(String::new(), false, true))
        .await?;
    let failed = d
        .send(Command::Key("KeyJ", alt, false, false, true))
        .await?;
    assert!(failed.consumed && failed.selection);
    assert!(failed.issue.is_some());
    d.send(Command::Clipboard(String::new(), false, false))
        .await?;
    let copied = d
        .send(Command::Key("KeyJ", alt, false, false, true))
        .await?;
    assert!(!copied.selection);
    assert!(copied.clipboard.contains("FSTTY_APPLICATION_READY"));
    assert!(
        d.send(Command::Key("KeyJ", alt, true, false, true))
            .await?
            .consumed
    );
    d.send(Command::Clipboard(
        "echo FSTTY_APPLICATION_PASTE".into(),
        true,
        false,
    ))
    .await?;
    assert!(d
        .send(Command::Key("KeyK", alt, false, false, true))
        .await?
        .issue
        .unwrap()
        .contains("read failed"));
    d.send(Command::Clipboard(
        "echo FSTTY_APPLICATION_PASTE".into(),
        false,
        false,
    ))
    .await?;
    assert!(
        d.send(Command::Key("KeyK", alt, false, false, true))
            .await?
            .consumed
    );
    assert!(
        d.send(Command::Key("KeyK", alt, true, false, true))
            .await?
            .consumed
    );
    let active = d.send(Command::Read).await?.active as usize;
    terms[active]
        .input(TerminalInput::Write(b"\r".to_vec()))
        .await?;
    wait_text(&terms[active], "FSTTY_APPLICATION_PASTE").await?;
    d.send(Command::Settings(true)).await?;
    assert!(
        !d.send(Command::Key("KeyK", alt, false, false, true))
            .await?
            .consumed
    );
    ui_delay().await;
    d.send(Command::Capture).await?;
    d.send(Command::Narrow).await?;
    ui_delay().await;
    d.send(Command::FocusShortcut(1)).await?;
    ui_delay().await;
    d.send(Command::Capture).await?;
    d.send(Command::Settings(false)).await?;
    settings.save(original).unwrap();
    settings.wait().await.map_err(io::Error::other)?;
    for (i, t) in terms.iter().enumerate() {
        assert!(Arc::ptr_eq(&screens[i], &t.screen().unwrap()));
        assert_eq!(generations[i], t.generation());
    }
    Ok(())
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    settings: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut terms = vec![];
    for _ in 0..3 {
        let t = workspace.start(local(LocalShell::Cmd, false))?;
        executor.block_on(async {
            wait_running(&t).await?;
            t.input(TerminalInput::Write(
                b"echo FSTTY_APPLICATION_READY\r".to_vec(),
            ))
            .await?;
            wait_text(&t, "FSTTY_APPLICATION_READY").await
        })?;
        terms.push(t);
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let probe = Probe {
        rx: Arc::new(Mutex::new(rx)),
        done: Default::default(),
        clipboard: Default::default(),
    };
    let done = probe.done.clone();
    let shortcuts = settings.clone();
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(Driver(tx), shortcuts, terms).await
    });
    let window = show_window(
        workspace.clone(),
        choices,
        appearance,
        settings.clone(),
        WindowChecks {
            duration: Some(Duration::from_secs(65)),
            application: Some(probe),
            ..Default::default()
        },
    );
    executor.block_on(task)??;
    window?;
    assert_eq!(host.settings()?.shortcuts, settings.status().value);
    println!("application shortcuts: compiled Slint callbacks, real CMD, tab cycle/repeat, new form without launch, cleared/remapped bindings, editing/modal/IME isolation, injected clipboard failures, copy selection and repeat guards, explicit paste Enter, preserved screen/generation; no OS input or clipboard changes");
    Ok(())
}

async fn ui_delay() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}
fn capture(ui: &NativeWindow, dir: &std::path::Path) {
    let image = ui.window().take_snapshot().unwrap();
    let w = image.width();
    let h = image.height();
    let size = w * h * 4;
    let mut out = vec![];
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + size).to_le_bytes());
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
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join(format!(
            "shortcuts-{}-{w}x{h}.bmp",
            if ui.get_settings_english() {
                "en"
            } else {
                "zh"
            }
        )),
        out,
    )
    .unwrap();
}
