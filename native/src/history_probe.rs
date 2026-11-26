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
    Theme(i32),
    Narrow,
    Reattach,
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
        match command {
            Command::Read => {}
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
struct Finish(Arc<AtomicBool>);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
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
    let _ = driver.send(Command::Toggle).await?;
    let page = driver.ready(100).await?;
    assert!(page.more);
    assert_eq!(page.english, english);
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
    if let Err(e) = wait_text(&second, "FSTTY_HISTORY_SELECTED").await {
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
    let second = workspace.start(local(LocalShell::GitBash, false))?;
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
