//! Native modal and real policy files/SQLite; only the OS chooser is controlled.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalHandle, TerminalInput, Workspace},
    show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow, WindowChecks,
};
use fstty_core::{
    desktop_actions::{self, Outcome, Request},
    font_input::Modifiers,
    mcp_permissions::{permission, Controller, Field, Store},
    models::{
        AppError, McpCommandMatchType, McpCommandPolicy, McpCommandPolicyMode, McpCommandRule,
    },
};
use slint::{ComponentHandle, Model};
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
use tokio::sync::oneshot;
type Reply = oneshot::Sender<Result<Outcome, AppError>>;
#[derive(Default)]
pub struct Fixture {
    requests: Mutex<Vec<Request>>,
    replies: Mutex<Vec<Reply>>,
}
pub fn platform() -> Arc<Fixture> {
    static VALUE: OnceLock<Arc<Fixture>> = OnceLock::new();
    VALUE.get_or_init(|| Arc::new(Fixture::default())).clone()
}
impl desktop_actions::Platform for Fixture {
    fn perform(&self, r: Request) -> desktop_actions::ResultFuture<'_> {
        let (tx, rx) = oneshot::channel();
        self.replies.lock().unwrap().push(tx);
        self.requests.lock().unwrap().push(r);
        Box::pin(async { rx.await.map_err(|e| AppError::Internal(e.to_string()))? })
    }
}
impl Fixture {
    async fn received(&self, n: usize) -> io::Result<Request> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(r) = self.requests.lock().unwrap().get(n - 1).cloned() {
                    break r;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(io::Error::other)
    }
    fn release(&self, r: Result<Outcome, AppError>) {
        self.replies.lock().unwrap().remove(0).send(r).unwrap();
    }
}
enum Command {
    Settings(bool),
    Mcp,
    General,
    Open(&'static str),
    Close,
    Enable(bool),
    Mode(i32),
    Add,
    Kind(i32, i32),
    Pattern(i32, &'static str),
    Remove(i32),
    Confirm,
    File(bool),
    ParentSave,
    Inspect(i32),
    Focus(i32),
    Text(&'static str),
    Key(&'static str, bool, bool, bool),
    ForceHide,
    Read,
    Capture(&'static str),
    Theme(i32),
    Resize,
}
#[derive(Debug)]
struct View {
    open: bool,
    busy: bool,
    stale: bool,
    enabled: bool,
    actual_enabled: bool,
    mode: i32,
    actual_mode: i32,
    count: usize,
    pattern: String,
    actual_pattern: String,
    focus: i32,
    confirm: bool,
    error: String,
    loaded: bool,
    parent_busy: bool,
    settings: bool,
    returned: String,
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
            Command::Settings(v) => ui.invoke_settings_toggle(v),
            Command::Mcp => ui.invoke_show_mcp(),
            Command::General => ui.invoke_show_general(),
            Command::Open(g) => ui.invoke_policy_open_group(g.into()),
            Command::Close => ui.invoke_policy_close(),
            Command::Enable(v) => ui.invoke_policy_enable(v),
            Command::Mode(i) => ui.invoke_policy_mode_change(i),
            Command::Add => ui.invoke_policy_add(),
            Command::Kind(i, k) => ui.invoke_policy_kind(i, k),
            Command::Pattern(i, t) => ui.invoke_policy_pattern(i, t.into()),
            Command::Remove(i) => ui.invoke_policy_remove(i),
            Command::Confirm => ui.invoke_policy_confirm(),
            Command::File(s) => ui.invoke_policy_file(s),
            Command::ParentSave => ui.invoke_mcp_save(),
            Command::Inspect(i) => {
                ui.set_policy_inspect_rule(i);
                ui.invoke_refresh_policy_controls();
            }
            Command::Focus(i) => ui.invoke_focus_policy(i),
            Command::Read => {}
            Command::ForceHide => ui.set_settings_open(false),
            Command::Capture(n) => assert!(crate::workspace_probe::capture(ui, n)),
            Command::Theme(i) => ui.invoke_theme_change(i),
            Command::Resize => ui.window().set_size(slint::LogicalSize::new(960., 640.)),
            Command::Text(t) => {
                use slint::platform::WindowEvent;
                ui.window()
                    .dispatch_event(WindowEvent::KeyPressed { text: t.into() });
                ui.window()
                    .dispatch_event(WindowEvent::KeyReleased { text: t.into() });
            }
            Command::Key(c, shift, repeat, composing) => {
                key(
                    ui,
                    c,
                    Modifiers {
                        shift,
                        ..Default::default()
                    },
                    repeat,
                    composing,
                );
            }
        }
        ui.invoke_observe_policy_controls();
        let row = ui
            .get_policy_rules()
            .iter()
            .find(|r| r.index == ui.get_policy_inspect_rule());
        let _ = tx.send(View {
            open: ui.get_policy_open(),
            busy: ui.get_policy_busy(),
            stale: ui.get_policy_stale(),
            enabled: ui.get_policy_enabled(),
            actual_enabled: ui.get_policy_actual_enabled(),
            mode: ui.get_policy_mode(),
            actual_mode: ui.get_policy_actual_mode(),
            count: ui.get_policy_rules().row_count(),
            pattern: row.map(|r| r.pattern.to_string()).unwrap_or_default(),
            actual_pattern: ui.get_policy_actual_pattern().into(),
            focus: ui.get_policy_focus(),
            confirm: ui.get_policy_confirm_enabled(),
            error: ui.get_policy_error().into(),
            loaded: ui.get_mcp_loaded(),
            parent_busy: ui.get_mcp_busy(),
            settings: ui.get_settings_open(),
            returned: ui.get_focused_policy_group().into(),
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
                && !v.parent_busy
                && v.loaded
                && (!v.open
                    || (v.enabled == v.actual_enabled
                        && v.mode == v.actual_mode
                        && (v.count == 0 || v.pattern == v.actual_pattern)))
            {
                return Ok(v);
            }
            if tokio::time::Instant::now() > end {
                let _ = self.send(Command::Capture("policy-settle-failed")).await;
                return Err(io::Error::other(format!(
                    "policy controls did not settle: {v:?}"
                )));
            }
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
    }
    async fn focus(&self, a: i32) -> io::Result<()> {
        self.send(Command::Focus(a)).await?;
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if self.send(Command::Read).await?.focus == a {
                return Ok(());
            }
            if tokio::time::Instant::now() > end {
                return Err(io::Error::other(format!("policy focus {a} missing")));
            }
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
    }
    async fn choose(
        &self,
        n: &mut usize,
        save: bool,
        result: Result<Outcome, AppError>,
        english: bool,
    ) -> io::Result<View> {
        self.send(Command::File(save)).await?;
        *n += 1;
        let request = platform().received(*n).await?;
        assert!(
            matches!(request,Request::PolicyFile{owner,save:s,english:e}if owner!=0&&s==save&&e==english)
        );
        let v = self.send(Command::Read).await?;
        assert!(v.busy && !v.confirm);
        self.send(Command::Close).await?;
        assert!(self.send(Command::Read).await?.open);
        platform().release(result);
        self.settled().await
    }
}
fn text(t: &TerminalHandle) -> Vec<String> {
    let s = t.screen().unwrap();
    let screen = s.lock().unwrap();
    (0..screen.size().rows() as usize)
        .map(|r| screen.row(r).into_iter().map(|c| c.text).collect())
        .collect()
}
struct Case {
    c: Controller,
    host: NativeHost,
    a: fstty_core::appearance::AppearanceController,
    desktop: desktop_actions::Controller,
    dir: PathBuf,
    terminal: TerminalHandle,
    en: bool,
}
async fn scenario(d: Driver, case: Case) -> io::Result<()> {
    let Case {
        c,
        host,
        a,
        desktop,
        dir,
        terminal,
        en,
    } = case;
    d.send(Command::Settings(true)).await?;
    d.send(Command::Mcp).await?;
    d.settled().await?;
    d.send(Command::Open("a-prod")).await?;
    assert!(d.settled().await?.open);
    d.send(Command::Enable(true)).await?;
    d.send(Command::Add).await?;
    d.send(Command::Inspect(0)).await?;
    d.focus(9).await?;
    wait_text(&terminal, "FSTTY_POLICY_BACKGROUND").await?;
    let before = text(&terminal);
    for t in ["p", "w", "d"] {
        d.send(Command::Text(t)).await?;
    }
    assert_eq!(d.settled().await?.pattern, "pwd");
    assert_eq!(before, text(&terminal));
    d.send(Command::Key("Escape", false, false, true)).await?;
    assert!(d.send(Command::Read).await?.open);
    d.send(Command::Key("Escape", false, false, false)).await?;
    assert!(!d.send(Command::Read).await?.open);
    assert_eq!(d.send(Command::Read).await?.returned, "a-prod");
    assert!(!c.status().dirty);
    d.send(Command::Key("Escape", false, true, false)).await?;
    assert!(d.send(Command::Read).await?.settings);
    d.send(Command::Open("a-prod")).await?;
    d.send(Command::Enable(true)).await?;
    d.send(Command::Add).await?;
    d.send(Command::Pattern(0, " pwd ")).await?;
    d.focus(0).await?;
    d.send(Command::Key("Tab", false, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focus, 1);
    d.send(Command::Key("Tab", true, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focus, 0);
    d.send(Command::Confirm).await?;
    assert!(!d.send(Command::Read).await?.open);
    assert!(c.status().dirty);
    assert!(
        !permission(
            &Store::read(&host)
                .await
                .map_err(io::Error::other)?
                .permissions,
            "a-prod"
        )
        .command_policy
        .enabled
    );
    d.send(Command::ParentSave).await?;
    c.wait().await;
    d.settled().await?;
    assert_eq!(
        permission(
            &Store::read(&host)
                .await
                .map_err(io::Error::other)?
                .permissions,
            "a-prod"
        )
        .command_policy
        .allow_rules[0]
            .pattern,
        "pwd"
    );
    d.send(Command::Open("a-prod")).await?;
    d.send(Command::Mode(1)).await?;
    d.send(Command::Add).await?;
    d.send(Command::Kind(0, 1)).await?;
    d.send(Command::Pattern(0, "rm *")).await?;
    d.send(Command::Mode(0)).await?;
    assert_eq!(d.settled().await?.pattern, "pwd");
    d.send(Command::Mode(1)).await?;
    assert_eq!(d.settled().await?.pattern, "rm *");
    d.send(Command::Add).await?;
    d.send(Command::Confirm).await?;
    assert!(!d.send(Command::Read).await?.error.is_empty());
    d.send(Command::Remove(1)).await?;
    let mut n = 0;
    let output = dir.join("export-policy.json");
    d.choose(&mut n, true, Ok(Outcome::PolicyFile(None)), en)
        .await?;
    assert!(!output.exists());
    let v = d
        .choose(
            &mut n,
            true,
            Err(AppError::Internal("chooser denied / 文件选择失败".into())),
            en,
        )
        .await?;
    assert!(!v.error.is_empty());
    d.choose(
        &mut n,
        true,
        Ok(Outcome::PolicyFile(Some(output.to_string_lossy().into()))),
        en,
    )
    .await?;
    let exported =
        fstty_core::mcp_command_policy::import_policy(&output).map_err(io::Error::other)?;
    assert_eq!(exported.allow_rules[0].pattern, "pwd");
    assert_eq!(exported.exclude_rules[0].pattern, "rm *");
    assert_eq!(
        permission(
            &Store::read(&host)
                .await
                .map_err(io::Error::other)?
                .permissions,
            "a-prod"
        )
        .command_policy
        .mode,
        McpCommandPolicyMode::Allow
    );
    let bad = dir.join("invalid.json");
    std::fs::write(&bad, b"broken")?;
    let v = d
        .choose(
            &mut n,
            false,
            Ok(Outcome::PolicyFile(Some(bad.to_string_lossy().into()))),
            en,
        )
        .await?;
    assert!(!v.error.is_empty());
    assert_eq!(v.pattern, "rm *");
    d.send(Command::Capture("policy-import-error")).await?;
    let input = dir.join("import-policy.json");
    let imported = McpCommandPolicy {
        enabled: false,
        mode: McpCommandPolicyMode::Allow,
        allow_rules: vec![McpCommandRule {
            match_type: McpCommandMatchType::Exact,
            pattern: "whoami".into(),
        }],
        exclude_rules: vec![McpCommandRule {
            match_type: McpCommandMatchType::Glob,
            pattern: "shutdown *".into(),
        }],
    };
    fstty_core::mcp_command_policy::export_policy(&input, imported).map_err(io::Error::other)?;
    let v = d
        .choose(
            &mut n,
            false,
            Ok(Outcome::PolicyFile(Some(input.to_string_lossy().into()))),
            en,
        )
        .await?;
    assert!(!v.enabled && v.mode == 0 && v.actual_pattern == "whoami");
    d.send(Command::Mode(1)).await?;
    assert_eq!(d.settled().await?.actual_pattern, "shutdown *");
    d.send(Command::Close).await?;
    assert!(!c.status().dirty);
    // A detached view invalidates the late picker. Its path must not enter the next group.
    d.send(Command::Open("a-prod")).await?;
    d.send(Command::File(false)).await?;
    n += 1;
    platform().received(n).await?;
    d.send(Command::ForceHide).await?;
    d.send(Command::Read).await?;
    platform().release(Ok(Outcome::PolicyFile(Some(
        input.to_string_lossy().into(),
    ))));
    desktop.wait().await;
    d.send(Command::Settings(true)).await?;
    d.send(Command::Mcp).await?;
    d.settled().await?;
    d.send(Command::Open("unassigned")).await?;
    let v = d.settled().await?;
    assert_eq!(v.count, 0);
    assert!(!v.enabled);
    d.send(Command::Close).await?;
    d.send(Command::Open("a-prod")).await?;
    c.edit("a-prod", Field::Read, false)
        .map_err(io::Error::other)?;
    let v = d.send(Command::Read).await?;
    assert!(v.stale && !v.confirm);
    d.focus(5).await?;
    d.send(Command::Key("Tab", false, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focus, 7);
    d.send(Command::Confirm).await?;
    assert!(d.send(Command::Read).await?.open);
    d.send(Command::Capture("policy-stale")).await?;
    d.send(Command::Close).await?;
    c.discard_and_refresh().map_err(io::Error::other)?;
    c.wait().await;
    d.settled().await?;
    for (i, name) in [
        "policy-system",
        "policy-light",
        "policy-dark",
        "policy-terracotta",
        "policy-mint",
        "policy-lavender",
        "policy-rainbow",
        "policy-ice",
    ]
    .into_iter()
    .enumerate()
    {
        d.send(Command::General).await?;
        d.send(Command::Theme(i as i32)).await?;
        a.flush().await.map_err(io::Error::other)?;
        d.send(Command::Mcp).await?;
        d.settled().await?;
        d.send(Command::Open("a-prod")).await?;
        d.settled().await?;
        d.send(Command::Capture(name)).await?;
        d.send(Command::Close).await?;
    }
    d.send(Command::Resize).await?;
    d.send(Command::Open("a-prod")).await?;
    d.settled().await?;
    d.send(Command::Capture("policy-narrow")).await?;
    d.send(Command::Close).await?;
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
    let dir = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|p| p[0] == "--data-dir")
        .map(|p| PathBuf::from(&p[1]))
        .ok_or("isolated data missing")?
        .canonicalize()?;
    crate::mcp_permissions_probe::seed(&dir.join("sessions.v2.json"), false)?;
    let terminal = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(wait_running(&terminal))?;
    executor.block_on(terminal.input(TerminalInput::Write(
        b"ping -n 2 127.0.0.1 >nul & echo FSTTY_POLICY_BACKGROUND\r".to_vec(),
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
    let service = host.clone();
    let a = appearance.controller.clone();
    let desktop = choices.desktop.clone();
    let t = terminal.clone();
    let en = original.language == fstty_core::models::Language::EnUs;
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(
            Driver(tx),
            Case {
                c,
                host: service,
                a,
                desktop,
                dir,
                terminal: t,
                en,
            },
        )
        .await
    });
    let window = show_window(
        workspace.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            policy: Some(probe),
            duration: Some(Duration::from_secs(65)),
            ..Default::default()
        },
    );
    let result = executor.block_on(task)?;
    window?;
    result?;
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    let current = host.settings()?;
    assert_eq!(current.mcp_enabled, original.mcp_enabled);
    assert_eq!(current.mcp_http_enabled, original.mcp_http_enabled);
    assert_eq!(current.mcp_http_port, original.mcp_http_port);
    println!("policy editor: native modal/rule typing and focus, cancel/confirm/save separation, real JSON and SQLite, chooser cancellation/error and stale response, revision guard, both lists and 8 themes passed; real CMD screen preserved; OS chooser controlled");
    Ok(())
}
