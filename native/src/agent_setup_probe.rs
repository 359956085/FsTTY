//! Real compiled modal and CMD; client writes, credentials and clipboard are controlled here.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalInput, Workspace},
    show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow, WindowChecks,
};
use fstty_core::{
    agent_setup::{
        self, Action, LocalAgentCapability as Capability, LocalAgentConfigureResult as ResultRow,
        LocalAgentSetupState as Setup, LocalAgentStepStatus as Step, LocalAgentTarget as Target,
        LocalAgentTransport as Transport, Outcome, Store, Task,
    },
    desktop_actions::{self, Request},
    mcp_transport,
    models::AppError,
};
use slint::{ComponentHandle, Model};
use std::{
    collections::VecDeque,
    io,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tokio::sync::oneshot;
type Reply = oneshot::Sender<Result<Outcome, AppError>>;
type CopyReply = oneshot::Sender<Result<desktop_actions::Outcome, AppError>>;
struct Fixture {
    queue: Mutex<VecDeque<(Action, Reply)>>,
    copies: Mutex<VecDeque<(String, CopyReply)>>,
    values: Mutex<mcp_transport::Values>,
    count: AtomicUsize,
    copy_count: AtomicUsize,
}
fn fixture() -> Arc<Fixture> {
    static VALUE: OnceLock<Arc<Fixture>> = OnceLock::new();
    VALUE
        .get_or_init(|| {
            Arc::new(Fixture {
                queue: Default::default(),
                copies: Default::default(),
                values: Mutex::new(mcp_transport::Values {
                    stdio: false,
                    http: false,
                    port: 37653,
                    running: false,
                    running_port: None,
                }),
                count: AtomicUsize::new(0),
                copy_count: AtomicUsize::new(0),
            })
        })
        .clone()
}
impl Store for Fixture {
    fn run(&self, a: Action) -> Task<'_> {
        let (tx, rx) = oneshot::channel();
        self.count.fetch_add(1, Ordering::SeqCst);
        self.queue.lock().unwrap().push_back((a, tx));
        Box::pin(async {
            rx.await
                .map_err(|_| AppError::Internal("fixture ended".into()))?
        })
    }
}
impl mcp_transport::Store for Fixture {
    fn run(&self, a: mcp_transport::Action) -> mcp_transport::Task<'_> {
        Box::pin(async move {
            let mut v = self.values.lock().unwrap();
            match a {
                mcp_transport::Action::Read => {}
                mcp_transport::Action::Port(p) => v.port = p,
                _ => return Err(AppError::Validation("unexpected transport mutation".into())),
            }
            Ok(mcp_transport::Outcome::Values(v.clone()))
        })
    }
}
impl desktop_actions::Platform for Fixture {
    fn perform(&self, a: Request) -> desktop_actions::ResultFuture<'_> {
        let Request::CopyText(text) = a else {
            return Box::pin(async {
                Err(AppError::Validation("unexpected desktop request".into()))
            });
        };
        let (tx, rx) = oneshot::channel();
        self.copy_count.fetch_add(1, Ordering::SeqCst);
        self.copies.lock().unwrap().push_back((text, tx));
        Box::pin(async {
            rx.await
                .map_err(|_| AppError::Internal("copy fixture ended".into()))?
        })
    }
}
impl Fixture {
    async fn next(&self) -> io::Result<(Action, Reply)> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(v) = self.queue.lock().unwrap().pop_front() {
                    return v;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(io::Error::other)
    }
    async fn copy(&self) -> io::Result<(String, CopyReply)> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(v) = self.copies.lock().unwrap().pop_front() {
                    return v;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(io::Error::other)
    }
    fn reply(&self, tx: Reply, r: Result<Outcome, AppError>) {
        if let Ok(Outcome::Configured { values, .. }) = &r {
            *self.values.lock().unwrap() = values.clone();
        }
        assert!(tx.send(r).is_ok());
    }
}
pub fn install(
    choices: &mut Rc<catalogue::Runtime>,
    handle: tokio::runtime::Handle,
    prompt: String,
) {
    let c = Rc::get_mut(choices).expect("install before window");
    c.agent_setup = agent_setup::Controller::new(fixture(), handle.clone(), prompt);
    c.mcp_transport = mcp_transport::Controller::new(fixture(), handle.clone());
    c.desktop = desktop_actions::Controller::new(fixture(), handle);
}
enum Command {
    Open,
    Page,
    Focus(i32),
    Guide(bool),
    Setup(bool),
    Read,
    Close,
    Refresh,
    Configure,
    Select(i32, bool),
    Click,
    Hide,
    Restore,
    Theme(i32),
    Capture(&'static str),
    Resize,
    Port,
    Key(&'static str, bool, bool, bool),
}
#[derive(Debug)]
struct View {
    x: f32,
    y: f32,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    open: bool,
    busy: bool,
    writing: bool,
    configure: bool,
    close: bool,
    first: bool,
    rows: usize,
    error: String,
    message: String,
    focus: i32,
    http: bool,
    address: String,
}
type Message = (Command, oneshot::Sender<View>);
#[derive(Clone)]
pub struct Probe {
    rx: Arc<Mutex<mpsc::Receiver<Message>>>,
    done: Arc<AtomicBool>,
}
struct Driver(mpsc::SyncSender<Message>);
struct Finish(Arc<AtomicBool>);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
impl Probe {
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    pub fn tick(&self, ui: &NativeWindow, key: &crate::KeyHandler) {
        let Ok((c, tx)) = self.rx.lock().unwrap().try_recv() else {
            return;
        };
        match c {
            Command::Open => ui.invoke_settings_toggle(true),
            Command::Page => ui.invoke_show_transports(),
            Command::Guide(h) => ui.invoke_agent_guide(h),
            Command::Setup(h) => ui.invoke_agent_setup(h),
            Command::Read => {}
            Command::Focus(i) => ui.invoke_focus_agent(i),
            Command::Close => ui.invoke_agent_close(),
            Command::Refresh => ui.invoke_agent_refresh(),
            Command::Configure => ui.invoke_agent_configure(),
            Command::Select(i, on) => ui.invoke_agent_select(i, on),
            Command::Hide => ui.set_settings_open(false),
            Command::Restore => {
                ui.set_settings_open(true);
                ui.invoke_show_transports();
            }
            Command::Theme(i) => ui.invoke_theme_change(i),
            Command::Capture(n) => assert!(crate::workspace_probe::capture(ui, n)),
            Command::Resize => ui.window().set_size(slint::LogicalSize::new(960., 640.)),
            Command::Port => ui.invoke_transport_edit("37654".into()),
            Command::Key(c, shift, repeat, composing) => {
                key(
                    ui,
                    c,
                    fstty_core::font_input::Modifiers {
                        shift,
                        ..Default::default()
                    },
                    repeat,
                    composing,
                );
            }
            Command::Click => {
                ui.invoke_observe_agent();
                use slint::platform::{PointerEventButton, WindowEvent};
                let position =
                    slint::LogicalPosition::new(ui.get_agent_first_x(), ui.get_agent_first_y());
                ui.window()
                    .dispatch_event(WindowEvent::PointerMoved { position });
                ui.window().dispatch_event(WindowEvent::PointerPressed {
                    position,
                    button: PointerEventButton::Left,
                });
                ui.window().dispatch_event(WindowEvent::PointerReleased {
                    position,
                    button: PointerEventButton::Left,
                });
            }
        }
        ui.invoke_observe_agent();
        let _ = tx.send(View {
            x: ui.get_agent_first_x(),
            y: ui.get_agent_first_y(),
            left: ui.get_agent_list_left(),
            right: ui.get_agent_list_right(),
            top: ui.get_agent_list_top(),
            bottom: ui.get_agent_list_bottom(),
            open: ui.get_agent_open(),
            busy: ui.get_agent_busy(),
            writing: ui.get_agent_writing(),
            configure: ui.get_agent_configure_enabled(),
            close: ui.get_agent_close_enabled(),
            first: ui.get_agent_first_selected(),
            rows: ui.get_agent_rows().row_count(),
            error: ui.get_agent_error().into(),
            message: ui.get_agent_message().into(),
            focus: ui.get_agent_focus(),
            http: ui.get_agent_http(),
            address: ui.get_agent_address().into(),
        });
    }
}
impl Driver {
    async fn send(&self, c: Command) -> io::Result<View> {
        if matches!(c, Command::Capture(_)) {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let (tx, rx) = oneshot::channel();
        self.0
            .send((c, tx))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .map_err(io::Error::other)?
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
    async fn settled(&self, c: &agent_setup::Controller) -> io::Result<View> {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut previous_geometry = None;
        loop {
            let v = self.send(Command::Read).await?;
            let geometry = (
                v.x.to_bits(),
                v.y.to_bits(),
                v.left.to_bits(),
                v.right.to_bits(),
                v.top.to_bits(),
                v.bottom.to_bits(),
            );
            let stable = previous_geometry == Some(geometry);
            previous_geometry = Some(geometry);
            let inside = v.x > v.left && v.x < v.right && v.y > v.top && v.y < v.bottom;
            let status = c.status();
            let successful_view = status.loaded
                && status.capabilities.len() == Target::ALL.len()
                && v.rows == Target::ALL.len()
                && v.first == status.selected.contains(&Target::Codex)
                && inside
                && stable;
            let failed_detection = !status.loaded
                && status.error.is_some()
                && v.error == status.error.as_deref().unwrap_or_default()
                && status.capabilities.is_empty()
                && status.selected.is_empty()
                && v.rows == 0
                && !v.configure;
            if !v.busy && (!v.open || successful_view || failed_detection) {
                return Ok(v);
            }
            if tokio::time::Instant::now() > end {
                self.send(Command::Capture("agent-settle-failed")).await?;
                return Err(io::Error::other(format!("Agent UI did not settle: {v:?}")));
            }
            tokio::task::yield_now().await;
        }
    }
}
fn inspected(ready: bool) -> Outcome {
    let f = fixture();
    let values = f.values.lock().unwrap().clone();
    Outcome::Inspected {
        capabilities: Target::ALL
            .into_iter()
            .enumerate()
            .map(|(i, target)| Capability {
                target,
                installed: i != 1 && i != 7,
                state: match i {
                    1 | 7 => Setup::NotDetected,
                    3 => Setup::Outdated,
                    4 => Setup::Invalid,
                    _ => Setup::Missing,
                },
                detail: None,
            })
            .collect(),
        values,
        runtime_ready: ready,
    }
}
fn configured() -> Outcome {
    let f = fixture();
    let mut values = f.values.lock().unwrap().clone();
    values.http = true;
    values.running = true;
    values.running_port = Some(values.port);
    Outcome::Configured {
        results: Target::ALL
            .into_iter()
            .filter(|t| !matches!(t, Target::Claude | Target::TraeCn))
            .map(|target| ResultRow {
                target,
                mcp_status: if target == Target::GeminiCli {
                    Step::Failed
                } else {
                    Step::Configured
                },
                prompt_status: if matches!(target, Target::Cursor | Target::Trae) {
                    Step::ManualRequired
                } else {
                    Step::Configured
                },
                message: (target == Target::GeminiCli).then(|| {
                    "Existing configuration is invalid; left unchanged / 原配置无效，已保留".into()
                }),
            })
            .collect(),
        values,
    }
}
async fn open(
    d: &Driver,
    f: &Fixture,
    c: &agent_setup::Controller,
    http: bool,
    ready: bool,
) -> io::Result<View> {
    d.send(Command::Setup(http)).await?;
    let (a, tx) = f.next().await?;
    assert!(matches!(a,Action::Inspect(t)if(t==Transport::Http)==http));
    f.reply(tx, Ok(inspected(ready)));
    d.settled(c).await
}
async fn scenario(
    d: Driver,
    c: agent_setup::Controller,
    a: fstty_core::appearance::AppearanceController,
) -> io::Result<()> {
    let f = fixture();
    d.send(Command::Open).await?;
    d.send(Command::Page).await?;
    d.settled(&c).await?;
    d.send(Command::Guide(false)).await?;
    let (text, tx) = f.copy().await?;
    assert_eq!(text, c.prompt());
    d.send(Command::Guide(false)).await?;
    assert_eq!(f.copy_count.load(Ordering::SeqCst), 1);
    assert!(tx
        .send(Err(AppError::Internal("clipboard unavailable".into())))
        .is_ok());
    assert!(!d.settled(&c).await?.error.is_empty());
    d.send(Command::Guide(true)).await?;
    let (text, tx) = f.copy().await?;
    assert_eq!(text, c.prompt());
    assert!(tx.send(Ok(desktop_actions::Outcome::Copied)).is_ok());
    assert!(!d.settled(&c).await?.message.is_empty());
    d.send(Command::Setup(false)).await?;
    let (_, tx) = f.next().await?;
    d.send(Command::Close).await?;
    f.reply(tx, Ok(inspected(true)));
    c.wait().await;
    assert!(!d.settled(&c).await?.open);
    let v = open(&d, &f, &c, false, false).await?;
    assert!(v.open && !v.http && !v.configure && v.rows == 8);
    d.send(Command::Capture("agent-no-runtime")).await?;
    d.send(Command::Refresh).await?;
    let (_, tx) = f.next().await?;
    f.reply(
        tx,
        Err(AppError::Persistence("fixture detection failure".into())),
    );
    assert!(!d.settled(&c).await?.error.is_empty());
    d.send(Command::Refresh).await?;
    let (_, tx) = f.next().await?;
    f.reply(tx, Ok(inspected(true)));
    assert!(d.settled(&c).await?.configure);
    d.send(Command::Close).await?;
    d.send(Command::Port).await?;
    let v = open(&d, &f, &c, true, true).await?;
    assert!(v.http && v.address.contains("37654"));
    d.send(Command::Click).await?;
    let clicked = d.settled(&c).await?;
    if clicked.first {
        d.send(Command::Capture("agent-click-failed")).await?;
        return Err(io::Error::other(format!(
            "Native checkbox click did not select requested value: {clicked:?}"
        )));
    }
    d.send(Command::Click).await?;
    assert!(d.settled(&c).await?.first);
    d.send(Command::Select(1, true)).await?;
    assert!(!d.settled(&c).await?.error.is_empty());
    d.send(Command::Focus(0)).await?;
    d.send(Command::Key("Tab", false, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focus, 1);
    d.send(Command::Key("Tab", true, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focus, 0);
    d.send(Command::Key("Escape", false, false, true)).await?;
    assert!(d.send(Command::Read).await?.open);
    d.send(Command::Configure).await?;
    let (action, tx) = f.next().await?;
    assert!(
        matches!(action,Action::Configure{expected_port:37654,targets,..}if !targets.contains(&Target::Claude)&&targets.len()==6)
    );
    let v = d.send(Command::Read).await?;
    assert!(v.writing && !v.close);
    d.send(Command::Close).await?;
    assert!(d.send(Command::Read).await?.open);
    f.reply(tx, Ok(configured()));
    let (text, copy) = f.copy().await?;
    assert_eq!(text, c.prompt());
    assert!(copy
        .send(Err(AppError::Internal("clipboard retry required".into())))
        .is_ok());
    let v = d.settled(&c).await?;
    assert!(v.open && !v.error.is_empty());
    d.send(Command::Capture("agent-partial-copy-error")).await?;
    d.send(Command::Guide(true)).await?;
    let (_, copy) = f.copy().await?;
    assert!(copy.send(Ok(desktop_actions::Outcome::Copied)).is_ok());
    assert!(!d.settled(&c).await?.message.is_empty());
    d.send(Command::Close).await?;
    open(&d, &f, &c, true, true).await?;
    d.send(Command::Configure).await?;
    let (_, tx) = f.next().await?;
    d.send(Command::Hide).await?;
    d.send(Command::Read).await?;
    let copies = f.copy_count.load(Ordering::SeqCst);
    f.reply(tx, Ok(configured()));
    c.wait().await;
    assert!(!d.settled(&c).await?.open);
    assert!(c.status().configured && c.status().open);
    assert_eq!(f.copy_count.load(Ordering::SeqCst), copies);
    d.send(Command::Restore).await?;
    let v = d.settled(&c).await?;
    assert!(v.open && !v.writing && v.close);
    assert_eq!(f.copy_count.load(Ordering::SeqCst), copies);
    d.send(Command::Capture("agent-restored")).await?;
    d.send(Command::Close).await?;
    let stdio = [
        "agent-stdio-system",
        "agent-stdio-light",
        "agent-stdio-dark",
        "agent-stdio-terracotta",
        "agent-stdio-mint",
        "agent-stdio-lavender",
        "agent-stdio-rainbow",
        "agent-stdio-ice",
    ];
    let http = [
        "agent-http-system",
        "agent-http-light",
        "agent-http-dark",
        "agent-http-terracotta",
        "agent-http-mint",
        "agent-http-lavender",
        "agent-http-rainbow",
        "agent-http-ice",
    ];
    for i in 0..8 {
        d.send(Command::Theme(i as i32)).await?;
        a.flush().await.map_err(io::Error::other)?;
        open(&d, &f, &c, false, true).await?;
        d.send(Command::Capture(stdio[i])).await?;
        d.send(Command::Close).await?;
        open(&d, &f, &c, true, true).await?;
        d.send(Command::Capture(http[i])).await?;
        d.send(Command::Close).await?;
    }
    d.send(Command::Resize).await?;
    open(&d, &f, &c, true, true).await?;
    d.send(Command::Capture("agent-narrow")).await?;
    d.send(Command::Key("Escape", false, false, false)).await?;
    assert!(!d.settled(&c).await?.open);
    d.send(Command::Key("Escape", false, true, false)).await?;
    Ok(())
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: fstty_core::shortcuts::Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let terminal = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(wait_running(&terminal))?;
    let mut bytes = b"ping -n 2 127.0.0.1 >nul & echo FSTTY_AGENT_BACKGROUND".to_vec();
    bytes.push(13);
    executor.block_on(terminal.input(TerminalInput::Write(bytes)))?;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    let original = host.settings()?;
    let (tx, rx) = mpsc::sync_channel(1);
    let done = Arc::new(AtomicBool::new(false));
    let probe = Probe {
        rx: Arc::new(Mutex::new(rx)),
        done: done.clone(),
    };
    let c = choices.agent_setup.clone();
    let a = appearance.controller.clone();
    let task = executor.spawn(async move {
        let _done = Finish(done);
        scenario(Driver(tx), c, a).await
    });
    let window = show_window(
        workspace.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            agent: Some(probe),
            duration: Some(Duration::from_secs(65)),
            ..Default::default()
        },
    );
    let result = executor.block_on(task)?;
    window?;
    result?;
    executor.block_on(choices.agent_setup.wait());
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    executor.block_on(wait_text(&terminal, "FSTTY_AGENT_BACKGROUND"))?;
    assert_eq!(
        host.settings()?.terminal_font_size,
        original.terminal_font_size
    );
    println!("Agent setup: real native checkbox/focus/modal and CMD, original guide copy, cancellation and late detection, port preparation, selected/disabled clients, partial results, clipboard retry, protected writes and hidden-view result retention without late clipboard writes, eight themes and narrow view passed; client writes/credentials/clipboard controlled in this window fixture");
    Ok(())
}
