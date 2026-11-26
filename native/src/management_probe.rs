//! Compiled UI callbacks, real SQLite/local Host and injected file picker. No OS input injection.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalInput, Workspace},
    show_window, LocalShell, NativeHost, NativeWindow, WindowChecks,
};
use fstty_core::{
    desktop_actions::{self, Outcome, Request},
    models::AppError,
    shortcuts::Controller,
    window_preferences::Preferences,
};
use slint::ComponentHandle;
use std::{
    io,
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tokio::sync::{oneshot, Semaphore};
pub struct Fixture {
    requests: Mutex<Vec<Request>>,
    reply: Mutex<Result<Outcome, AppError>>,
    gate: Semaphore,
}
pub fn fixture() -> Arc<Fixture> {
    static V: OnceLock<Arc<Fixture>> = OnceLock::new();
    V.get_or_init(|| {
        Arc::new(Fixture {
            requests: Mutex::new(vec![]),
            reply: Mutex::new(Ok(Outcome::HistoryFile(None))),
            gate: Semaphore::new(0),
        })
    })
    .clone()
}
impl desktop_actions::Platform for Fixture {
    fn perform(&self, r: Request) -> desktop_actions::ResultFuture<'_> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(r);
            self.gate.acquire().await.unwrap().forget();
            self.reply.lock().unwrap().clone()
        })
    }
}
impl Fixture {
    fn release(&self, path: Option<String>) {
        *self.reply.lock().unwrap() = Ok(Outcome::HistoryFile(path));
        self.gate.add_permits(1);
    }
}
type Message = (Command, oneshot::Sender<Snapshot>);
#[derive(Clone)]
pub struct Probe {
    pending: Arc<Mutex<Option<Message>>>,
    rx: Arc<Mutex<mpsc::Receiver<Message>>>,
    done: Arc<AtomicBool>,
}
#[derive(Clone)]
struct Driver(mpsc::SyncSender<Message>);
enum Command {
    Read,
    Settings(bool),
    Action(i32),
    Accept(bool),
    Key(&'static str, bool),
    Resize,
    Max(bool),
    Capture(&'static str),
    Quit,
}
struct Snapshot {
    busy: bool,
    loaded: bool,
    dedupe: bool,
    count: String,
    confirm: i32,
    error: String,
    max: bool,
    width: f32,
    height: f32,
    saved: Preferences,
}
impl Probe {
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    pub fn tick(
        &self,
        ui: &NativeWindow,
        choices: &Rc<catalogue::Runtime>,
        keys: &crate::KeyHandler,
    ) {
        let next = self
            .pending
            .lock()
            .unwrap()
            .take()
            .or_else(|| self.rx.lock().unwrap().try_recv().ok());
        let Some((c, reply)) = next else {
            return;
        };
        match c {
            Command::Read => {}
            Command::Settings(v) => ui.invoke_settings_toggle(v),
            Command::Action(a) => {
                ui.invoke_focus_manage(a);
                ui.invoke_manage_action(a);
            }
            Command::Accept(v) => ui.invoke_manage_accept(v),
            Command::Key(k, repeat) => {
                assert!(keys(ui, k, Default::default(), repeat, false));
            }
            Command::Resize => {
                ui.window().set_maximized(false);
                ui.window().set_size(slint::LogicalSize::new(1120., 780.));
            }
            Command::Max(v) => ui.window().set_maximized(v),
            Command::Capture(name) => {
                if !capture(ui, name) {
                    *self.pending.lock().unwrap() = Some((Command::Capture(name), reply));
                    return;
                }
            }
            Command::Quit => {
                let _ = slint::quit_event_loop();
            }
        }
        let _ = reply.send(snapshot(ui, choices));
    }
}
fn snapshot(ui: &NativeWindow, c: &catalogue::Runtime) -> Snapshot {
    let size = ui.window().size();
    let scale = ui.window().scale_factor();
    Snapshot {
        busy: ui.get_manage_busy(),
        loaded: ui.get_manage_loaded(),
        dedupe: ui.get_manage_dedupe(),
        count: ui.get_manage_count().into(),
        confirm: ui.get_manage_confirm(),
        error: ui.get_manage_error().into(),
        max: ui.window().is_maximized(),
        width: size.width as f32 / scale,
        height: size.height as f32 / scale,
        saved: c.window.saved(),
    }
}
impl Driver {
    async fn send(&self, c: Command) -> io::Result<Snapshot> {
        let (tx, rx) = oneshot::channel();
        self.0.send((c, tx)).map_err(io::Error::other)?;
        tokio::time::timeout(Duration::from_secs(12), rx)
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::other)
    }
    async fn until(&self, test: impl Fn(&Snapshot) -> bool) -> io::Result<Snapshot> {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let s = self.send(Command::Read).await?;
                if test(&s) {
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
async fn scenario(d: Driver, host: NativeHost, data: PathBuf, english: bool) -> io::Result<()> {
    d.send(Command::Settings(true)).await?;
    let initial = d.until(|s| s.loaded && !s.busy).await?;
    let initial_count = initial.count.clone();
    assert!(!initial.dedupe);
    assert_eq!(d.send(Command::Action(1)).await?.confirm, 1);
    d.send(Command::Capture("dedupe-confirm")).await?;
    d.send(Command::Key("Escape", false)).await?;
    d.send(Command::Key("Escape", true)).await?;
    assert!(!d.send(Command::Read).await?.dedupe);
    d.send(Command::Action(1)).await?;
    d.send(Command::Key("Tab", false)).await?;
    d.send(Command::Key("Enter", false)).await?;
    d.send(Command::Key("Enter", true)).await?;
    d.until(|s| s.dedupe && !s.busy).await?;
    d.send(Command::Action(1)).await?;
    d.until(|s| !s.dedupe && !s.busy).await?;
    let export = data.join("history-export.json");
    fixture().release(Some(export.to_string_lossy().into()));
    d.send(Command::Action(3)).await?;
    d.until(|s| !s.busy && export.exists()).await?;
    let document = std::fs::read(&export)?;
    assert!(String::from_utf8_lossy(&document).contains("history duplicate"));
    let before = d.send(Command::Read).await?.count;
    fixture().release(None);
    d.send(Command::Action(2)).await?;
    d.until(|s| !s.busy).await?;
    assert_eq!(d.send(Command::Read).await?.count, before);
    let invalid = data.join("invalid.json");
    std::fs::write(&invalid,br#"{"version":1,"entries":[{"command":"SHOULD_NOT_COMMIT","executedAt":"2026-11-21T00:00:00Z"},{"command":"bad\u0000","executedAt":"2026-11-21T00:00:00Z"}]}"#)?;
    fixture().release(Some(invalid.to_string_lossy().into()));
    d.send(Command::Action(2)).await?;
    d.until(|s| !s.busy && !s.error.is_empty()).await?;
    assert_eq!(d.send(Command::Read).await?.count, before);
    assert!(host
        .list_command_history("SHOULD_NOT_COMMIT".into(), None)
        .await
        .map_err(io::Error::other)?
        .entries
        .is_empty());
    d.send(Command::Capture("import-error")).await?;
    fixture().release(Some(export.to_string_lossy().into()));
    d.send(Command::Action(2)).await?;
    d.until(|s| !s.busy && s.error.is_empty() && s.count != before)
        .await?;
    let before = d.send(Command::Read).await?.count;
    d.send(Command::Action(2)).await?;
    d.until(|s| s.busy).await?;
    d.send(Command::Settings(false)).await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    fixture().release(Some(export.to_string_lossy().into()));
    tokio::time::sleep(Duration::from_millis(80)).await;
    d.send(Command::Settings(true)).await?;
    d.until(|s| s.loaded && !s.busy).await?;
    assert_eq!(d.send(Command::Read).await?.count, before);
    assert_eq!(d.send(Command::Action(4)).await?.confirm, 4);
    d.send(Command::Capture("clear-confirm")).await?;
    d.send(Command::Accept(false)).await?;
    assert_eq!(d.send(Command::Read).await?.count, before);
    d.send(Command::Action(4)).await?;
    d.send(Command::Accept(true)).await?;
    d.until(|s| !s.busy && s.count == "0").await?;
    assert!(host
        .list_command_history(String::new(), None)
        .await
        .map_err(io::Error::other)?
        .entries
        .is_empty());
    let requests = fixture().requests.lock().unwrap().clone();
    assert!(requests.len() >= 5);
    for r in requests {
        assert!(matches!(r,Request::HistoryFile{owner,english:e,..}if owner!=0&&e==english));
    }
    assert_ne!(initial_count, "0");
    d.send(Command::Capture("complete")).await?;
    d.send(Command::Quit).await?;
    Ok(())
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let data = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|a| a[0] == "--data-dir")
        .map(|a| PathBuf::from(&a[1]))
        .unwrap();
    let terminal = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(async {
        crate::wait_running(&terminal).await?;
        terminal
            .input(TerminalInput::Write(
                b"echo FSTTY_HISTORY_MANAGEMENT_READY\r".to_vec(),
            ))
            .await?;
        crate::wait_text(&terminal, "FSTTY_HISTORY_MANAGEMENT_READY").await
    })?;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    executor.block_on(async {
        for c in ["history duplicate", "history duplicate", "echo 中文"] {
            host.record_remote_command(c.into()).await?;
        }
        Ok::<_, AppError>(())
    })?;
    let (tx, rx) = mpsc::sync_channel(1);
    let p = Probe {
        rx: Arc::new(Mutex::new(rx)),
        pending: Default::default(),
        done: Default::default(),
    };
    let done = p.done.clone();
    let h = host.clone();
    let en = appearance.language == fstty_core::models::Language::EnUs;
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(Driver(tx), h, data, en).await
    });
    let window = show_window(
        workspace.clone(),
        choices,
        appearance,
        shortcuts,
        WindowChecks {
            management: Some(p),
            duration: Some(Duration::from_secs(90)),
            ..Default::default()
        },
    );
    executor.block_on(task)??;
    window?;
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    println!("history management: compiled bilingual settings and confirmation callbacks; real SQLite dedupe/cancel/import/export/clear; invalid import rollback; cancelled and stale file selections; injected picker owner/language; unchanged terminal screen/generation. Physical JSON dialogs remain pending.");
    Ok(())
}
pub fn layout(
    executor: &tokio::runtime::Runtime,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: Controller,
    load: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let (tx, rx) = mpsc::sync_channel(1);
    let p = Probe {
        rx: Arc::new(Mutex::new(rx)),
        pending: Default::default(),
        done: Default::default(),
    };
    let done = p.done.clone();
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        let d = Driver(tx);
        if load {
            d.until(|s| s.max).await?;
            let s = d.send(Command::Read).await?;
            let normal = s.saved.normal.unwrap();
            assert_eq!((normal.width, normal.height), (1120, 780));
            assert!(s.saved.maximized);
            d.send(Command::Max(false)).await?;
            d.until(|s| !s.max && (s.width - 1120.).abs() < 2. && (s.height - 780.).abs() < 2.)
                .await?;
        } else {
            d.send(Command::Resize).await?;
            d.until(|s| {
                s.saved
                    .normal
                    .is_some_and(|r| r.width == 1120 && r.height == 780)
            })
            .await?;
            d.send(Command::Max(true)).await?;
            d.until(|s| s.saved.maximized).await?;
        }
        d.send(Command::Capture(if load {
            "layout-restored"
        } else {
            "layout-saved"
        }))
        .await?;
        d.send(Command::Quit).await?;
        Ok::<_, io::Error>(())
    });
    assert!(workspace.terminals().is_empty());
    let result = show_window(
        workspace.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            management: Some(p),
            duration: Some(Duration::from_secs(50)),
            ..Default::default()
        },
    );
    executor.block_on(task)??;
    result?;
    executor.block_on(choices.window.flush())?;
    println!("layout {}: actual window normal logical size 1120x780 and maximized state, fresh-process file restore, no terminals automatically started; native multi-monitor DPI remains pending",if load{"load"}else{"save"});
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
            "manage-{name}-{}.bmp",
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
