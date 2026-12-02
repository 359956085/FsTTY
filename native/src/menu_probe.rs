//! Compiled Slint menus + actual local Host; in-memory SDK clipboard, no OS input injection.
use crate::{
    appearance, catalogue, local,
    runtime::{Phase, TerminalHandle, TerminalInput, Workspace},
    show_window, wait_running, wait_text, workspace_menu, LocalShell, NativeWindow, TabView,
    WindowChecks,
};
use slint::Model;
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
    fail_read: Rc<Cell<bool>>,
    fail_write: Rc<Cell<bool>>,
}
impl slint_term::ClipboardProvider for Clipboard {
    fn read(&mut self) -> io::Result<String> {
        if self.fail_read.get() {
            Err(io::Error::other("fixture read failed"))
        } else {
            Ok(self.value.borrow().clone())
        }
    }
    fn write(&mut self, text: String) -> io::Result<()> {
        if self.fail_write.get() {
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
struct Finish(Arc<AtomicBool>);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
#[derive(Clone)]
struct Driver(mpsc::SyncSender<Message>);
enum Command {
    Read,
    TabMenu(String),
    Action(i32, Option<String>),
    Key(&'static str, bool, bool),
    FocusTab(String),
    FocusTerminal,
    PointerMenu,
    InstallClipboard,
    Reattach,
    Clipboard(String, bool, bool),
    ProtocolContract,
    ModalContract,
}
struct Snapshot {
    open: bool,
    items: Vec<(i32, String, bool)>,
    token: String,
    active: i32,
    selected: String,
    focus: String,
    panes: Vec<String>,
    clipboard: String,
    status: String,
    english: bool,
    contract_error: Option<String>,
}
impl Snapshot {
    fn enabled(&self, action: i32) -> bool {
        self.items.iter().any(|i| i.0 == action && i.2)
    }
}
impl Probe {
    // Same UI turn: SDK emits a real context request, then a modal becomes active before dequeue.
    fn modal_contract(
        &self,
        ui: &NativeWindow,
        menu: &workspace_menu::Ui,
        tabs: &Rc<RefCell<Vec<TabView>>>,
        queue: &workspace_menu::Queue,
    ) -> io::Result<()> {
        let check = |ok: bool, message: String| {
            if ok {
                Ok(())
            } else {
                Err(io::Error::other(message))
            }
        };
        let active = ui.get_active_tab();
        let terminal = tabs.borrow()[active as usize].terminal.clone();
        let screen = terminal
            .screen()
            .ok_or_else(|| io::Error::other("modal fixture has no screen"))?;
        let binding = tabs.borrow()[active as usize]
            .binding
            .clone()
            .ok_or_else(|| io::Error::other("modal fixture has no view"))?;
        let generation = terminal.generation();
        binding.borrow_mut().set_clipboard(self.clipboard.clone());
        let pointer = || {
            ui.invoke_focus_terminal();
            binding.borrow_mut().window_focus(true);
            for kind in [
                slint::language::PointerEventKind::Down,
                slint::language::PointerEventKind::Up,
            ] {
                let mut event = slint::language::PointerEvent::default();
                event.button = slint::language::PointerEventButton::Right;
                event.kind = kind;
                ui.invoke_pointer(active, 30., 30., event);
            }
        };
        for path in ["queued", "action", "dismiss", "key"] {
            for (kind, name) in [
                (6, "shell-confirm"),
                (5, "light-transition"),
                (7, "history-confirm"),
                (0, "settings"),
                (1, "editor"),
                (2, "group"),
                (3, "session-menu"),
                (4, "history"),
            ] {
                let set = |value| match kind {
                    0 => ui.set_settings_open(value),
                    1 => ui.set_editor_open(value),
                    2 => ui.set_group_open(value),
                    3 => ui.set_context_open(value),
                    4 => ui.set_history_open(value),
                    5 => ui.set_light_blocking(value),
                    6 => ui.set_shell_confirm_open(value),
                    _ => ui.set_manage_confirm(if value { 4 } else { -1 }),
                };
                let focus = || {
                    if kind == 6 {
                        ui.invoke_focus_shell_confirmation();
                        ui.invoke_shell_confirm_next(false);
                    } else if kind == 7 {
                        ui.invoke_focus_manage_confirm();
                        ui.invoke_manage_confirm_next(false);
                    }
                };
                let focused = || match kind {
                    6 => ui.get_shell_confirm_focused() == 1,
                    7 => ui.get_manage_confirm_focused() == 1,
                    _ => true,
                };
                let prior_issue = terminal.snapshot().issue;
                let result = (|| -> io::Result<()> {
                    pointer();
                    check(
                        queue.borrow().is_some(),
                        format!("{path}/{name}: SDK context request was not queued"),
                    )?;
                    *self.clipboard.value.borrow_mut() = "FSTTY_MODAL_SENTINEL".into();
                    let mut token = slint::SharedString::default();
                    if path != "queued" {
                        menu.sync(ui);
                        check(
                            ui.get_work_menu_open(),
                            format!("{path}/{name}: baseline menu did not open"),
                        )?;
                        token = ui
                            .get_work_menu_items()
                            .row_data(0)
                            .ok_or_else(|| io::Error::other("missing menu token"))?
                            .token;
                    }
                    set(true);
                    focus();
                    check(
                        focused(),
                        format!("{path}/{name}: modal could not acquire focus"),
                    )?;
                    check(
                        terminal.accepts_input() && ui.get_active_tab() == active,
                        format!("{path}/{name}: invalid live terminal precondition"),
                    )?;
                    terminal.report_issue(Some("FSTTY_MODAL_ISSUE_SENTINEL".into()));
                    match path {
                        "queued" | "dismiss" => menu.sync(ui),
                        "action" => ui.invoke_work_menu_action(13, token.clone()),
                        _ => check(
                            !menu.key(ui, "Enter", Default::default(), false, false),
                            format!("{path}/{name}: menu consumed higher-priority input"),
                        )?,
                    }
                    check(
                        !ui.get_work_menu_open(),
                        format!("{path}/{name}: menu remained open above modal"),
                    )?;
                    check(focused(), format!("{path}/{name}: menu stole modal focus"))?;
                    check(
                        self.clipboard.value.borrow().as_str() == "FSTTY_MODAL_SENTINEL",
                        format!("{path}/{name}: stale copy action executed"),
                    )?;
                    check(
                        queue.borrow().is_none(),
                        format!("{path}/{name}: request not drained"),
                    )?;
                    check(
                        terminal.snapshot().issue.as_deref() == Some("FSTTY_MODAL_ISSUE_SENTINEL"),
                        format!("{path}/{name}: stale action cleared diagnostic"),
                    )?;
                    check(
                        terminal.accepts_input() && ui.get_active_tab() == active,
                        format!("{path}/{name}: terminal state changed"),
                    )?;
                    set(false);
                    menu.sync(ui);
                    if path == "action" {
                        ui.invoke_work_menu_action(13, token);
                    }
                    check(
                        !ui.get_work_menu_open()
                            && self.clipboard.value.borrow().as_str() == "FSTTY_MODAL_SENTINEL",
                        format!("{path}/{name}: modal dismissal revived a request/token"),
                    )?;
                    Ok(())
                })();
                if result.is_err() {
                    crate::workspace_probe::capture(
                        ui,
                        &format!("menu-modal-{path}-{name}-failure"),
                    );
                }
                menu.cancel(ui, false);
                set(false);
                queue.borrow_mut().take();
                terminal.report_issue(prior_issue);
                result?;
                println!("menu modal: {path}/{name} passed");
            }
        }
        check(
            terminal.generation() == generation
                && std::sync::Arc::ptr_eq(&screen, &terminal.screen().unwrap()),
            "modal tests replaced the terminal".into(),
        )?;
        ui.invoke_focus_terminal();
        Ok(())
    }
    fn new() -> (Self, Driver) {
        let (tx, rx) = mpsc::sync_channel(1);
        (
            Self {
                rx: Arc::new(Mutex::new(rx)),
                done: Default::default(),
                clipboard: Default::default(),
            },
            Driver(tx),
        )
    }
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    pub fn tick(
        &self,
        ui: &NativeWindow,
        menu: &workspace_menu::Ui,
        tabs: &Rc<RefCell<Vec<TabView>>>,
        queue: &workspace_menu::Queue,
    ) {
        let Ok((command, reply)) = self.rx.lock().unwrap().try_recv() else {
            return;
        };
        menu.sync(ui);
        let mut contract_error = None;
        match command {
            Command::Read => {}
            Command::TabMenu(id) => ui.invoke_tab_context(id.into(), 320., 40.),
            Command::Action(action, token) => {
                let token = token.unwrap_or_else(|| {
                    ui.get_work_menu_items()
                        .row_data(0)
                        .map(|i| i.token.to_string())
                        .unwrap_or_default()
                });
                ui.invoke_work_menu_action(action, token.into());
            }
            Command::Key(code, repeat, ime) => {
                assert!(menu.key(ui, code, Default::default(), repeat, ime));
            }
            Command::FocusTab(id) => ui.invoke_focus_tab(id.into()),
            Command::FocusTerminal => {
                ui.invoke_focus_terminal();
                if let Some(b) = tabs
                    .borrow()
                    .get(ui.get_active_tab() as usize)
                    .and_then(|t| t.binding.as_ref())
                {
                    b.borrow_mut().window_focus(true);
                }
            }
            Command::PointerMenu => {
                let index = ui.get_active_tab();
                ui.invoke_focus_terminal();
                if let Some(b) = tabs
                    .borrow()
                    .get(index as usize)
                    .and_then(|t| t.binding.as_ref())
                {
                    b.borrow_mut().window_focus(true);
                }
                for kind in [
                    slint::language::PointerEventKind::Down,
                    slint::language::PointerEventKind::Up,
                ] {
                    let mut event = slint::language::PointerEvent::default();
                    event.button = slint::language::PointerEventButton::Right;
                    event.kind = kind;
                    ui.invoke_pointer(index, 30., 30., event);
                }
            }
            Command::Reattach => {
                let binding = tabs.borrow()[ui.get_active_tab() as usize]
                    .binding
                    .clone()
                    .unwrap();
                let mut b = binding.borrow_mut();
                b.set_attached(false);
                b.set_attached(true);
            }
            Command::InstallClipboard => {
                tabs.borrow()[ui.get_active_tab() as usize]
                    .binding
                    .as_ref()
                    .expect("binding ready")
                    .borrow_mut()
                    .set_clipboard(self.clipboard.clone());
            }
            Command::Clipboard(value, read, write) => {
                *self.clipboard.value.borrow_mut() = value;
                self.clipboard.fail_read.set(read);
                self.clipboard.fail_write.set(write);
            }
            Command::ProtocolContract => protocol_contract(),
            Command::ModalContract => {
                contract_error = self
                    .modal_contract(ui, menu, tabs, queue)
                    .err()
                    .map(|e| e.to_string());
            }
        }
        menu.sync(ui);
        let panes = ui
            .get_panes()
            .iter()
            .map(|p| p.key.to_string())
            .collect::<Vec<_>>();
        let _ = reply.send(Snapshot {
            open: ui.get_work_menu_open(),
            items: ui
                .get_work_menu_items()
                .iter()
                .map(|i| (i.action, i.label.to_string(), i.enabled))
                .collect(),
            token: ui
                .get_work_menu_items()
                .row_data(0)
                .map(|i| i.token.to_string())
                .unwrap_or_default(),
            active: ui.get_work_menu_active(),
            selected: panes
                .get(ui.get_active_tab() as usize)
                .cloned()
                .unwrap_or_default(),
            focus: ui.get_tab_focus_key().to_string(),
            panes,
            clipboard: self.clipboard.value.borrow().clone(),
            status: ui.get_status().to_string(),
            english: ui.get_settings_english(),
            contract_error,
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
fn protocol_contract() {
    use slint_term::core::{Button, Modifiers, MouseAction, Terminal, TerminalSize};
    use slint_term::{Action, Shortcut, TerminalBinding};
    let screen = Arc::new(Mutex::new(Terminal::new(TerminalSize::new(100, 4))));
    let output = Rc::new(RefCell::new(Vec::new()));
    let captured = output.clone();
    let mut binding =
        TerminalBinding::attach(screen.clone(), move |a| captured.borrow_mut().push(a));
    let clipboard = Clipboard::default();
    *clipboard.value.borrow_mut() = "中\n文".into();
    binding.set_clipboard(clipboard);
    screen.lock().unwrap().feed(b"\x1b[?2004h");
    binding.action(Shortcut::Paste);
    assert!(
        matches!(&output.borrow()[0],Action::Write(bytes)if bytes=="\x1b[200~中\r文\x1b[201~".as_bytes())
    );
    output.borrow_mut().clear();
    screen.lock().unwrap().feed(b"\x1b[?9h");
    let (w, h) = binding.cell_size();
    binding.pointer(
        95. * w,
        h,
        MouseAction::Press,
        Button::Right,
        Modifiers::default(),
    );
    binding.pointer(
        95. * w,
        h,
        MouseAction::Release,
        Button::Right,
        Modifiers::default(),
    );
    assert!(output
        .borrow()
        .iter()
        .any(|a| matches!(a,Action::Write(bytes)if bytes.contains(&0x80))));
    assert!(!output
        .borrow()
        .iter()
        .any(|a| matches!(a, Action::ContextMenu(..))));
    output.borrow_mut().clear();
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    binding.pointer(10., 10., MouseAction::Press, Button::Right, shift);
    binding.pointer(10., 10., MouseAction::Release, Button::Right, shift);
    assert_eq!(
        output
            .borrow()
            .iter()
            .filter(|a| matches!(a, Action::ContextMenu(..)))
            .count(),
        1
    );
    assert!(!output
        .borrow()
        .iter()
        .any(|a| matches!(a, Action::Write(..))));
}
async fn visible(driver: &Driver, n: usize) -> io::Result<Snapshot> {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let s = driver.send(Command::Read).await?;
            if s.panes.len() == n {
                return Ok::<_, io::Error>(s);
            }
        }
    })
    .await
    .map_err(io::Error::other)?
}
async fn contains(terminal: &TerminalHandle, text: &str) -> io::Result<()> {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if terminal.screen().is_some_and(|s| {
                let s = s.lock().unwrap();
                (0..s.size().rows() as usize).any(|row| {
                    s.row(row)
                        .into_iter()
                        .map(|c| c.text)
                        .collect::<String>()
                        .contains(text)
                })
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(io::Error::other)
}
async fn scenario(
    driver: Driver,
    workspace: Workspace,
    terms: [TerminalHandle; 3],
    english: bool,
) -> io::Result<()> {
    let [a, b, c] = terms;
    let a_id = a.id().to_string();
    let b_id = b.id().to_string();
    let c_id = c.id().to_string();
    let b_screen = b.screen().unwrap();
    let b_generation = b.generation();
    let c_screen = c.screen().unwrap();
    let first = visible(&driver, 3).await?;
    assert_eq!(first.english, english);
    assert_eq!(first.selected, c_id);
    if let Some(error) = driver.send(Command::ModalContract).await?.contract_error {
        return Err(io::Error::other(error));
    }
    driver.send(Command::ProtocolContract).await?;
    assert_eq!(
        driver.send(Command::FocusTab(b_id.clone())).await?.focus,
        b_id
    );
    assert_eq!(
        driver
            .send(Command::Key("Home", false, false))
            .await?
            .selected,
        a_id
    );
    assert_eq!(
        driver
            .send(Command::Key("End", false, false))
            .await?
            .selected,
        c_id
    );
    driver.send(Command::FocusTab(b_id.clone())).await?;
    assert_eq!(
        driver
            .send(Command::Key("Enter", false, true))
            .await?
            .selected,
        c_id
    );
    assert_eq!(
        driver
            .send(Command::Key("Enter", false, false))
            .await?
            .selected,
        b_id
    );
    driver.send(Command::Key("Enter", true, false)).await?;
    driver.send(Command::FocusTab(c_id.clone())).await?;
    driver.send(Command::Key("Enter", false, false)).await?;
    let tab = driver.send(Command::TabMenu(a_id.clone())).await?;
    assert!(tab.open && tab.items.len() == 3);
    assert!(driver.send(Command::Key("Escape", false, true)).await?.open);
    assert!(driver.send(Command::Key("Escape", true, false)).await?.open);
    assert!(
        !driver
            .send(Command::Key("Escape", false, false))
            .await?
            .open
    );
    driver.send(Command::Key("Escape", true, false)).await?;
    driver.send(Command::TabMenu(a_id.clone())).await?;
    let closed = driver.send(Command::Action(0, None)).await?;
    assert_eq!(closed.panes, [b_id.clone(), c_id.clone()]);
    assert_eq!(closed.selected, c_id);
    a.closed().await?;
    assert!(Arc::ptr_eq(&c_screen, &c.screen().unwrap()));
    let old = driver.send(Command::TabMenu(b_id.clone())).await?;
    driver.send(Command::Key("Escape", false, false)).await?;
    let current = driver.send(Command::TabMenu(c_id.clone())).await?;
    assert_ne!(old.token, current.token);
    assert_eq!(
        driver
            .send(Command::Action(2, Some(old.token)))
            .await?
            .panes
            .len(),
        2
    );
    driver.send(Command::Key("Escape", false, false)).await?;
    driver.send(Command::TabMenu(b_id.clone())).await?;
    let kept = driver.send(Command::Action(1, None)).await?;
    assert_eq!(kept.panes.as_slice(), std::slice::from_ref(&b_id));
    c.closed().await?;
    assert!(Arc::ptr_eq(&b_screen, &b.screen().unwrap()));
    assert_eq!(b_generation, b.generation());
    let only = driver.send(Command::TabMenu(b_id.clone())).await?;
    assert!(!only.enabled(1));
    assert_eq!(driver.send(Command::Action(1, None)).await?.panes.len(), 1);
    driver.send(Command::Key("Escape", false, false)).await?;
    b.input(TerminalInput::Write(
        b"for /L %i in (1,1,100) do @echo FSTTY_MENU_SCROLL_%i\r".to_vec(),
    ))
    .await?;
    wait_text(&b, "FSTTY_MENU_SCROLL_100").await?;
    for _ in 0..3 {
        driver.send(Command::Read).await?;
    }
    b_screen.lock().unwrap().scroll(5);
    let offset = b_screen.lock().unwrap().offset();
    assert!(offset > 0);
    driver.send(Command::FocusTerminal).await?;
    driver.send(Command::InstallClipboard).await?;
    let content = driver.send(Command::PointerMenu).await?;
    assert!(content.open && content.items.len() == 6);
    assert!(
        !content.enabled(10) && content.enabled(11) && !content.enabled(14) && content.enabled(15)
    );
    assert!(content
        .items
        .iter()
        .any(|i| i.0 == 15 && i.1 == if english { "Stop" } else { "停止" }));
    assert_eq!(content.active, 1);
    assert_eq!(b_screen.lock().unwrap().offset(), offset);
    let expired = content.token.clone();
    driver.send(Command::Reattach).await?;
    assert!(!driver.send(Command::Read).await?.open);
    driver.send(Command::Action(15, Some(expired))).await?;
    assert!(b.accepts_input());
    driver.send(Command::PointerMenu).await?;
    driver.send(Command::Key("Home", false, false)).await?;
    assert_eq!(driver.send(Command::Read).await?.active, 1);
    driver.send(Command::Key("ArrowDown", false, false)).await?;
    driver.send(Command::Key("Enter", false, false)).await?;
    driver.send(Command::Key("Enter", true, false)).await?;
    assert!(b_screen.lock().unwrap().selection().is_some());
    driver.send(Command::PointerMenu).await?;
    let copied = driver.send(Command::Action(10, None)).await?;
    assert!(copied.clipboard.contains("FSTTY_MENUS_B"));
    assert!(b_screen.lock().unwrap().selection().is_none());
    driver
        .send(Command::Clipboard(String::new(), false, true))
        .await?;
    driver.send(Command::PointerMenu).await?;
    driver.send(Command::Action(12, None)).await?;
    driver.send(Command::PointerMenu).await?;
    driver.send(Command::Action(10, None)).await?;
    assert!(b.snapshot().issue.unwrap().contains("write failed"));
    driver.send(Command::Read).await?;
    assert!(driver
        .send(Command::Read)
        .await?
        .status
        .contains("write failed"));
    assert!(b_screen.lock().unwrap().selection().is_some());
    driver
        .send(Command::Clipboard(String::new(), true, false))
        .await?;
    driver.send(Command::PointerMenu).await?;
    driver.send(Command::Action(11, None)).await?;
    assert!(b.snapshot().issue.unwrap().contains("read failed"));
    driver
        .send(Command::Clipboard("FSTTY_PASTE_ONLY".into(), false, false))
        .await?;
    driver.send(Command::PointerMenu).await?;
    driver.send(Command::Action(11, None)).await?;
    contains(&b, "FSTTY_PASTE_ONLY").await?;
    b.input(TerminalInput::Write(vec![27])).await?;
    driver.send(Command::PointerMenu).await?;
    driver.send(Command::Action(13, None)).await?;
    assert_eq!(b_screen.lock().unwrap().history_lines(), 0);
    assert!(b_screen.lock().unwrap().selection().is_none());
    assert_eq!(b_generation, b.generation());
    assert!(Arc::ptr_eq(&b_screen, &b.screen().unwrap()));
    let old_menu = driver.send(Command::PointerMenu).await?;
    driver.send(Command::Action(15, None)).await?;
    b.closed().await?;
    assert_eq!(b.snapshot().phase, Phase::Closed);
    assert_eq!(
        driver.send(Command::Read).await?.panes.as_slice(),
        std::slice::from_ref(&b_id)
    );
    let stopped = driver.send(Command::PointerMenu).await?;
    assert!(stopped.enabled(14) && !stopped.enabled(11) && !stopped.enabled(15));
    driver.send(Command::Action(14, None)).await?;
    let next = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(t) = workspace.terminals().into_iter().find(|t| {
                t.id() == b.id() && !t.same_instance(&b) && t.snapshot().phase == Phase::Running
            }) {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(io::Error::other)?;
    assert_eq!(next.id(), b.id());
    assert_ne!(next.generation(), b_generation);
    assert!(!Arc::ptr_eq(&b_screen, &next.screen().unwrap()));
    assert!(b
        .try_input(TerminalInput::Write(b"stale".to_vec()))
        .is_err());
    for _ in 0..3 {
        driver.send(Command::Read).await?;
    }
    driver.send(Command::InstallClipboard).await?;
    let restarted = driver.send(Command::PointerMenu).await?;
    assert!(restarted.open);
    driver
        .send(Command::Action(15, Some(old_menu.token)))
        .await?;
    assert!(next.accepts_input());
    driver.send(Command::Key("Escape", false, false)).await?;
    // A target removed outside the menu cannot make a late close-all act on its survivor.
    let d = workspace.start(local(LocalShell::Cmd, false))?;
    wait_running(&d).await?;
    visible(&driver, 2).await?;
    let stale = driver.send(Command::TabMenu(d.id().to_string())).await?;
    workspace.close_tab(d.id());
    d.closed().await?;
    driver.send(Command::Action(2, Some(stale.token))).await?;
    visible(&driver, 1).await?;
    assert!(next.accepts_input());
    let e = workspace.start(local(LocalShell::Cmd, false))?;
    wait_running(&e).await?;
    visible(&driver, 2).await?;
    driver.send(Command::TabMenu(b_id)).await?;
    let empty = driver.send(Command::Action(2, None)).await?;
    assert!(empty.panes.is_empty());
    assert_eq!(empty.selected, "");
    next.closed().await?;
    e.closed().await?;
    assert!(workspace.terminals().is_empty());
    let recovery_path = std::env::temp_dir().join(format!(
        "fstty-native-menu-recovery-{}",
        uuid::Uuid::new_v4()
    ));
    let mut target = local(LocalShell::Cmd, false);
    if let crate::runtime::Open::Local(ref mut session)
    | crate::runtime::Open::Quick(ref mut session) = target
    {
        session.starting_directory = recovery_path.to_string_lossy().into_owned();
    }
    let failed = workspace.start(target)?;
    tokio::time::timeout(Duration::from_secs(8), async {
        while !matches!(failed.snapshot().phase, Phase::Failed(_)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(io::Error::other)?;
    assert!(failed.screen().is_none());
    visible(&driver, 1).await?;
    driver.send(Command::FocusTerminal).await?;
    let empty = driver.send(Command::PointerMenu).await?;
    assert!(empty.open && empty.enabled(14));
    for action in [10, 11, 12, 13, 15] {
        assert!(!empty.enabled(action));
    }
    std::fs::create_dir(&recovery_path)?;
    struct RemoveDirectory(std::path::PathBuf);
    impl Drop for RemoveDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.0);
        }
    }
    let _directory = RemoveDirectory(recovery_path);
    driver.send(Command::Action(14, None)).await?;
    let recovered = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(t) = workspace.terminals().into_iter().find(|t| {
                t.id() == failed.id()
                    && !t.same_instance(&failed)
                    && t.snapshot().phase == Phase::Running
            }) {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(io::Error::other)?;
    assert_eq!(recovered.id(), failed.id());
    recovered
        .input(TerminalInput::Write(b"echo FSTTY_RECOVERED\r".to_vec()))
        .await?;
    wait_text(&recovered, "FSTTY_RECOVERED").await?;
    visible(&driver, 1).await?;
    driver
        .send(Command::TabMenu(recovered.id().to_string()))
        .await?;
    driver.send(Command::Action(2, None)).await?;
    recovered.closed().await?;
    assert!(workspace.terminals().is_empty());
    Ok(())
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: fstty_core::shortcuts::Controller,
    english: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut terms = Vec::new();
    for marker in ["A", "B", "C"] {
        let t = workspace.start(local(LocalShell::Cmd, false))?;
        executor.block_on(async {
            wait_running(&t).await?;
            t.input(TerminalInput::Write(
                format!("echo FSTTY_MENUS_{marker}\r").into_bytes(),
            ))
            .await?;
            wait_text(&t, &format!("FSTTY_MENUS_{marker}")).await
        })?;
        terms.push(t);
    }
    let (probe, driver) = Probe::new();
    let done = probe.done.clone();
    let app = workspace.clone();
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(driver, app, terms.try_into().ok().unwrap(), english).await
    });
    let window = show_window(
        workspace.clone(),
        choices,
        appearance,
        shortcuts,
        WindowChecks {
            duration: Some(Duration::from_secs(90)),
            menus: Some(probe),
            ..Default::default()
        },
    );
    executor.block_on(task)??;
    window?;
    println!("menus: compiled bilingual tab/content menus, stable keys and stale tokens, focus/IME/repeat guards, injected clipboard success/failures, SDK bracketed paste and binary mouse contract, unchanged screens until restart, retained stopped output, same-tab new generation, late input rejected, batch close and orphan menu rejection; english={english}; no OS clipboard or physical input");
    Ok(())
}
