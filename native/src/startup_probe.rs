//! Real compiled settings and CMD, controlled system-registration port; never writes HKCU.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalInput, Workspace},
    show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow, WindowChecks,
};
use fstty_core::{
    models::AppError,
    startup::{self, Platform, Registration, ResultFuture},
};
use slint::ComponentHandle;
use std::{
    io,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tokio::sync::oneshot;
type Reply = oneshot::Sender<Result<Registration, AppError>>;
#[derive(Default)]
pub struct Fixture {
    requests: Mutex<Vec<Option<bool>>>,
    replies: Mutex<Vec<Reply>>,
}
pub fn platform() -> Arc<Fixture> {
    static VALUE: OnceLock<Arc<Fixture>> = OnceLock::new();
    VALUE.get_or_init(|| Arc::new(Fixture::default())).clone()
}
impl Platform for Fixture {
    fn read(&self) -> ResultFuture<'_> {
        self.request(None)
    }
    fn set(&self, v: bool) -> ResultFuture<'_> {
        self.request(Some(v))
    }
}
impl Fixture {
    fn request(&self, enabled: Option<bool>) -> ResultFuture<'_> {
        let (tx, rx) = oneshot::channel();
        self.replies.lock().unwrap().push(tx);
        self.requests.lock().unwrap().push(enabled);
        Box::pin(async { rx.await.map_err(|e| AppError::Internal(e.to_string()))? })
    }
    async fn received(&self, n: usize) -> io::Result<Option<bool>> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(v) = self.requests.lock().unwrap().get(n - 1).copied() {
                    break v;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(io::Error::other)
    }
    fn release(&self, result: Result<Registration, AppError>) {
        self.replies.lock().unwrap().remove(0).send(result).unwrap();
    }
}
enum Command {
    Open(bool),
    About,
    General,
    Focus,
    Change(bool),
    Retry,
    Click(bool),
    Read,
    Capture(&'static str),
    Theme(i32),
    Resize,
}
struct View {
    enabled: bool,
    actual: bool,
    confirmed: bool,
    busy: bool,
    toggle: bool,
    retry: bool,
    focused: bool,
    error: String,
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
    pub fn tick(&self, ui: &NativeWindow) {
        let Ok((c, tx)) = self.rx.lock().unwrap().try_recv() else {
            return;
        };
        match c {
            Command::Open(v) => ui.invoke_settings_toggle(v),
            Command::About => ui.invoke_show_about(),
            Command::General => ui.invoke_show_general(),
            Command::Focus => ui.invoke_focus_startup(),
            Command::Change(v) => ui.invoke_startup_change(v),
            Command::Retry => ui.invoke_startup_retry(),
            Command::Read => {}
            Command::Capture(name) => assert!(crate::workspace_probe::capture(ui, name)),
            Command::Theme(i) => ui.invoke_theme_change(i),
            Command::Resize => ui.window().set_size(slint::LogicalSize::new(960., 640.)),
            Command::Click(toggle) => {
                use slint::platform::{PointerEventButton, WindowEvent};
                let position = slint::LogicalPosition::new(
                    if toggle {
                        ui.get_startup_toggle_x()
                    } else {
                        ui.get_startup_retry_x()
                    },
                    if toggle {
                        ui.get_startup_toggle_y()
                    } else {
                        ui.get_startup_retry_y()
                    },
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
            enabled: ui.get_startup_enabled(),
            actual: ui.get_displayed_startup(),
            confirmed: ui.get_startup_confirmed(),
            busy: ui.get_startup_busy(),
            toggle: ui.get_startup_toggle_enabled(),
            retry: ui.get_startup_retry_enabled(),
            focused: ui.get_startup_retry_focused(),
            error: ui.get_startup_error().into(),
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
        let limit = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let v = self.send(Command::Read).await?;
            if !v.busy {
                return Ok(v);
            }
            if tokio::time::Instant::now() > limit {
                return Err(io::Error::other("startup view did not settle"));
            }
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
    }
}
fn value(enabled: bool, can_change: bool) -> Result<Registration, AppError> {
    Ok(Registration {
        enabled,
        can_change,
    })
}
fn failure() -> Result<Registration, AppError> {
    Err(AppError::Internal(
        "System access denied / 无法读取或修改系统启动状态".into(),
    ))
}
async fn scenario(
    d: Driver,
    c: startup::Controller,
    a: fstty_core::appearance::AppearanceController,
) -> io::Result<()> {
    let f = platform();
    d.send(Command::Open(true)).await?;
    f.received(1).await?;
    let v = d.send(Command::Focus).await?;
    assert!(v.busy && !v.toggle && !v.retry);
    d.send(Command::Capture("startup-loading")).await?;
    f.release(failure());
    c.wait().await;
    let v = d.settled().await?;
    assert!(!v.confirmed && !v.toggle && v.retry && !v.error.is_empty());
    d.send(Command::Capture("startup-read-error")).await?;
    d.send(Command::Click(false)).await?;
    assert_eq!(f.received(2).await?, None);
    f.release(value(false, true));
    c.wait().await;
    let v = d.settled().await?;
    assert!(v.confirmed && v.toggle && !v.actual && v.error.is_empty());
    d.send(Command::Click(true)).await?;
    assert_eq!(f.received(3).await?, Some(true));
    let v = d.send(Command::Read).await?;
    assert!(v.busy && !v.toggle && !v.retry && !v.actual);
    d.send(Command::Retry).await?;
    d.send(Command::Change(false)).await?;
    assert_eq!(f.requests.lock().unwrap().len(), 3);
    d.send(Command::About).await?;
    f.release(value(true, true));
    c.wait().await;
    assert!(d.settled().await?.actual);
    d.send(Command::General).await?;
    f.received(4).await?;
    f.release(value(false, true));
    c.wait().await;
    assert!(!d.settled().await?.enabled);
    d.send(Command::Change(true)).await?;
    assert_eq!(f.received(5).await?, Some(true));
    f.release(failure());
    c.wait().await;
    let v = d.settled().await?;
    assert!(!v.confirmed && !v.toggle && !v.actual);
    d.send(Command::Change(true)).await?;
    assert_eq!(f.requests.lock().unwrap().len(), 5);
    d.send(Command::Retry).await?;
    f.received(6).await?;
    f.release(value(true, true));
    c.wait().await;
    assert!(d.settled().await?.actual);
    d.send(Command::Change(false)).await?;
    f.received(7).await?;
    f.release(value(true, true));
    c.wait().await;
    assert!(!d.settled().await?.confirmed);
    d.send(Command::Retry).await?;
    f.received(8).await?;
    f.release(value(true, false));
    c.wait().await;
    let v = d.settled().await?;
    assert!(v.confirmed && v.actual && !v.toggle && v.retry);
    d.send(Command::Change(false)).await?;
    assert_eq!(f.requests.lock().unwrap().len(), 8);
    // A hidden page cannot issue platform work; reentry reads external changes, never cached JSON.
    d.send(Command::About).await?;
    d.send(Command::Change(false)).await?;
    d.send(Command::General).await?;
    f.received(9).await?;
    f.release(value(false, false));
    c.wait().await;
    assert!(!d.settled().await?.actual);
    d.send(Command::Focus).await?;
    let names = [
        "startup-system",
        "startup-light",
        "startup-dark",
        "startup-terracotta",
        "startup-mint",
        "startup-lavender",
        "startup-rainbow",
        "startup-ice",
    ];
    for (i, name) in names.into_iter().enumerate() {
        d.send(Command::Theme(i as i32)).await?;
        a.flush().await.map_err(io::Error::other)?;
        d.send(Command::Focus).await?;
        let v = d.send(Command::Read).await?;
        assert!(v.focused && v.confirmed && !v.toggle);
        d.send(Command::Capture(name)).await?;
    }
    d.send(Command::Resize).await?;
    d.send(Command::Focus).await?;
    d.send(Command::Capture("startup-narrow")).await?;
    d.send(Command::Open(false)).await?;
    d.send(Command::Change(true)).await?;
    assert_eq!(f.requests.lock().unwrap().len(), 9);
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
    executor.block_on(terminal.input(TerminalInput::Write(
        b"ping -n 2 127.0.0.1 >nul & echo FSTTY_STARTUP_BACKGROUND\r".to_vec(),
    )))?;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    let original = host.settings()?;
    let (tx, rx) = mpsc::sync_channel(1);
    let done = Arc::new(AtomicBool::new(false));
    let probe = Probe {
        rx: Arc::new(Mutex::new(rx)),
        done: done.clone(),
    };
    let c = choices.startup.clone();
    let a = appearance.controller.clone();
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(Driver(tx), c, a).await
    });
    let window = show_window(
        workspace.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            startup: Some(probe),
            duration: Some(Duration::from_secs(65)),
            ..Default::default()
        },
    );
    let result = executor.block_on(task)?;
    window?;
    result?;
    executor.block_on(choices.startup.wait());
    let current = host.settings()?;
    assert_eq!(current.language, original.language);
    assert_eq!(current.terminal_font_size, original.terminal_font_size);
    assert_eq!(current.auto_update, original.auto_update);
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    executor.block_on(wait_text(&terminal, "FSTTY_STARTUP_BACKGROUND"))?;
    println!("startup: real compiled controls/CMD, controlled system registration, unknown/read retry, single flight, failed/mismatched write, external changes, readonly preview, 8 themes and same terminal passed; no actual registration writes");
    Ok(())
}
