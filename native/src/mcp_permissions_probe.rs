//! Compiled native controls, real SQLite/session files and CMD. No remote connection required.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalInput, Workspace},
    show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow, WindowChecks,
};
use fstty_core::mcp_permissions::{permission, Controller, Store};
use slint::{ComponentHandle, Model};
use std::{
    io,
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::oneshot;
enum Command {
    Open(bool),
    Mcp,
    General,
    About,
    Focus,
    ClickAccess(bool),
    Edit(String, i32, bool),
    Save,
    Reload(bool),
    Read,
    Capture(&'static str),
    Theme(i32),
    Resize,
}
#[derive(Debug)]
struct View {
    page: i32,
    rows: usize,
    dirty: bool,
    stale: bool,
    busy: bool,
    error: String,
    save: bool,
    focused: bool,
    access: bool,
    actual: bool,
    tools: String,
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
            Command::Mcp => ui.invoke_show_mcp(),
            Command::General => ui.invoke_show_general(),
            Command::About => ui.invoke_show_about(),
            Command::Focus => ui.invoke_focus_mcp(),
            Command::Edit(g, f, v) => ui.invoke_mcp_edit(g.into(), f, v),
            Command::Save => ui.invoke_mcp_save(),
            Command::Reload(d) => ui.invoke_mcp_reload(d),
            Command::Read => {}
            Command::Capture(n) => assert!(crate::workspace_probe::capture(ui, n)),
            Command::Theme(i) => ui.invoke_theme_change(i),
            Command::Resize => ui.window().set_size(slint::LogicalSize::new(960., 640.)),
            Command::ClickAccess(label) => {
                use slint::platform::{PointerEventButton, WindowEvent};
                let position = slint::LogicalPosition::new(
                    ui.get_mcp_access_x() + if label { 70. } else { 0. },
                    ui.get_mcp_access_y(),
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
            page: ui.get_settings_page(),
            rows: ui.get_mcp_rows().row_count(),
            dirty: ui.get_mcp_dirty(),
            stale: ui.get_mcp_stale(),
            busy: ui.get_mcp_busy(),
            error: ui.get_mcp_error().into(),
            save: ui.get_mcp_save_enabled(),
            focused: ui.get_mcp_reload_focused(),
            access: ui.get_mcp_rows().row_data(0).is_some_and(|r| r.access),
            actual: ui.get_mcp_actual_access(),
            tools: ui.get_mcp_tools().into(),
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
            if !v.busy && (v.rows == 0 || v.access == v.actual) {
                return Ok(v);
            }
            if tokio::time::Instant::now() > end {
                return Err(io::Error::other("permission UI did not settle"));
            }
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
    }
}
pub(super) fn seed(path: &std::path::Path, empty: bool) -> io::Result<Vec<u8>> {
    let groups = if empty {
        vec![]
    } else {
        vec![
            "a-prod",
            "测试中文长分组名称-生产环境-权限独立保存",
            "unassigned",
        ]
    };
    let sessions: Vec<_> = groups.into_iter().map(serde_session).collect();
    let body = format!("{{\"version\":2,\"sessions\":[{}]}}", sessions.join(","));
    std::fs::write(path, body.as_bytes())?;
    Ok(body.into_bytes())
}
fn serde_session(group: &str) -> String {
    format!("{{\"id\":\"{}\",\"name\":\"test\",\"host\":\"127.0.0.1\",\"port\":22,\"username\":\"test\",\"group\":\"{}\",\"tags\":[],\"auth\":{{\"kind\":\"password\"}}}}",uuid::Uuid::new_v4(),group)
}
async fn scenario(
    d: Driver,
    c: Controller,
    a: fstty_core::appearance::AppearanceController,
    host: NativeHost,
    directory: PathBuf,
) -> io::Result<()> {
    d.send(Command::Open(true)).await?;
    d.send(Command::Mcp).await?;
    let v = d.settled().await?;
    assert_eq!((v.page, v.rows), (2, 3));
    assert!(!v.dirty && !v.access && !v.save);
    assert!(v.tools.contains("execute_command") && v.tools.contains("list_remote_files"));
    d.send(Command::Focus).await?;
    d.send(Command::ClickAccess(false)).await?;
    let v = d.settled().await?;
    assert!(v.dirty && v.access && v.actual && v.save);
    d.send(Command::ClickAccess(true)).await?;
    let restored = d.settled().await?;
    assert!(!restored.dirty && !restored.access && !restored.actual);
    d.send(Command::ClickAccess(true)).await?;
    assert!(d.settled().await?.actual);
    assert!(
        !permission(
            &Store::read(&host)
                .await
                .map_err(io::Error::other)?
                .permissions,
            "a-prod"
        )
        .enabled
    );
    for field in 1..6 {
        d.send(Command::Edit("a-prod".into(), field, true)).await?;
    }
    d.send(Command::Save).await?;
    c.wait().await;
    let v = d.settled().await?;
    assert!(!v.dirty && !v.save && v.error.is_empty());
    let disk = Store::read(&host).await.map_err(io::Error::other)?;
    assert!(permission(&disk.permissions, "a-prod").command_execute);
    d.send(Command::Edit("a-prod".into(), 3, false)).await?;
    d.send(Command::About).await?;
    d.send(Command::Mcp).await?;
    assert!(d.settled().await?.dirty);
    let other = host.with_isolated_data(directory.clone());
    let snapshot = Store::read(&other).await.map_err(io::Error::other)?;
    let mut next = snapshot.permissions.clone();
    next.iter_mut()
        .find(|p| p.group_name == "a-prod")
        .unwrap()
        .enabled = false;
    Store::save(&other, snapshot, next)
        .await
        .map_err(io::Error::other)?;
    d.send(Command::Save).await?;
    c.wait().await;
    let v = d.settled().await?;
    assert!(v.stale && v.dirty && !v.save && !v.error.is_empty());
    d.send(Command::Capture("mcp-conflict")).await?;
    d.send(Command::Reload(false)).await?;
    assert!(d.send(Command::Read).await?.dirty);
    d.send(Command::Reload(true)).await?;
    c.wait().await;
    let v = d.settled().await?;
    assert!(
        !v.stale && !v.dirty && !v.actual && v.error.is_empty(),
        "{v:?}"
    );
    let file = directory.join("sessions.v2.json");
    let bytes = std::fs::read(&file)?;
    std::fs::write(&file, b"broken")?;
    d.send(Command::Reload(false)).await?;
    c.wait().await;
    let v = d.settled().await?;
    assert!(v.stale && !v.error.is_empty() && v.rows == 3);
    d.send(Command::Capture("mcp-read-error")).await?;
    std::fs::write(&file, bytes)?;
    d.send(Command::Reload(false)).await?;
    c.wait().await;
    assert!(!d.settled().await?.stale);
    seed(&file, true)?;
    d.send(Command::Reload(false)).await?;
    c.wait().await;
    assert_eq!(d.settled().await?.rows, 0);
    d.send(Command::Capture("mcp-empty")).await?;
    seed(&file, false)?;
    d.send(Command::Reload(false)).await?;
    c.wait().await;
    assert_eq!(d.settled().await?.rows, 3);
    let names = [
        "mcp-system",
        "mcp-light",
        "mcp-dark",
        "mcp-terracotta",
        "mcp-mint",
        "mcp-lavender",
        "mcp-rainbow",
        "mcp-ice",
    ];
    for (i, n) in names.into_iter().enumerate() {
        d.send(Command::General).await?;
        d.send(Command::Theme(i as i32)).await?;
        a.flush().await.map_err(io::Error::other)?;
        d.send(Command::Mcp).await?;
        let v = d.settled().await?;
        assert!(!v.stale);
        d.send(Command::Focus).await?;
        assert!(d.send(Command::Read).await?.focused);
        d.send(Command::Capture(n)).await?;
    }
    d.send(Command::Resize).await?;
    d.send(Command::Focus).await?;
    d.send(Command::Capture("mcp-narrow")).await?;
    d.send(Command::Edit("a-prod".into(), 0, true)).await?;
    d.send(Command::Open(false)).await?;
    let before = c.status().draft;
    d.send(Command::Edit("a-prod".into(), 0, false)).await?;
    assert_eq!(c.status().draft, before);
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
    let directory = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|p| p[0] == "--data-dir")
        .map(|p| PathBuf::from(&p[1]))
        .ok_or("isolated data directory missing")?
        .canonicalize()?;
    seed(&directory.join("sessions.v2.json"), false)?;
    let terminal = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(wait_running(&terminal))?;
    executor.block_on(terminal.input(TerminalInput::Write(
        b"ping -n 2 127.0.0.1 >nul & echo FSTTY_MCP_BACKGROUND\r".to_vec(),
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
    let c = choices.mcp_permissions.clone();
    let a = appearance.controller.clone();
    let service = host.clone();
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(Driver(tx), c, a, service, directory).await
    });
    let window = show_window(
        workspace.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            mcp: Some(probe),
            duration: Some(Duration::from_secs(65)),
            ..Default::default()
        },
    );
    let result = executor.block_on(task)?;
    window?;
    result?;
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    executor.block_on(wait_text(&terminal, "FSTTY_MCP_BACKGROUND"))?;
    let current = host.settings()?;
    assert_eq!(current.mcp_enabled, original.mcp_enabled);
    assert_eq!(current.mcp_http_enabled, original.mcp_http_enabled);
    assert_eq!(current.mcp_http_port, original.mcp_http_port);
    assert_eq!(current.terminal_font_size, original.terminal_font_size);
    println!("mcp permissions: compiled checkbox clicks, explicit SQLite save, independent-writer conflict, retained draft, corrupt session read/retry, empty state, 8 themes, narrow layout and same CMD screen passed; no SSH credentials or MCP transport changes");
    Ok(())
}
