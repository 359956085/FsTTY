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
    FirstVisit(String),
    PointerContract,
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
    fn pointer_contract(&self, ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>) {
        use slint::language::{
            PointerEvent, PointerEventButton as Button, PointerEventKind as Kind,
        };
        let click = |index, kind| {
            let mut event = PointerEvent::default();
            event.button = Button::Left;
            event.kind = kind;
            ui.invoke_pointer(index, 1., 1., event);
        };
        let restore = ui.get_active_tab();
        let target = 1;
        let terminal = tabs.borrow()[target].terminal.clone();
        assert!(
            tabs.borrow()[target].binding.is_none(),
            "pointer target must be unvisited"
        );
        ui.invoke_select_tab(terminal.id().to_string().into());
        terminal.screen().unwrap().lock().unwrap().select_all();
        click(target as i32, Kind::Down);
        assert!(
            terminal
                .screen()
                .unwrap()
                .lock()
                .unwrap()
                .selection()
                .is_none(),
            "first pointer did not clear selection"
        );
        let binding = tabs.borrow()[target]
            .binding
            .clone()
            .expect("first pointer did not create a view");
        binding.borrow_mut().set_clipboard(self.clipboard.clone());
        let (width, height) = binding.borrow().cell_size();
        let screen = terminal.screen().unwrap();
        let row = {
            let s = screen.lock().unwrap();
            (0..s.size().rows())
                .find(|&y| {
                    s.row(y as usize)
                        .iter()
                        .take(6)
                        .any(|c| !c.text.trim().is_empty())
                })
                .expect("fixture has no visible text")
        };
        let y = height * (row as f32 + 0.25);
        let pointer = |kind, x, y| {
            let mut event = PointerEvent::default();
            event.button = Button::Left;
            event.kind = kind;
            ui.invoke_pointer(target as i32, x, y, event);
        };
        pointer(Kind::Down, width * 0.25, y);
        ui.invoke_motion(target as i32, width * 5.25, y);
        pointer(Kind::Up, width * 5.25, y);
        assert!(
            screen
                .lock()
                .unwrap()
                .selection()
                .is_some_and(|s| !s.is_empty()),
            "first pointer drag did not select text"
        );
        ui.invoke_scroll_to(target as i32, 1.);
        assert!(
            screen.lock().unwrap().offset() > 0,
            "fixture needs scrollback"
        );
        // The old view is still attached until the next presentation tick. An
        // event carrying its old index must not mutate it after the tab switch.
        ui.invoke_select_tab(
            tabs.borrow()[restore as usize]
                .terminal
                .id()
                .to_string()
                .into(),
        );
        let before = screen.lock().unwrap().selection();
        click(target as i32, Kind::Down);
        assert_eq!(
            screen.lock().unwrap().selection(),
            before,
            "inactive pointer modified selection"
        );
        ui.invoke_motion(target as i32, width * 10., height * 0.25);
        click(target as i32, Kind::Up);
        assert_eq!(
            screen.lock().unwrap().selection(),
            before,
            "inactive drag modified selection"
        );
        let offset = screen.lock().unwrap().offset();
        ui.invoke_scroll_to(target as i32, 0.);
        ui.invoke_wheel(target as i32, 1., 1., -60., Default::default());
        assert_eq!(
            screen.lock().unwrap().offset(),
            offset,
            "inactive scroll modified viewport"
        );
        ui.invoke_select_tab(terminal.id().to_string().into());
        let state = || {
            let s = screen.lock().unwrap();
            (s.offset(), s.selection())
        };
        for blocked in 0..9 {
            let set = |value| match blocked {
                0 => ui.set_settings_open(value),
                1 => ui.set_editor_open(value),
                2 => ui.set_group_open(value),
                3 => ui.set_context_open(value),
                4 => ui.set_work_menu_open(value),
                5 => ui.set_history_open(value),
                6 => ui.set_light_blocking(value),
                7 => ui.set_shell_confirm_open(value),
                _ => ui.set_manage_confirm(if value { 4 } else { -1 }),
            };
            ui.invoke_scroll_to(target as i32, 1.);
            {
                let mut s = screen.lock().unwrap();
                let row = (0..s.size().rows())
                    .find(|&y| {
                        s.row(y as usize)
                            .iter()
                            .take(6)
                            .any(|c| !c.text.trim().is_empty())
                    })
                    .expect("scrollback fixture has no text");
                s.select((0, row), (5, row));
                assert!(s.selection().is_some_and(|s| !s.is_empty()));
            }
            let before = state();
            let clipboard = self.clipboard.value.borrow().clone();
            set(true);
            click(target as i32, Kind::Down);
            ui.invoke_motion(target as i32, width * 10., height * 0.25);
            click(target as i32, Kind::Up);
            ui.invoke_wheel(target as i32, 1., 1., -60., Default::default());
            ui.invoke_scroll_to(target as i32, 0.);
            set(false);
            assert_eq!(
                state(),
                before,
                "blocked surface input modified viewport/selection: {blocked}"
            );
            assert_eq!(
                *self.clipboard.value.borrow(),
                clipboard,
                "blocked surface input copied text: {blocked}"
            );
        }
        let before_invalid = state();
        for index in [-1, 999] {
            click(index, Kind::Down);
            ui.invoke_motion(index, width * 10., height * 0.25);
            click(index, Kind::Up);
            ui.invoke_scroll_to(index, 0.);
            ui.invoke_wheel(index, 1., 1., -60., Default::default());
        }
        assert_eq!(
            state(),
            before_invalid,
            "invalid target changed active terminal"
        );
        ui.invoke_scroll_to(target as i32, 0.);
        assert_eq!(
            screen.lock().unwrap().offset(),
            0,
            "valid scroll did not reach bottom"
        );
        screen.lock().unwrap().clear_selection();
        ui.invoke_select_tab(
            tabs.borrow()[restore as usize]
                .terminal
                .id()
                .to_string()
                .into(),
        );
        eprintln!("pointer routing: first-visit drag, stale target and 9 blocked surfaces passed");
    }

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
            Command::FirstVisit(id) => {
                let restore = tabs.borrow()[ui.get_active_tab() as usize].terminal.id();
                let index = tabs
                    .borrow()
                    .iter()
                    .position(|t| t.terminal.id().to_string() == id)
                    .unwrap();
                assert!(
                    tabs.borrow()[index].binding.is_none(),
                    "first-visit target must be unallocated"
                );
                ui.invoke_select_tab(id.into());
                ui.invoke_focus_terminal();
                // Same UI callback, before the periodic fit/refresh loop can create a view.
                let _ = keyboard(ui, "F24", Modifiers::default(), false, false);
                let binding = tabs.borrow()[index]
                    .binding
                    .clone()
                    .expect("first input route did not create its view");
                {
                    let mut b = binding.borrow_mut();
                    #[cfg(feature = "sdk-next")]
                    b.window_focus(true);
                    b.focus(true);
                    b.key(
                        slint_term::core::Key::Text("e".into()),
                        slint_term::core::Modifiers::default(),
                    );
                    b.key(
                        slint_term::core::Key::Text("cho FSTTY_FIRST_VIEW_KEY".into()),
                        slint_term::core::Modifiers::default(),
                    );
                    b.key(
                        slint_term::core::Key::Enter,
                        slint_term::core::Modifiers::default(),
                    );
                }
                ui.invoke_select_tab(restore.to_string().into());
                eprintln!("first-visit key routed in the selection callback");
            }
            Command::PointerContract => self.pointer_contract(ui, tabs),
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
    d.send(Command::FirstVisit(terms[0].id().to_string()))
        .await?;
    wait_text(&terms[0], "FSTTY_FIRST_VIEW_KEY").await?;
    d.send(Command::PointerContract).await?;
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
    // Tabs first visited during shortcut navigation create bindings lazily.
    // Reinstall the fixture provider before any clipboard action.
    d.send(Command::Install).await?;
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
            if terms.len() == 1 {
                t.input(TerminalInput::Write(
                    b"for /L %i in (1,1,120) do @echo FSTTY_POINTER_ROW_%i\r".to_vec(),
                ))
                .await?;
            }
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
pub(super) fn capture(ui: &NativeWindow, dir: &std::path::Path) {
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
