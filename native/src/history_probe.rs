//! Compiled Slint callbacks + actual SQLite/local Host. No OS input injection.
use crate::{
    appearance, catalogue, history, local,
    runtime::{TerminalHandle, TerminalInput, Workspace},
    show_window, wait_running, wait_text, LocalShell, NativeWindow, TabView, WindowChecks,
};
use fstty_backend::native::NativeHost;
use slint::{ComponentHandle, Model};
use std::{
    cell::RefCell,
    io,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::oneshot;
type Message = (Command, oneshot::Sender<Snapshot>);
#[derive(Clone)]
pub struct Probe {
    rx: Arc<Mutex<mpsc::Receiver<Message>>>,
    done: Arc<AtomicBool>,
}
#[derive(Clone)]
struct Driver(mpsc::SyncSender<Message>);
enum Command {
    Read,
    Toggle,
    Query(String),
    Older,
    Choose(String, String),
    Key(&'static str, bool, bool),
    Switch(i32),
    Focus,
    Capture,
    ResizeHistory,
    CheckHistorySize,
    Theme(i32),
    Narrow,
    Reattach,
    Dismiss,
    Modal(u8, &'static str),
}
struct Snapshot {
    open: bool,
    loading: bool,
    rows: Vec<(String, String, String)>,
    error: String,
    active: i32,
    more: bool,
    english: bool,
    consumed: bool,
    modal_error: Option<String>,
}
impl Probe {
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    pub fn tick(&self, ui: &NativeWindow, history: &history::Ui, tabs: &Rc<RefCell<Vec<TabView>>>) {
        let Ok((command, reply)) = self.rx.lock().unwrap().try_recv() else {
            return;
        };
        history.sync(ui);
        let mut consumed = true;
        let mut modal_error = None;
        match command {
            Command::Read => {}
            Command::Dismiss => ui.invoke_history_cancel(),
            Command::Modal(kind, path) => {
                modal_error = modal_contract(ui, history, tabs, kind, path)
                    .err()
                    .map(|e| e.to_string());
            }
            Command::Reattach => {
                if let Some(b) = tabs
                    .borrow()
                    .get(ui.get_active_tab() as usize)
                    .and_then(|t| t.binding.as_ref())
                {
                    let mut b = b.borrow_mut();
                    b.set_attached(false);
                    b.set_attached(true);
                }
            }
            Command::Theme(i) => ui.invoke_theme_change(i),
            Command::Narrow => ui.window().set_size(slint::PhysicalSize::new(840, 640)),
            Command::ResizeHistory => {
                assert!(ui.get_history_active_visible());
                check_grips(ui, history);
            }
            Command::CheckHistorySize => {
                assert!(ui.get_history_active_visible());
                assert!(crate::workspace_probe::capture(ui, "history-resized"));
            }
            Command::Capture => {
                if let Some(dir) = std::env::var_os("FSTTY_NATIVE_CAPTURE_DIR") {
                    capture(ui, std::path::Path::new(&dir));
                }
            }
            Command::Toggle => ui.invoke_history_toggle(),
            Command::Query(q) => {
                ui.set_history_query(q.clone().into());
                ui.invoke_history_query_change(q.into());
            }
            Command::Older => ui.invoke_history_older(),
            Command::Choose(id, token) => ui.invoke_history_choose(id.into(), token.into()),
            Command::Key(code, repeat, ime) => {
                consumed = history.key(ui, code, Default::default(), repeat, ime, true);
            }
            Command::Switch(i) => ui.set_active_tab(i),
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
        }
        history.sync(ui);
        let _ = reply.send(Snapshot {
            open: ui.get_history_open(),
            loading: ui.get_history_loading() || ui.get_history_busy(),
            rows: ui
                .get_history_rows()
                .iter()
                .map(|e| (e.id.to_string(), e.command.to_string(), e.token.to_string()))
                .collect(),
            error: ui.get_history_error().to_string(),
            active: ui.get_history_active(),
            more: ui.get_history_more(),
            english: ui.get_settings_english(),
            consumed,
            modal_error,
        });
    }
}
// Same UI turn: a previously rendered history row/cancel/key arrives after a modal.
fn modal_contract(
    ui: &NativeWindow,
    history: &history::Ui,
    tabs: &Rc<RefCell<Vec<TabView>>>,
    kind: u8,
    path: &str,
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
        .ok_or_else(|| io::Error::other("history modal screen missing"))?;
    let generation = terminal.generation();
    let row = ui
        .get_history_rows()
        .row_data(0)
        .ok_or_else(|| io::Error::other("history modal row missing"))?;
    let token = ui.get_history_token();
    let index = ui.get_history_active();
    let count = ui.get_history_rows().row_count();
    let set = |value| match kind {
        0 => ui.set_settings_open(value),
        1 => ui.set_editor_open(value),
        2 => ui.set_group_open(value),
        3 => ui.set_context_open(value),
        4 => ui.set_work_menu_open(value),
        5 => ui.set_light_blocking(value),
        6 => ui.set_shell_confirm_open(value),
        _ => ui.set_manage_confirm(if value { 4 } else { -1 }),
    };
    let focused = || match kind {
        6 => ui.get_shell_confirm_focused() == 1,
        7 => ui.get_manage_confirm_focused() == 1,
        _ => true,
    };
    if path == "open" {
        history.close(ui, false);
    }
    set(true);
    if kind == 6 {
        ui.invoke_focus_shell_confirmation();
        ui.invoke_shell_confirm_next(false);
    } else if kind == 7 {
        ui.invoke_focus_manage_confirm();
        ui.invoke_manage_confirm_next(false);
    }
    let result = (|| -> io::Result<()> {
        check(focused(), format!("{path}/{kind}: modal focus unavailable"))?;
        match path {
            "choose" => {
                ui.invoke_history_choose(row.id.clone(), row.token.clone());
                check(
                    !ui.get_history_busy(),
                    format!("{path}/{kind}: modal accepted history input"),
                )?;
            }
            "open" => {
                ui.invoke_history_toggle();
                check(
                    !ui.get_history_open(),
                    format!("{path}/{kind}: history opened during modal"),
                )?;
            }
            "search" => history.open(ui, true),
            "cancel" => ui.invoke_history_cancel(),
            "key" => check(
                !history.key(ui, "Enter", Default::default(), false, false, true),
                format!("{path}/{kind}: history consumed higher-priority key"),
            )?,
            "query" => {
                ui.invoke_history_query_change("FSTTY_BLOCKED_QUERY".into());
                check(
                    ui.get_history_token() == token && ui.get_history_rows().row_count() == count,
                    format!("{path}/{kind}: blocked query replaced history"),
                )?;
            }
            _ => {
                ui.invoke_history_move(-1);
                check(
                    ui.get_history_active() == index,
                    format!("{path}/{kind}: blocked navigation changed selection"),
                )?;
            }
        }
        check(
            focused(),
            format!("{path}/{kind}: history stole modal focus"),
        )?;
        history.sync(ui);
        check(
            !ui.get_history_open() && !ui.get_history_enabled(),
            format!("{path}/{kind}: stale panel remained usable"),
        )?;
        check(
            focused(),
            format!("{path}/{kind}: completion restored terminal focus"),
        )?;
        check(
            ui.get_active_tab() == active
                && terminal.accepts_input()
                && terminal.generation() == generation
                && Arc::ptr_eq(&screen, &terminal.screen().unwrap()),
            format!("{path}/{kind}: terminal was replaced or stopped"),
        )?;
        Ok(())
    })();
    if result.is_err() {
        crate::workspace_probe::capture(ui, &format!("history-modal-{path}-{kind}-failure"));
    }
    history.close(ui, false);
    set(false);
    result?;
    println!("history modal: {path}/{kind} passed");
    Ok(())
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
    async fn complete(&self) -> io::Result<Snapshot> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let s = self.send(Command::Read).await?;
                if s.open && !s.loading && !s.more {
                    return Ok(s);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(io::Error::other)?
    }
    async fn ready(&self, count: usize) -> io::Result<Snapshot> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let s = self.send(Command::Read).await?;
                if s.open && !s.loading && s.rows.len() == count {
                    return Ok(s);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(io::Error::other)?
    }
}
fn check_grips(ui: &NativeWindow, history: &history::Ui) {
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    let selected = ui.get_history_active();
    let first = ui.get_history_rows().row_data(0).unwrap().id;
    let width = ui.get_history_visible_width().round() as i32;
    let height = ui.get_history_visible_height().round() as i32;
    let drag = |right: bool, top: bool, dx: f32, dy: f32| {
        let x =
            ui.get_history_x() + ui.get_history_visible_width() * if right { 1. } else { 0.5 } - 4.;
        let y = ui.get_history_y()
            + if top {
                4.
            } else {
                ui.get_history_visible_height() / 2.
            };
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        let original = (ui.get_history_width(), ui.get_history_height());
        let position = slint::LogicalPosition::new(x + dx, y + dy);
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        assert_eq!((ui.get_history_width(), ui.get_history_height()), original);
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        assert!(ui.get_history_open() && ui.get_history_grip_focused());
    };
    let key = |code: &str, k: Key| {
        assert!(!history.key(ui, code, Default::default(), false, false, true));
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: k.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: k.into() });
    };
    drag(false, true, 20., 40.);
    assert_eq!(ui.get_history_height(), height - 40);
    assert_eq!(ui.get_history_width(), 640);
    key("ArrowUp", Key::UpArrow);
    assert_eq!(ui.get_history_height(), height - 24);
    drag(true, false, -40., 30.);
    assert_eq!(ui.get_history_width(), width - 40);
    key("ArrowRight", Key::RightArrow);
    assert_eq!(ui.get_history_width(), width - 24);
    drag(true, true, -19., 13.);
    assert_eq!(
        (ui.get_history_width(), ui.get_history_height()),
        (width - 43, height - 37)
    );
    key("Enter", Key::Return);
    assert!(ui.get_history_open() && !ui.get_history_busy());
    assert_eq!(ui.get_history_active(), selected);
    assert_eq!(ui.get_history_rows().row_data(0).unwrap().id, first);
    ui.invoke_focus_history_list();
}

struct Finish(Arc<AtomicBool>);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
fn draft_is_visible(rows: &[(bool, String)], needle: &str) -> bool {
    let mut logical_line = String::new();
    for (continued, row) in rows {
        if !continued {
            logical_line.clear();
        }
        logical_line.push_str(row);
        if logical_line.contains(needle) {
            return true;
        }
    }
    false
}

async fn scenario(
    driver: Driver,
    workspace: Workspace,
    host: NativeHost,
    first: TerminalHandle,
    second: TerminalHandle,
    english: bool,
) -> io::Result<()> {
    eprintln!("history stage: open/paging");
    driver.send(Command::Focus).await?;
    let require_wrap = std::env::var_os("FSTTY_HISTORY_WRAP_DRAFT").is_some();
    let draft = if require_wrap {
        let screen = second
            .screen()
            .ok_or_else(|| io::Error::other("draft screen missing"))?;
        let t = screen.lock().unwrap();
        let cursor = t
            .cursor()
            .ok_or_else(|| io::Error::other("draft cursor missing"))?;
        let columns = usize::from(t.size().cols());
        let padding = (columns - 1 + columns - (cursor.col + 5) % columns) % columns;
        // Keep the command nonblank-prefixed so ignore_space cannot hide execution.
        format!("echo {}FSTTY_DRAFT_MUST_NOT_RUN", " ".repeat(padding)).into_bytes()
    } else {
        b"echo FSTTY_DRAFT_MUST_NOT_RUN".to_vec()
    };
    second.input(TerminalInput::Write(draft)).await?;
    eprintln!("history draft written; waiting for display");
    // Keep failure evidence in this isolated fixture, never in production I/O.
    // In particular, a queued write acknowledgement is not an echo acknowledgement.
    let started = std::time::Instant::now();
    let mut samples = std::collections::VecDeque::new();
    let displayed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (displayed, state) = {
                let screen = second.screen().unwrap();
                let t = screen.lock().unwrap();
                let rows = (0..t.size().rows() as usize)
                    .map(|row| {
                        (
                            t.row_is_wrapped(row),
                            t.row(row)
                                .into_iter()
                                .map(|cell| cell.text)
                                .collect::<String>(),
                        )
                    })
                    .collect::<Vec<_>>();
                let displayed = draft_is_visible(&rows, "FSTTY_DRAFT_MUST_NOT_RUN");
                (
                    displayed,
                    format!(
                        "size={:?} cursor={:?} generation={:?} snapshot={:?} rows={rows:?}",
                        t.size(),
                        t.cursor(),
                        second.generation(),
                        second.snapshot()
                    ),
                )
            };
            if samples
                .back()
                .is_none_or(|(_, previous)| previous != &state)
            {
                if samples.len() == 16 {
                    samples.pop_front();
                }
                samples.push_back((started.elapsed(), state));
            }
            if displayed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if let Err(error) = displayed {
        eprintln!("history draft display timeout; samples={samples:?}");
        driver.send(Command::Capture).await?;
        return Err(io::Error::other(error));
    }
    if require_wrap {
        let screen = second.screen().unwrap();
        let t = screen.lock().unwrap();
        let physical_match = (0..usize::from(t.size().rows())).any(|row| {
            t.row(row)
                .into_iter()
                .map(|cell| cell.text)
                .collect::<String>()
                .contains("FSTTY_DRAFT_MUST_NOT_RUN")
        });
        if physical_match {
            return Err(io::Error::other(
                "wrapped draft precondition was not reached",
            ));
        }
        eprintln!(
            "history draft soft-wrap verified: size={:?} cursor={:?}",
            t.size(),
            t.cursor()
        );
    }
    eprintln!("history draft displayed; waiting for caret");
    let screen = second.screen().unwrap();
    let cursor = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(cursor) = screen.lock().unwrap().cursor() {
                break cursor;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(io::Error::other)?;
    eprintln!("history draft caret before left: {cursor:?}");
    second
        .input(TerminalInput::Write(b"\x1b[D".repeat(10)))
        .await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if screen
                .lock()
                .unwrap()
                .cursor()
                .is_some_and(|now| now != cursor)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(io::Error::other)?;
    eprintln!("history draft present, caret moved into the draft");
    let _ = driver.send(Command::Toggle).await?;
    let page = driver.ready(100).await?;
    assert!(page.more);
    assert_eq!(page.english, english);
    driver.send(Command::ResizeHistory).await?;
    driver.send(Command::CheckHistorySize).await?;
    let active = page.rows[page.active as usize].0.clone();
    driver.send(Command::Older).await?;
    let all = driver.complete().await?;
    // CMD can report its readiness command before or after the Bash Host does.
    // Verify all seeded rows and unique IDs instead of assuming only one readiness record.
    assert_eq!(
        all.rows
            .iter()
            .filter(|r| r.1.starts_with("echo history-"))
            .count(),
        150
    );
    assert_eq!(
        all.rows
            .iter()
            .filter(|r| r.1 == "echo FSTTY_HISTORY_SELECTED")
            .count(),
        1
    );
    let ids = all
        .rows
        .iter()
        .map(|r| &r.0)
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(ids.len(), all.rows.len());
    assert!(!all.more);
    assert_eq!(all.rows[all.active as usize].0, active);
    for path in ["choose", "open", "search", "cancel", "key", "query", "move"] {
        for kind in [6, 5, 7, 0, 1, 2, 3, 4] {
            if driver.send(Command::Read).await?.open {
                driver.send(Command::Dismiss).await?;
            }
            driver.send(Command::Focus).await?;
            driver.send(Command::Toggle).await?;
            driver.ready(100).await?;
            if let Some(error) = driver.send(Command::Modal(kind, path)).await?.modal_error {
                return Err(io::Error::other(error));
            }
        }
    }
    driver.send(Command::Focus).await?;
    driver.send(Command::Toggle).await?;
    driver.ready(100).await?;
    driver
        .send(Command::Query("FSTTY_HISTORY_SELECTED".into()))
        .await?;
    let found = driver.ready(1).await?;
    assert_eq!(found.rows[0].1, "echo FSTTY_HISTORY_SELECTED");
    for theme in [0, 2, 6, 7] {
        driver.send(Command::Theme(theme)).await?;
        tokio::time::sleep(Duration::from_millis(150)).await;
        driver.send(Command::Capture).await?;
    }
    driver.send(Command::Narrow).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    driver.send(Command::Capture).await?;
    let draft_history = host
        .list_command_history("FSTTY_DRAFT_MUST_NOT_RUN".into(), None)
        .await
        .map_err(io::Error::other)?;
    assert!(draft_history.entries.is_empty(), "draft was executed");
    eprintln!("history stage: fill/no-execute");
    let selected = found.rows[0].clone();
    driver
        .send(Command::Choose(selected.0.clone(), page.rows[0].2.clone()))
        .await?;
    assert!(driver.send(Command::Read).await?.open);
    driver.send(Command::Key("Enter", false, true)).await?;
    assert!(driver.send(Command::Read).await?.open);
    let screen = second.screen().unwrap();
    let generation = second.generation();
    eprintln!(
        "history before fill clear={} clipboard={:?}",
        second.snapshot().local_history_clear,
        *clipboard().text.lock().unwrap()
    );
    assert!(
        driver
            .send(Command::Key("Enter", false, false))
            .await?
            .consumed
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        while driver.send(Command::Read).await?.open {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, io::Error>(())
    })
    .await
    .map_err(io::Error::other)??;
    assert!(
        driver
            .send(Command::Key("Enter", true, false))
            .await?
            .consumed
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    {
        let t = screen.lock().unwrap();
        assert!(!(0..t.size().rows() as usize).any(|r| t
            .row(r)
            .into_iter()
            .map(|c| c.text)
            .collect::<String>()
            .trim()
            == "FSTTY_HISTORY_SELECTED"));
    }
    assert_eq!(generation, second.generation());
    assert!(Arc::ptr_eq(&screen, &second.screen().unwrap()));
    eprintln!("history stage: explicit-enter");
    second.input(TerminalInput::Write(b"\r".to_vec())).await?;
    let executed = wait_text(&second, "FSTTY_HISTORY_SELECTED").await;
    if let Err(e) = executed {
        let t = screen.lock().unwrap();
        eprintln!(
            "history execution timeout size={:?} clear={} clipboard={:?} rows={:?}",
            t.size(),
            second.snapshot().local_history_clear,
            *clipboard().text.lock().unwrap(),
            (0..t.size().rows() as usize)
                .map(|r| t.row(r).into_iter().map(|c| c.text).collect::<String>())
                .collect::<Vec<_>>()
        );
        return Err(e);
    }
    eprintln!("history stage: copy-fallback");
    // CMD without a clear binding uses the legacy copy fallback. Only desktop I/O is substituted.
    driver.send(Command::Switch(0)).await?;
    if first.snapshot().local_history_control {
        first
            .input(TerminalInput::Write(
                b"ping -n 10 127.0.0.1 >nul\r".to_vec(),
            ))
            .await?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while first.snapshot().local_history_control {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(io::Error::other)?;
    }
    driver.send(Command::Toggle).await?;
    driver
        .send(Command::Query("FSTTY_HISTORY_SELECTED".into()))
        .await?;
    let copy = driver.ready(2).await?;
    let clipboard = clipboard();
    clipboard.fail.store(true, Ordering::Release);
    driver
        .send(Command::Choose(
            copy.rows[0].0.clone(),
            copy.rows[0].2.clone(),
        ))
        .await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while driver.send(Command::Read).await?.error.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, io::Error>(())
    })
    .await
    .map_err(io::Error::other)??;
    assert!(driver.send(Command::Read).await?.open);
    assert_eq!(
        *clipboard.text.lock().unwrap(),
        "echo FSTTY_HISTORY_SELECTED"
    );
    clipboard.fail.store(false, Ordering::Release);
    driver
        .send(Command::Choose(
            copy.rows[0].0.clone(),
            copy.rows[0].2.clone(),
        ))
        .await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while driver.send(Command::Read).await?.open {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, io::Error>(())
    })
    .await
    .map_err(io::Error::other)??;
    driver.send(Command::Switch(1)).await?;
    driver.send(Command::Toggle).await?;
    driver.ready(100).await?;
    eprintln!("history stage: query-error");
    driver.send(Command::Query("\n".into())).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while driver.send(Command::Read).await?.error.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, io::Error>(())
    })
    .await
    .map_err(io::Error::other)??;
    driver
        .send(Command::Query("FSTTY_HISTORY_SELECTED".into()))
        .await?;
    let latest = driver.ready(2).await?;
    eprintln!("history stage: reattach/tab-invalidation");
    driver.send(Command::Reattach).await?;
    assert!(!driver.send(Command::Read).await?.open);
    driver
        .send(Command::Choose(
            latest.rows[0].0.clone(),
            latest.rows[0].2.clone(),
        ))
        .await?;
    driver.send(Command::Toggle).await?;
    driver.ready(100).await?;
    driver.send(Command::Switch(0)).await?;
    assert!(!driver.send(Command::Read).await?.open);
    driver
        .send(Command::Choose(
            latest.rows[0].0.clone(),
            latest.rows[0].2.clone(),
        ))
        .await?;
    driver.send(Command::Toggle).await?;
    driver.ready(100).await?;
    driver.send(Command::Key("Escape", false, false)).await?;
    assert!(!driver.send(Command::Read).await?.open);
    driver.send(Command::Key("Escape", true, false)).await?;
    eprintln!("history stage: database-count");
    // The Host records the actual executed command; choosing alone never inserts a duplicate.
    let page = host
        .list_command_history("FSTTY_HISTORY_SELECTED".into(), None)
        .await
        .map_err(io::Error::other)?;
    assert_eq!(page.entries.len(), 2);
    let draft_history = host
        .list_command_history("FSTTY_DRAFT_MUST_NOT_RUN".into(), None)
        .await
        .map_err(io::Error::other)?;
    assert!(draft_history.entries.is_empty(), "draft was executed");
    workspace.close_tab(first.id());
    workspace.close_tab(second.id());
    first.closed().await?;
    second.closed().await?;
    Ok(())
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: fstty_core::shortcuts::Controller,
    english: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let first = workspace.start(local(LocalShell::Cmd, false))?;
    let insertion_shell = if std::env::args()
        .any(|a| matches!(a.as_str(), "--smoke-history-cmd" | "--smoke-history-cmd-en"))
    {
        LocalShell::Cmd
    } else {
        LocalShell::GitBash
    };
    eprintln!("history insertion shell: {insertion_shell:?}");
    let second = workspace.start(local(insertion_shell, false))?;
    executor.block_on(async {
        for t in [&first, &second] {
            wait_running(t)
                .await
                .map_err(|e| io::Error::other(format!("history startup running: {e}")))?;
            t.input(TerminalInput::Write(b"echo FSTTY_HISTORY_READY\r".to_vec()))
                .await?;
            wait_text(t, "FSTTY_HISTORY_READY")
                .await
                .map_err(|e| io::Error::other(format!("history startup echo: {e}")))?;
            if t.same_instance(&first) {
                continue;
            }
            tokio::time::timeout(Duration::from_secs(10), async {
                while !t.snapshot().local_history_control {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .map_err(|e| io::Error::other(format!("history clear binding readiness: {e}")))?;
        }
        Ok::<_, io::Error>(())
    })?;
    executor.block_on(async {
        for i in 0..150 {
            host.record_remote_command(format!("echo history-{i:03}"))
                .await?;
        }
        host.record_remote_command("echo FSTTY_HISTORY_SELECTED".into())
            .await
    })?;
    let (tx, rx) = mpsc::sync_channel(1);
    let probe = Probe {
        rx: Arc::new(Mutex::new(rx)),
        done: Default::default(),
    };
    let done = probe.done.clone();
    let app = workspace.clone();
    let host = host.clone();
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(Driver(tx), app, host, first, second, english).await
    });
    let window = show_window(
        workspace.clone(),
        choices,
        appearance,
        shortcuts,
        WindowChecks {
            duration: Some(Duration::from_secs(60)),
            history: Some(probe),
            ..Default::default()
        },
    );
    executor.block_on(task)??;
    window?;
    println!("history: real SQLite pagination/search, compiled bilingual Slint callbacks, stable selection, stale-token/tab/IME/repeat guards, local Host fill without execute, explicit Enter, unchanged screen/generation and one new executed history record; english={english}");
    Ok(())
}

fn capture(ui: &NativeWindow, dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    let image = ui.window().take_snapshot().unwrap();
    let w = image.width();
    let h = image.height();
    let size = w * h * 4;
    let mut out = Vec::with_capacity(54 + size as usize);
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
    for pixel in image.as_bytes().chunks_exact(4) {
        out.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
    }
    std::fs::write(
        dir.join(format!(
            "history-{}-{}-{}x{}.bmp",
            if ui.get_settings_english() {
                "en"
            } else {
                "zh"
            },
            ui.get_settings_theme(),
            w,
            h
        )),
        out,
    )
    .unwrap();
}

#[derive(Default)]
struct Clipboard {
    fail: AtomicBool,
    text: Mutex<String>,
}
fn clipboard() -> Arc<Clipboard> {
    static VALUE: std::sync::OnceLock<Arc<Clipboard>> = std::sync::OnceLock::new();
    VALUE.get_or_init(Default::default).clone()
}
pub fn platform() -> Arc<dyn fstty_core::desktop_actions::Platform> {
    clipboard()
}
impl fstty_core::desktop_actions::Platform for Clipboard {
    fn perform(
        &self,
        request: fstty_core::desktop_actions::Request,
    ) -> fstty_core::desktop_actions::ResultFuture<'_> {
        Box::pin(async move {
            use fstty_core::{
                desktop_actions::{Outcome, Request},
                models::AppError,
            };
            let Request::CopyText(text) = request else {
                return Err(AppError::Validation(
                    "unexpected history fixture request".into(),
                ));
            };
            *self.text.lock().unwrap() = text;
            if self.fail.load(Ordering::Acquire) {
                Err(AppError::Internal("fixture clipboard unavailable".into()))
            } else {
                Ok(Outcome::Copied)
            }
        })
    }
}

#[cfg(test)]
mod draft_tests {
    use super::draft_is_visible;
    use slint_term::core::{Terminal, TerminalSize};

    fn rows(t: &Terminal) -> Vec<(bool, String)> {
        (0..usize::from(t.size().rows()))
            .map(|row| {
                (
                    t.row_is_wrapped(row),
                    t.row(row).into_iter().map(|c| c.text).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn draft_display_matches_soft_wrapped_text_in_the_real_terminal_buffer() {
        let mut terminal = Terminal::new(TerminalSize::new(16, 6));
        terminal.feed(b"C:\\probe> echo FSTTY_DRAFT_MUST_NOT_RUN");
        let rows = rows(&terminal);
        assert!(!rows
            .iter()
            .any(|(_, row)| row.contains("FSTTY_DRAFT_MUST_NOT_RUN")));
        assert!(draft_is_visible(&rows, "FSTTY_DRAFT_MUST_NOT_RUN"));
    }

    #[test]
    fn draft_display_does_not_join_hard_lines_or_accept_incomplete_text() {
        let mut terminal = Terminal::new(TerminalSize::new(32, 6));
        terminal.feed(b"FSTTY_DRAFT_\r\nMUST_NOT_RUN\r\nFSTTY_DRAFT_MUST_NOT_RU");
        assert!(!draft_is_visible(
            &rows(&terminal),
            "FSTTY_DRAFT_MUST_NOT_RUN"
        ));
    }
}
