//! Real native window/CMD; HTTP credentials/listeners and clipboard are controlled here.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalInput, Workspace},
    show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow, WindowChecks,
};
use fstty_core::{
    desktop_actions::{self, Request},
    mcp_transport::{self, Action, Client, Outcome, Store, Task, Transport, Values},
    models::AppError,
};
use slint::ComponentHandle;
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
#[derive(Default)]
struct Fixture {
    queue: Mutex<VecDeque<(Action, Reply)>>,
    count: AtomicUsize,
    copies: Mutex<Vec<String>>,
    fail_copy: AtomicBool,
}
fn fixture() -> Arc<Fixture> {
    static VALUE: OnceLock<Arc<Fixture>> = OnceLock::new();
    VALUE.get_or_init(|| Arc::new(Fixture::default())).clone()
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
impl desktop_actions::Platform for Fixture {
    fn perform(&self, a: Request) -> desktop_actions::ResultFuture<'_> {
        Box::pin(async move {
            let Request::CopyText(text) = a else {
                return Err(AppError::Validation("unexpected desktop request".into()));
            };
            self.copies.lock().unwrap().push(text);
            if self.fail_copy.swap(false, Ordering::SeqCst) {
                Err(AppError::Internal("fixture clipboard unavailable".into()))
            } else {
                Ok(desktop_actions::Outcome::Copied)
            }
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
}
pub fn install(choices: &mut Rc<catalogue::Runtime>, handle: tokio::runtime::Handle) {
    let c = Rc::get_mut(choices).expect("probe must install before window creation");
    c.mcp_transport = mcp_transport::Controller::new(fixture(), handle.clone());
    c.desktop = desktop_actions::Controller::new(fixture(), handle);
}
enum Command {
    Open,
    Page,
    Read,
    Action(i32, bool),
    Edit(&'static str),
    Commit(&'static str),
    ClickStdio,
    Config(bool),
    Client(i32),
    Close,
    Copy,
    ForceHide,
    Theme(i32),
    Capture(&'static str),
    Resize,
    Key(&'static str, bool, bool, bool),
}
#[derive(Debug)]
struct View {
    confirmed: bool,
    busy: bool,
    stdio: bool,
    actual_stdio: bool,
    http: bool,
    actual_http: bool,
    port: String,
    actual_port: String,
    error: String,
    open: bool,
    preview: String,
    actual_preview: String,
    client: i32,
    actual_client: i32,
    config_error: String,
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
            Command::Read => {}
            Command::Action(i, v) => ui.invoke_transport_action(i, v),
            Command::Edit(t) => ui.invoke_transport_edit(t.into()),
            Command::Commit(t) => ui.invoke_transport_commit(t.into()),
            Command::Config(h) => ui.invoke_config_open_request(h),
            Command::Client(i) => ui.invoke_config_select(i),
            Command::Close => ui.invoke_config_close(),
            Command::Copy => ui.invoke_config_copy(),
            Command::ForceHide => ui.set_settings_open(false),
            Command::Theme(i) => ui.invoke_theme_change(i),
            Command::Capture(n) => assert!(crate::workspace_probe::capture(ui, n)),
            Command::Resize => ui.window().set_size(slint::LogicalSize::new(960., 640.)),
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
            Command::ClickStdio => {
                use slint::platform::{PointerEventButton, WindowEvent};
                let position = slint::LogicalPosition::new(
                    ui.get_transport_stdio_x(),
                    ui.get_transport_stdio_y(),
                );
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
        let _ = tx.send(View {
            confirmed: ui.get_transport_confirmed(),
            busy: ui.get_transport_busy() || ui.get_config_busy(),
            stdio: ui.get_transport_stdio(),
            actual_stdio: ui.get_transport_actual_stdio(),
            http: ui.get_transport_http(),
            actual_http: ui.get_transport_actual_http(),
            port: ui.get_transport_port().into(),
            actual_port: ui.get_transport_actual_port().into(),
            error: ui.get_transport_error().into(),
            open: ui.get_config_open(),
            preview: ui.get_config_text().into(),
            actual_preview: ui.get_config_actual_text().into(),
            client: ui.get_config_client(),
            actual_client: ui.get_config_actual_client(),
            config_error: ui.get_config_error().into(),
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
    async fn settled(&self) -> io::Result<View> {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let v = self.send(Command::Read).await?;
            if !v.busy
                && v.stdio == v.actual_stdio
                && v.http == v.actual_http
                && v.port == v.actual_port
                && (!v.open || (v.preview == v.actual_preview && v.client == v.actual_client))
            {
                return Ok(v);
            }
            if tokio::time::Instant::now() > end {
                self.send(Command::Capture("transport-settle-failed"))
                    .await?;
                return Err(io::Error::other(format!(
                    "transport controls did not settle: {v:?}"
                )));
            }
            tokio::task::yield_now().await;
        }
    }
}
fn values(stdio: bool, http: bool, port: u16) -> Outcome {
    Outcome::Values(Values {
        stdio,
        http,
        port,
        running: http,
        running_port: http.then_some(port),
    })
}
fn reply(tx: Reply, r: Result<Outcome, AppError>) {
    assert!(tx.send(r).is_ok());
}
async fn read(d: &Driver, f: &Fixture, port: u16) -> io::Result<()> {
    d.send(Command::Action(0, false)).await?;
    let (a, tx) = f.next().await?;
    assert!(matches!(a, Action::Read));
    reply(tx, Ok(values(true, true, port)));
    d.settled().await?;
    Ok(())
}
async fn scenario(
    d: Driver,
    c: mcp_transport::Controller,
    a: fstty_core::appearance::AppearanceController,
) -> io::Result<()> {
    let f = fixture();
    d.send(Command::Open).await?;
    d.send(Command::Page).await?;
    let (action, tx) = f.next().await?;
    assert!(matches!(action, Action::Read));
    reply(
        tx,
        Err(AppError::Persistence("fixture read failure".into())),
    );
    let v = d.settled().await?;
    assert!(!v.confirmed && !v.error.is_empty());
    d.send(Command::Action(0, false)).await?;
    let (_, tx) = f.next().await?;
    reply(tx, Ok(values(false, false, 37653)));
    assert!(!d.settled().await?.actual_stdio);
    d.send(Command::ClickStdio).await?;
    let (action, tx) = f.next().await?;
    assert!(matches!(action, Action::Stdio(true)));
    let before = f.count.load(Ordering::SeqCst);
    d.send(Command::Action(2, true)).await?;
    assert_eq!(before, f.count.load(Ordering::SeqCst));
    reply(tx, Ok(values(true, false, 37653)));
    assert!(d.settled().await?.actual_stdio);
    d.send(Command::Action(2, true)).await?;
    let (action, tx) = f.next().await?;
    assert!(matches!(action, Action::Http(true)));
    reply(tx, Ok(values(true, true, 37653)));
    assert!(d.settled().await?.actual_http);
    let count = f.count.load(Ordering::SeqCst);
    d.send(Command::Edit("65536")).await?;
    d.send(Command::Commit("65536")).await?;
    assert!(!d.settled().await?.error.is_empty());
    assert_eq!(count, f.count.load(Ordering::SeqCst));
    d.send(Command::Edit("37654")).await?;
    d.send(Command::Commit("37654")).await?;
    let (action, tx) = f.next().await?;
    assert!(matches!(action, Action::Port(37654)));
    reply(
        tx,
        Err(AppError::Persistence("fixture disk failure".into())),
    );
    assert!(!d.settled().await?.confirmed);
    read(&d, &f, 37653).await?;
    d.send(Command::Commit("37654")).await?;
    let (_, tx) = f.next().await?;
    reply(tx, Ok(values(true, true, 37654)));
    assert_eq!(d.settled().await?.actual_port, "37654");
    d.send(Command::Config(true)).await?;
    let (action, tx) = f.next().await?;
    assert!(matches!(
        action,
        Action::Preview(Transport::Http, Client::Codex)
    ));
    d.send(Command::Close).await?;
    reply(tx, Ok(Outcome::Preview("LATE_DUMMY_TOKEN".into())));
    c.wait().await;
    let v = d.settled().await?;
    assert!(!v.open && v.preview.is_empty());
    d.send(Command::Config(true)).await?;
    let (_, tx) = f.next().await?;
    reply(tx, Ok(Outcome::Preview("Codex: DUMMY_TOKEN".into())));
    assert!(d.settled().await?.open);
    d.send(Command::Key("Escape", false, false, true)).await?;
    assert!(d.send(Command::Read).await?.open);
    d.send(Command::Key("Tab", false, false, false)).await?;
    d.send(Command::Key("Tab", true, false, false)).await?;
    for i in 0..7 {
        d.send(Command::Client(i)).await?;
        let (action, tx) = f.next().await?;
        assert!(
            matches!(action,Action::Preview(Transport::Http,client) if client==Client::from_index(i).unwrap())
        );
        reply(tx, Ok(Outcome::Preview(format!("Client {i}: DUMMY_TOKEN"))));
        let v = d.settled().await?;
        assert_eq!(v.actual_client, i);
        assert!(v.actual_preview.contains("DUMMY_TOKEN"));
    }
    f.fail_copy.store(true, Ordering::SeqCst);
    d.send(Command::Copy).await?;
    let v = d.settled().await?;
    assert!(v.open && !v.config_error.is_empty());
    d.send(Command::Copy).await?;
    assert!(!d.settled().await?.open);
    assert_eq!(f.copies.lock().unwrap().len(), 2);
    d.send(Command::Action(4, false)).await?;
    let (action, tx) = f.next().await?;
    assert!(matches!(action, Action::Rotate));
    reply(tx, Ok(values(true, true, 37654)));
    d.settled().await?;
    d.send(Command::Config(false)).await?;
    let (action, tx) = f.next().await?;
    assert!(matches!(action, Action::Preview(Transport::Stdio, _)));
    d.send(Command::ForceHide).await?;
    d.send(Command::Read).await?;
    reply(tx, Ok(Outcome::Preview("LATE_STDIO".into())));
    c.wait().await;
    assert!(!d.settled().await?.open);
    d.send(Command::Open).await?;
    d.send(Command::Page).await?;
    let (_, tx) = f.next().await?;
    reply(tx, Ok(values(true, true, 37654)));
    d.settled().await?;
    let panels = [
        "transport-system",
        "transport-light",
        "transport-dark",
        "transport-terracotta",
        "transport-mint",
        "transport-lavender",
        "transport-rainbow",
        "transport-ice",
    ];
    let dialogs = [
        "config-system",
        "config-light",
        "config-dark",
        "config-terracotta",
        "config-mint",
        "config-lavender",
        "config-rainbow",
        "config-ice",
    ];
    for i in 0..8 {
        d.send(Command::Theme(i as i32)).await?;
        a.flush().await.map_err(io::Error::other)?;
        d.send(Command::Capture(panels[i])).await?;
        d.send(Command::Config(true)).await?;
        let (_, tx) = f.next().await?;
        reply(
            tx,
            Ok(Outcome::Preview(
                r#"[mcp_servers.fstty]
url = "http://<FSTTY_HOST_IP>:37654/mcp"
http_headers = { Authorization = "Bearer DUMMY_TOKEN" }"#
                    .into(),
            )),
        );
        d.settled().await?;
        d.send(Command::Capture(dialogs[i])).await?;
        d.send(Command::Close).await?;
    }
    d.send(Command::Resize).await?;
    d.send(Command::Capture("transport-narrow")).await?;
    d.send(Command::Config(true)).await?;
    let (_, tx) = f.next().await?;
    reply(tx, Ok(Outcome::Preview("HTTP DUMMY_TOKEN".into())));
    d.settled().await?;
    d.send(Command::Capture("config-narrow")).await?;
    d.send(Command::Key("Escape", false, false, false)).await?;
    assert!(!d.settled().await?.open);
    d.send(Command::Key("Escape", false, true, false)).await?;
    d.send(Command::Edit("37655")).await?;
    d.send(Command::ForceHide).await?;
    let (action, tx) = f.next().await?;
    assert!(matches!(action, Action::Port(37655)));
    reply(tx, Ok(values(true, true, 37655)));
    c.wait().await;
    assert_eq!(d.settled().await?.actual_port, "37655");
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
    executor.block_on(terminal.input(TerminalInput::Write({
        let mut bytes = b"ping -n 2 127.0.0.1 >nul & echo FSTTY_TRANSPORT_BACKGROUND".to_vec();
        bytes.push(13);
        bytes
    })))?;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    let original = host.settings()?;
    let (tx, rx) = mpsc::sync_channel(1);
    let done = Arc::new(AtomicBool::new(false));
    let probe = Probe {
        rx: Arc::new(Mutex::new(rx)),
        done: done.clone(),
    };
    let c = choices.mcp_transport.clone();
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
            transport: Some(probe),
            duration: Some(Duration::from_secs(65)),
            ..Default::default()
        },
    );
    let result = executor.block_on(task)?;
    window?;
    result?;
    executor.block_on(choices.mcp_transport.wait());
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    executor.block_on(wait_text(&terminal, "FSTTY_TRANSPORT_BACKGROUND"))?;
    assert_eq!(
        host.settings()?.terminal_font_size,
        original.terminal_font_size
    );
    println!("MCP transport: compiled native checkbox, port draft/error/retry, 7 client previews, secret lifetime, late result isolation, clipboard failure/retry, modal input and 8 themes passed; same real CMD/Host retained; transport/clipboard ports controlled, no real listener or credential write in this window fixture");
    Ok(())
}
