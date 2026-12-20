//! Real compiled modal/message loop, controlled Broker and catalogue ports. No host credentials.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalInput, Workspace},
    show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow, WindowChecks,
};
use fstty_core::{
    credential_management::{self as core, Controller, Entry, Operation, Snapshot},
    font_input::Modifiers,
    models::{AppError, CredentialState},
    session_editor,
};
use slint::{ComponentHandle, Model};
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
type Reply<T> = oneshot::Sender<Result<T, AppError>>;
#[derive(Default)]
struct Fixture {
    loads: Mutex<Vec<Reply<Snapshot>>>,
    ops: Mutex<Vec<(Operation, Reply<()>)>>,
    catalogue_loads: std::sync::atomic::AtomicUsize,
}
impl core::Store for Fixture {
    fn snapshot(&self) -> core::ResultFuture<'_, Snapshot> {
        let (tx, rx) = oneshot::channel();
        self.loads.lock().unwrap().push(tx);
        Box::pin(async { rx.await.map_err(|e| AppError::Internal(e.to_string()))? })
    }
    fn apply(&self, op: Operation) -> core::ResultFuture<'_, ()> {
        let (tx, rx) = oneshot::channel();
        self.ops.lock().unwrap().push((op, tx));
        Box::pin(async { rx.await.map_err(|e| AppError::Internal(e.to_string()))? })
    }
}
impl session_editor::Store for Fixture {
    fn load(
        &self,
    ) -> session_editor::FutureResult<'_, Vec<fstty_core::models::WorkspaceSessionGroup>> {
        self.catalogue_loads.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(vec![]) })
    }
    fn apply(
        &self,
        _: session_editor::Action,
    ) -> session_editor::FutureResult<'_, session_editor::Change> {
        Box::pin(async { Err(AppError::Internal("Unexpected catalogue mutation".into())) })
    }
}
impl Fixture {
    async fn loaded(&self, result: Result<Snapshot, AppError>) -> io::Result<()> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(tx) = self.loads.lock().unwrap().pop() {
                    tx.send(result).ok().unwrap();
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(io::Error::other)
    }
    async fn operation(&self) -> io::Result<(Operation, Reply<()>)> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(v) = self.ops.lock().unwrap().pop() {
                    break v;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(io::Error::other)
    }
}
fn snapshot(n: usize, managed: bool) -> Snapshot {
    Snapshot {
        required: true,
        available: true,
        message: None,
        entries: (0..n)
            .map(|i| Entry {
                id: uuid::Uuid::from_u128(i as u128 + 1).to_string(),
                name: if i == 1 {
                    "中文长名称与 long host name ".repeat(12)
                } else {
                    format!("Host {i}")
                },
                state: if managed || i == 0 {
                    CredentialState::Stored
                } else {
                    match i % 5 {
                        0 => CredentialState::Missing,
                        1 => CredentialState::MigrationRequired,
                        2 => CredentialState::CleanupPending,
                        3 => CredentialState::NotRequired,
                        _ => CredentialState::ServiceUnavailable,
                    }
                },
            })
            .collect(),
    }
}
fn unavailable() -> Snapshot {
    Snapshot {
        required: true,
        available: false,
        message: Some("Service unavailable / 凭据服务不可用".into()),
        entries: vec![],
    }
}
enum Command {
    Read,
    Settings(bool),
    Show,
    Close,
    Repair,
    Batch,
    One(String, String),
    Refresh,
    Key(&'static str, bool, bool, bool),
    Capture(&'static str),
    Resize,
}
struct View {
    open: bool,
    busy: bool,
    loaded: bool,
    available: bool,
    settings: bool,
    error: String,
    rows: Vec<crate::CredentialRow>,
    focused: i32,
    returned_focus: bool,
}
type Message = (Command, oneshot::Sender<View>);
#[derive(Clone)]
pub struct Probe {
    rx: Arc<Mutex<mpsc::Receiver<Message>>>,
    done: Arc<AtomicBool>,
}
#[derive(Clone)]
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
        let Ok((command, tx)) = self.rx.lock().unwrap().try_recv() else {
            return;
        };
        match command {
            Command::Read => {}
            Command::Settings(on) => ui.invoke_settings_toggle(on),
            Command::Show => ui.invoke_credentials_show(),
            Command::Close => ui.invoke_credentials_close(),
            Command::Refresh => ui.invoke_credentials_refresh(),
            Command::Repair => ui.invoke_credentials_repair(),
            Command::Batch => ui.invoke_credentials_batch_migrate(),
            Command::One(id, r) => ui.invoke_credentials_migrate(id.into(), r.into()),
            Command::Key(code, shift, repeat, composing) => {
                key(
                    ui,
                    code,
                    Modifiers {
                        shift,
                        ..Default::default()
                    },
                    repeat,
                    composing,
                );
            }
            Command::Capture(name) => {
                assert!(crate::workspace_probe::capture(ui, name));
            }
            Command::Resize => ui.window().set_size(slint::LogicalSize::new(960., 640.)),
        };
        let _ = tx.send(View {
            open: ui.get_credentials_open(),
            busy: ui.get_credentials_busy(),
            loaded: ui.get_credentials_loaded(),
            available: ui.get_credentials_available(),
            settings: ui.get_settings_open(),
            error: ui.get_credentials_error().into(),
            rows: ui.get_credentials_rows().iter().collect(),
            focused: ui.get_credentials_focused(),
            returned_focus: ui.get_credential_settings_focused(),
        });
    }
}
impl Driver {
    async fn send(&self, c: Command) -> io::Result<View> {
        let (tx, rx) = oneshot::channel();
        self.0
            .send((c, tx))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .map_err(io::Error::other)?
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}
async fn scenario(d: Driver, c: Controller, f: Arc<Fixture>) -> io::Result<()> {
    d.send(Command::Settings(true)).await?;
    let shown = d.send(Command::Show).await?;
    assert!(
        shown.open,
        "credential dialog did not open; settings={}",
        shown.settings
    );
    f.loaded(Ok(unavailable())).await?;
    c.wait().await;
    let v = d.send(Command::Read).await?;
    assert!(v.open && v.loaded && !v.available);
    assert_eq!(v.focused, 0);
    d.send(Command::Capture("credential-unavailable")).await?;
    d.send(Command::Key("Tab", false, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focused, 1);
    d.send(Command::Key("Tab", false, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focused, 2);
    d.send(Command::Key("Enter", false, false, true)).await?;
    assert!(!c.status().busy);
    d.send(Command::Key("Enter", false, false, false)).await?;
    let (op, tx) = f.operation().await?;
    assert!(matches!(op, Operation::Repair));
    d.send(Command::Repair).await?;
    d.send(Command::Close).await?;
    d.send(Command::Settings(false)).await?;
    d.send(Command::Key("Escape", false, false, false)).await?;
    let v = d.send(Command::Read).await?;
    assert!(v.open && v.busy && v.settings);
    assert!(f.ops.lock().unwrap().is_empty());
    tx.send(Err(AppError::Credential(
        "Approval cancelled / 用户取消确认".into(),
    )))
    .unwrap();
    f.loaded(Ok(unavailable())).await?;
    c.wait().await;
    assert!(!d.send(Command::Read).await?.error.is_empty());
    d.send(Command::Capture("credential-cancelled")).await?;
    d.send(Command::Repair).await?;
    let (op, tx) = f.operation().await?;
    assert!(matches!(op, Operation::Repair));
    tx.send(Ok(())).unwrap();
    f.loaded(Ok(snapshot(6, false))).await?;
    c.wait().await;
    let v = d.send(Command::Read).await?;
    assert!(v.available && v.error.is_empty());
    assert_eq!(v.rows.len(), 6);
    let row = v.rows[1].clone();
    d.send(Command::Capture("credential-states")).await?;
    d.send(Command::One(row.id.to_string(), "0".into())).await?;
    assert!(!c.status().busy);
    assert!(!d.send(Command::Read).await?.error.is_empty());
    d.send(Command::One(row.id.to_string(), row.token.to_string()))
        .await?;
    let (op, tx) = f.operation().await?;
    assert!(matches!(op,Operation::One(id)if id==row.id.as_str()));
    tx.send(Err(AppError::Credential(
        "Partial migration / 部分迁移已完成".into(),
    )))
    .unwrap();
    f.loaded(Ok(snapshot(42, false))).await?;
    c.wait().await;
    let v = d.send(Command::Read).await?;
    assert_eq!(v.rows.len(), 42);
    assert!(!v.error.is_empty());
    let order = std::iter::once(1)
        .chain(std::iter::once(3))
        .chain(
            v.rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.eligible)
                .map(|(i, _)| i as i32 + 10),
        )
        .chain([4, 0]);
    for expected in order {
        d.send(Command::Key("Tab", false, false, false)).await?;
        assert_eq!(
            d.send(Command::Read).await?.focused,
            expected,
            "credential Tab trap / offscreen row"
        );
    }
    d.send(Command::Key("Tab", true, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focused, 4);
    d.send(Command::Key("Tab", false, true, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focused, 4);
    d.send(Command::Key("Tab", false, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focused, 0);
    d.send(Command::Batch).await?;
    let (op, tx) = f.operation().await?;
    let Operation::Batch(ids) = op else { panic!() };
    assert_eq!(ids.len(), 32);
    assert_eq!(ids[0], uuid::Uuid::from_u128(2).to_string());
    d.send(Command::Batch).await?;
    assert!(f.ops.lock().unwrap().is_empty());
    tx.send(Ok(())).unwrap();
    f.loaded(Ok(snapshot(42, true))).await?;
    c.wait().await;
    let v = d.send(Command::Read).await?;
    assert!(v.rows.iter().all(|r| !r.eligible));
    assert!(v.error.is_empty());
    d.send(Command::Resize).await?;
    d.send(Command::Read).await?;
    d.send(Command::Capture("credential-narrow")).await?;
    d.send(Command::Refresh).await?;
    f.loaded(Err(AppError::Internal("Read failed / 状态读取失败".into())))
        .await?;
    c.wait().await;
    let v = d.send(Command::Read).await?;
    assert!(!v.loaded && v.rows.is_empty() && !v.error.is_empty());
    d.send(Command::Capture("credential-read-error")).await?;
    d.send(Command::Close).await?;
    assert!(!d.send(Command::Read).await?.open);
    assert!(d.send(Command::Read).await?.returned_focus);
    d.send(Command::Show).await?;
    f.loaded(Ok(snapshot(0, true))).await?;
    c.wait().await;
    assert!(d.send(Command::Read).await?.rows.is_empty());
    d.send(Command::Capture("credential-empty")).await?;
    d.send(Command::Key("Escape", false, false, true)).await?;
    assert!(d.send(Command::Read).await?.open);
    d.send(Command::Key("Escape", false, false, false)).await?;
    assert!(!d.send(Command::Read).await?.open);
    assert!(d.send(Command::Read).await?.returned_focus);
    assert!(f.catalogue_loads.load(Ordering::Acquire) > 0);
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
    let fixture = fixture();
    let terminal = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(wait_running(&terminal))?;
    executor.block_on(terminal.input(TerminalInput::Write(
        b"echo FSTTY_CREDENTIAL_BACKGROUND\r".to_vec(),
    )))?;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    let (tx, rx) = mpsc::sync_channel(1);
    let done = Arc::new(AtomicBool::new(false));
    let probe = Probe {
        rx: Arc::new(Mutex::new(rx)),
        done: done.clone(),
    };
    let controller = choices.credentials.clone();
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(Driver(tx), controller, fixture).await
    });
    let result = show_window(
        workspace.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            credentials: Some(probe),
            duration: Some(Duration::from_secs(50)),
            ..Default::default()
        },
    );
    let scenario = executor.block_on(task)?;
    executor.block_on(choices.credentials.wait());
    result?;
    scenario?;
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    executor.block_on(wait_text(&terminal, "FSTTY_CREDENTIAL_BACKGROUND"))?;
    let _ = host;
    println!("credentials: compiled bilingual modal, controlled Broker/catalogue, single flight, cancellation/repair, stale rows, partial migration, 32 limit, empty/error, keyboard focus and same CMD screen passed; no real Broker access");
    Ok(())
}

fn fixture() -> Arc<Fixture> {
    static INSTANCE: std::sync::OnceLock<Arc<Fixture>> = std::sync::OnceLock::new();
    INSTANCE
        .get_or_init(|| Arc::new(Fixture::default()))
        .clone()
}
pub fn stores() -> catalogue::CredentialStores {
    (fixture(), fixture())
}
