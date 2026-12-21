//! Compiled About/history/settings callbacks, real stores/CMD and controlled desktop effects.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalInput, Workspace},
    show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow, WindowChecks,
};
use fstty_core::{
    appearance::AppearanceController as Appearance,
    desktop_actions::{self, Outcome, Request},
    font_input::Modifiers,
    general_settings::Controller,
    models::{AppError, Language, UpdateSourcePreference},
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
    updates: Mutex<Vec<crate::updates::Request>>,
    repairs: Mutex<Vec<oneshot::Sender<crate::installation::Reply>>>,
    requests: Mutex<Vec<Request>>,
    replies: Mutex<Vec<Reply>>,
}
pub fn platform() -> Arc<Fixture> {
    static INSTANCE: OnceLock<Arc<Fixture>> = OnceLock::new();
    INSTANCE
        .get_or_init(|| Arc::new(Fixture::default()))
        .clone()
}
impl desktop_actions::Platform for Fixture {
    fn perform(&self, request: Request) -> desktop_actions::ResultFuture<'_> {
        let (tx, rx) = oneshot::channel();
        self.requests.lock().unwrap().push(request);
        self.replies.lock().unwrap().push(tx);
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
    fn release(&self, result: Result<Outcome, AppError>) {
        self.replies.lock().unwrap().remove(0).send(result).unwrap();
    }
}
pub fn install(choices: &mut Rc<catalogue::Runtime>) {
    Rc::get_mut(choices).expect("before window").updates =
        Some(crate::updates::Runtime::new(true, |request| {
            platform().updates.lock().unwrap().push(request);
        }));
    Rc::get_mut(choices).expect("before window").installation = Some(
        crate::installation::Runtime::new(r"C:\Program Files\FsTTY 测试".to_string(), |force| {
            let (tx, rx) = oneshot::channel();
            if force {
                platform().repairs.lock().unwrap().push(tx);
            } else {
                assert!(tx
                    .send(Err("Shortcut in use / 快捷方式被占用".into()))
                    .is_ok());
            }
            rx
        }),
    );
}
enum Command {
    Update(i32),
    ScrollUpdates(bool),
    Repair,
    ModeError(&'static str),
    Read,
    Settings(bool),
    About,
    General,
    Project,
    Copy,
    Auto(bool),
    Source(i32),
    History,
    CloseHistory,
    Key(&'static str, bool, bool, bool),
    Capture(&'static str),
    Resize(bool),
    Theme(i32),
    Language(i32),
}
struct View {
    settings: bool,
    repairing: bool,
    issues: String,
    restart: bool,
    page: i32,
    history: bool,
    opening: bool,
    copied: bool,
    error: String,
    auto: bool,
    source: i32,
    actual_auto: bool,
    actual_source: i32,
    rows: usize,
    title: String,
    section: String,
    focused: i32,
    trigger: bool,
    offset: f32,
    check: bool,
    update_busy: bool,
    installing: bool,
    update_verified: bool,
    update_progress: String,
    update_error: String,
    update_title: String,
}
type Message = (Command, oneshot::Sender<View>);
#[derive(Clone)]
pub struct Probe {
    rx: Arc<Mutex<mpsc::Receiver<Message>>>,
    done: Arc<AtomicBool>,
}
#[derive(Clone)]
struct Driver(mpsc::SyncSender<Message>);
struct Finish(Option<Arc<AtomicBool>>);
impl Drop for Finish {
    fn drop(&mut self) {
        if let Some(done) = self.0.take() {
            done.store(true, Ordering::Release);
        }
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
            Command::ScrollUpdates(show) => ui.invoke_show_updates(show),
            Command::Update(action) => ui.global::<crate::UpdatePanel>().invoke_action(action),
            Command::ModeError(value) => ui.set_mode_error(value.into()),
            Command::Read => {}
            Command::Settings(v) => ui.invoke_settings_toggle(v),
            Command::About => ui.invoke_show_about(),
            Command::Repair => ui.global::<crate::InstallationPanel>().invoke_repair(),
            Command::General => ui.invoke_show_general(),
            Command::Project => ui.invoke_about_project_open(),
            Command::Copy => ui.invoke_about_email_copy(),
            Command::Auto(v) => ui.invoke_about_auto_change(v),
            Command::Source(i) => ui.invoke_about_source_change(i),
            Command::History => ui.invoke_about_history(),
            Command::CloseHistory => ui.invoke_about_history_close(),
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
            Command::Capture(name) => assert!(crate::workspace_probe::capture(ui, name)),
            Command::Resize(narrow) => ui.window().set_size(slint::LogicalSize::new(
                if narrow { 960. } else { 1440. },
                if narrow { 640. } else { 920. },
            )),
            Command::Theme(i) => ui.invoke_theme_change(i),
            Command::Language(i) => ui.invoke_general_language(i),
        }
        let panel = ui.global::<crate::InstallationPanel>();
        let _ = tx.send(View {
            repairing: panel.get_busy(),
            issues: panel.get_issues().into(),
            restart: panel.get_restart_agent(),
            settings: ui.get_settings_open(),
            page: ui.get_settings_page(),
            history: ui.get_about_history_open(),
            opening: ui.get_about_opening(),
            copied: ui.get_about_copied(),
            error: ui.get_visible_about_error().into(),
            auto: ui.get_about_auto(),
            source: ui.get_about_source(),
            actual_auto: ui.get_displayed_about_auto(),
            actual_source: ui.get_displayed_about_source(),
            rows: ui.get_about_rows().row_count(),
            title: ui
                .get_about_rows()
                .row_data(0)
                .map(|r| r.title.to_string())
                .unwrap_or_default(),
            section: ui
                .get_about_rows()
                .row_data(1)
                .map(|r| r.title.to_string())
                .unwrap_or_default(),
            focused: ui.get_about_history_focused(),
            trigger: ui.get_about_trigger_focused(),
            offset: ui.get_about_history_offset(),
            check: ui.get_about_check_enabled(),
            update_busy: ui.global::<crate::UpdatePanel>().get_busy(),
            installing: ui.global::<crate::UpdatePanel>().get_installing(),
            update_verified: ui.global::<crate::UpdatePanel>().get_verified(),
            update_progress: ui.global::<crate::UpdatePanel>().get_progress().into(),
            update_error: ui.global::<crate::UpdatePanel>().get_error().into(),
            update_title: ui.global::<crate::UpdatePanel>().get_title().into(),
        });
    }
}
impl Driver {
    async fn send(&self, c: Command) -> io::Result<View> {
        // Allow native control theme transitions and resize layout to settle before visual evidence.
        if matches!(&c, Command::Capture(_)) {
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
}
struct Blocker(PathBuf);
impl Blocker {
    fn new(path: PathBuf) -> io::Result<Self> {
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Blocker {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}
fn next(action: crate::updates::Action) -> crate::updates::Request {
    let f = platform();
    let mut requests = f.updates.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = requests.remove(0);
    assert_eq!(request.action, action);
    request
}
fn offer() -> crate::updates::Outcome {
    use fstty_core::models::{AppUpdateInfo, AppUpdateSource};
    crate::updates::Outcome::Checked(Some(AppUpdateInfo {
        version: "9.8.7".into(),
        source: AppUpdateSource::GitHub,
        date: None,
        body: Some(
            concat!(
                "<!-- release-notes:zh-CN:start -->更新说明<!-- release-notes:zh-CN:end -->",
                "<!-- release-notes:en-US:start -->Release notes<!-- release-notes:en-US:end -->"
            )
            .into(),
        ),
    }))
}
async fn updates(d: &Driver) -> io::Result<()> {
    use crate::updates::{Action, Outcome as Reply, Package};
    d.send(Command::Update(0)).await?;
    assert!(next(Action::Automatic)
        .reply
        .send(Ok(Reply::Checked(None)))
        .is_ok());
    assert!(d.send(Command::Read).await?.check);
    d.send(Command::Update(0)).await?;
    d.send(Command::Update(0)).await?;
    assert!(next(Action::Check).reply.send(Ok(offer())).is_ok());
    assert!(d.send(Command::Read).await?.update_title.contains("9.8.7"));
    assert!(!d.send(Command::Update(5)).await?.installing);
    d.send(Command::Update(1)).await?;
    let cancelled = next(Action::Download);
    cancelled.progress.send_replace((4096, Some(8192)));
    assert!(d
        .send(Command::Read)
        .await?
        .update_progress
        .contains("4 / 8"));
    d.send(Command::Update(4)).await?;
    assert!(cancelled
        .reply
        .send(Ok(Reply::Verified(Package::Probe(8192))))
        .is_err());
    d.send(Command::Update(1)).await?;
    assert!(next(Action::Download)
        .reply
        .send(Err(
            "Signature verification failed / 更新包签名验证失败".into()
        ))
        .is_ok());
    let invalid = d.send(Command::Read).await?;
    assert!(!invalid.update_verified && invalid.update_error.contains("Signature"));
    d.send(Command::ScrollUpdates(true)).await?;
    d.send(Command::Capture("update-invalid")).await?;
    d.send(Command::Update(1)).await?;
    let retry = next(Action::Download);
    d.send(Command::General).await?;
    assert!(retry
        .reply
        .send(Ok(Reply::Verified(Package::Probe(8192))))
        .is_ok());
    let v = d.send(Command::About).await?;
    assert!(!v.update_busy && v.update_verified && v.update_error.is_empty());
    assert!(v.update_title.contains("8 KiB"));
    d.send(Command::ScrollUpdates(true)).await?;
    d.send(Command::Capture("update-verified")).await?;
    for reason in [
        "Authorization cancelled / 已取消管理员授权",
        "Installation cancelled / 应用更新已取消",
    ] {
        assert!(d.send(Command::Update(5)).await?.installing);
        for action in [5, 4, 3, 1, 0] {
            assert!(d.send(Command::Update(action)).await?.installing);
        }
        d.send(Command::Repair).await?;
        assert!(platform().repairs.lock().unwrap().is_empty());
        let request = next(Action::Install);
        let job = request.install.unwrap();
        assert!(matches!(job.package, Package::Probe(8192)));
        job.saves.await.unwrap();
        d.send(Command::Capture("update-authorizing")).await?;
        assert!(request.reply.send(Err(reason.into())).is_ok());
        let v = d.send(Command::Read).await?;
        assert!(!v.installing && !v.update_busy && v.update_verified);
        assert_eq!(v.update_error, reason);
    }
    d.send(Command::Capture("update-cancelled")).await?;
    d.send(Command::ScrollUpdates(false)).await?;
    d.send(Command::Update(3)).await?;
    assert!(next(Action::Discard).reply.send(Ok(Reply::Cleared)).is_ok());
    d.send(Command::Update(0)).await?;
    assert!(next(Action::Check).reply.send(Ok(offer())).is_ok());
    d.send(Command::Update(2)).await?;
    assert!(next(Action::Ignore)
        .reply
        .send(Err("Save failed".into()))
        .is_ok());
    assert!(d.send(Command::Read).await?.update_title.contains("9.8.7"));
    d.send(Command::Update(2)).await?;
    assert!(next(Action::Ignore).reply.send(Ok(Reply::Cleared)).is_ok());
    assert!(d.send(Command::Read).await?.check);
    Ok(())
}

async fn scenario(d: Driver, g: Controller, a: Appearance, directory: PathBuf) -> io::Result<()> {
    let original = g.status().value;
    let en = original.language == Language::EnUs;
    d.send(Command::Settings(true)).await?;
    d.send(Command::About).await?;
    let v = d.send(Command::Read).await?;
    assert_eq!(v.page, 1);
    assert!(!v.check);
    assert!(v.issues.contains("Shortcut in use") && !v.repairing);
    d.send(Command::Resize(true)).await?;
    d.send(Command::Capture("installation-error")).await?;
    assert!(d.send(Command::Repair).await?.repairing);
    d.send(Command::Repair).await?;
    d.send(Command::General).await?;
    assert_eq!(platform().repairs.lock().unwrap().len(), 1);
    assert!(platform()
        .repairs
        .lock()
        .unwrap()
        .remove(0)
        .send(Ok(fstty_backend::installation::InstallationStatus {
            restart_agent: true,
            ..Default::default()
        }))
        .is_ok());
    d.send(Command::Read).await?;
    d.send(Command::Repair).await?;
    assert!(platform().repairs.lock().unwrap().is_empty());
    let repaired = d.send(Command::About).await?;
    assert!(repaired.restart && !repaired.repairing && repaired.issues.is_empty());
    d.send(Command::Capture("installation-repaired")).await?;
    updates(&d).await?;
    d.send(Command::Resize(false)).await?;
    d.send(Command::ModeError(
        "Lightweight preparation failed / 轻量准备失败",
    ))
    .await?;
    assert!(d
        .send(Command::Read)
        .await?
        .error
        .contains("Lightweight preparation failed"));
    d.send(Command::ModeError("")).await?;
    assert_eq!(v.auto, v.actual_auto);
    assert_eq!(v.source, v.actual_source);
    let blocker = Blocker::new(directory.join("settings.v1.json.tmp"))?;
    d.send(Command::Auto(!original.auto_update)).await?;
    assert!(g.wait().await.is_err());
    let v = d.send(Command::Read).await?;
    assert_eq!(v.auto, original.auto_update);
    assert_eq!(v.actual_auto, v.auto);
    assert!(!v.error.is_empty());
    d.send(Command::Capture("about-save-error")).await?;
    drop(blocker);
    d.send(Command::Auto(!original.auto_update)).await?;
    g.wait().await.map_err(io::Error::other)?;
    assert_eq!(
        d.send(Command::Read).await?.actual_auto,
        !original.auto_update
    );
    d.send(Command::Source(2)).await?;
    g.wait().await.map_err(io::Error::other)?;
    assert_eq!(d.send(Command::Read).await?.actual_source, 2);
    d.send(Command::Source(99)).await?;
    assert!(!d.send(Command::Read).await?.error.is_empty());
    assert_eq!(
        g.status().value.update_source,
        UpdateSourcePreference::Mirror
    );
    d.send(Command::Project).await?;
    assert!(matches!(
        platform().received(1).await?,
        Request::OpenProject
    ));
    d.send(Command::Project).await?;
    assert_eq!(platform().requests.lock().unwrap().len(), 1);
    assert!(d.send(Command::Read).await?.opening);
    d.send(Command::Settings(false)).await?;
    platform().release(Err(AppError::Internal("Open failed / 无法打开项目".into())));
    tokio::time::sleep(Duration::from_millis(32)).await;
    d.send(Command::Settings(true)).await?;
    d.send(Command::About).await?;
    assert!(!d.send(Command::Read).await?.error.is_empty());
    d.send(Command::Project).await?;
    platform().received(2).await?;
    platform().release(Ok(Outcome::ProjectOpened));
    tokio::time::sleep(Duration::from_millis(32)).await;
    assert!(d.send(Command::Read).await?.error.is_empty());
    d.send(Command::Copy).await?;
    assert!(
        matches!(platform().received(3).await?,Request::CopyText(t)if t==fstty_core::about::CONTACT_EMAIL)
    );
    platform().release(Err(AppError::Internal(
        "Clipboard blocked / 剪贴板不可用".into(),
    )));
    tokio::time::sleep(Duration::from_millis(32)).await;
    let v = d.send(Command::Read).await?;
    assert!(!v.copied && !v.error.is_empty());
    d.send(Command::Copy).await?;
    platform().received(4).await?;
    platform().release(Ok(Outcome::Copied));
    tokio::time::sleep(Duration::from_millis(32)).await;
    assert!(d.send(Command::Read).await?.copied);
    d.send(Command::History).await?;
    let v = d.send(Command::Read).await?;
    assert!(v.history && v.rows > 20);
    assert!(v.title.starts_with("v2.1.0 · 2026-11-15"));
    assert!(v.section.contains(if en {
        "Features & Improvements"
    } else {
        "功能与优化"
    }));
    d.send(Command::Settings(false)).await?;
    assert!(d.send(Command::Read).await?.settings);
    d.send(Command::Key("Tab", false, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focused, 0);
    d.send(Command::Key("Tab", false, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focused, 1);
    d.send(Command::Key("PageDown", false, false, false))
        .await?;
    assert!(d.send(Command::Read).await?.offset < 0.);
    d.send(Command::Key("Tab", true, false, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focused, 0);
    d.send(Command::Key("Tab", false, true, false)).await?;
    assert_eq!(d.send(Command::Read).await?.focused, 0);
    d.send(Command::Key("Escape", false, false, true)).await?;
    assert!(d.send(Command::Read).await?.history);
    d.send(Command::Key("Escape", false, false, false)).await?;
    let v = d.send(Command::Read).await?;
    assert!(!v.history && v.trigger);
    for (i, name) in [
        "history-system",
        "history-light",
        "history-dark",
        "history-terracotta",
        "history-mint",
        "history-lavender",
        "history-rainbow",
        "history-ice",
    ]
    .into_iter()
    .enumerate()
    {
        d.send(Command::General).await?;
        d.send(Command::Theme(i as i32)).await?;
        a.flush().await.map_err(io::Error::other)?;
        d.send(Command::About).await?;
        d.send(Command::History).await?;
        assert_eq!(d.send(Command::Read).await?.offset, 0.);
        d.send(Command::Capture(name)).await?;
        d.send(Command::CloseHistory).await?;
    }
    d.send(Command::Resize(true)).await?;
    d.send(Command::Read).await?;
    d.send(Command::Capture("about-narrow")).await?;
    d.send(Command::History).await?;
    d.send(Command::Read).await?;
    d.send(Command::Capture("history-narrow")).await?;
    d.send(Command::CloseHistory).await?;
    d.send(Command::General).await?;
    d.send(Command::Language(if en { 0 } else { 1 })).await?;
    g.wait().await.map_err(io::Error::other)?;
    d.send(Command::About).await?;
    d.send(Command::History).await?;
    assert!(d.send(Command::Read).await?.section.contains(if en {
        "功能与优化"
    } else {
        "Features & Improvements"
    }));
    d.send(Command::Capture("history-language-switch")).await?;
    d.send(Command::CloseHistory).await?;
    d.send(Command::General).await?;
    d.send(Command::Language(if en { 1 } else { 0 })).await?;
    g.wait().await.map_err(io::Error::other)?;
    d.send(Command::Theme(0)).await?;
    a.flush().await.map_err(io::Error::other)?;
    d.send(Command::About).await?;
    d.send(Command::Source(match original.update_source {
        UpdateSourcePreference::Auto => 0,
        UpdateSourcePreference::GitHub => 1,
        UpdateSourcePreference::Mirror => 2,
    }))
    .await?;
    g.wait().await.map_err(io::Error::other)?;
    d.send(Command::Auto(original.auto_update)).await?;
    g.wait().await.map_err(io::Error::other)?;
    assert_eq!(platform().requests.lock().unwrap().len(), 4);

    // Simulate only the Broker reply. The application must quit its own event
    // loop through the production handoff path, with the CMD session still live.
    use crate::updates::{Action, Outcome as Reply, Package};
    d.send(Command::Update(0)).await?;
    assert!(next(Action::Check).reply.send(Ok(offer())).is_ok());
    d.send(Command::Read).await?;
    d.send(Command::Update(1)).await?;
    assert!(next(Action::Download)
        .reply
        .send(Ok(Reply::Verified(Package::Probe(8192))))
        .is_ok());
    assert!(d.send(Command::Read).await?.update_verified);
    assert!(d.send(Command::Update(5)).await?.installing);
    let request = next(Action::Install);
    request
        .install
        .unwrap()
        .saves
        .await
        .map_err(io::Error::other)?;
    assert!(request.reply.send(Ok(Reply::Cleared)).is_ok());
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
        b"ping -n 2 127.0.0.1 >nul & echo FSTTY_ABOUT_BACKGROUND\r".to_vec(),
    )))?;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    let directory = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|p| p[0] == "--data-dir")
        .map(|p| PathBuf::from(&p[1]))
        .ok_or("isolated directory missing")?
        .canonicalize()?;
    let original = host.settings()?;
    let (tx, rx) = mpsc::sync_channel(1);
    let done = Arc::new(AtomicBool::new(false));
    let probe = Probe {
        rx: Arc::new(Mutex::new(rx)),
        done: done.clone(),
    };
    let general = choices.general.clone();
    let state = appearance.controller.clone();
    let task = executor.spawn(async move {
        let mut finish = Finish(Some(done));
        scenario(Driver(tx), general, state, directory).await?;
        finish.0 = None;
        Ok::<(), io::Error>(())
    });
    let window = show_window(
        workspace.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            about: Some(probe),
            duration: Some(Duration::from_secs(65)),
            ..Default::default()
        },
    );
    let result = executor.block_on(task)?;
    executor.block_on(choices.general.wait())?;
    window?;
    result?;
    assert!(choices.updates.as_ref().unwrap().exit_requested());
    let settings = host.settings()?;
    assert_eq!(settings.auto_update, original.auto_update);
    assert_eq!(settings.update_source, original.update_source);
    assert_eq!(settings.language, original.language);
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    executor.block_on(wait_text(&terminal, "FSTTY_ABOUT_BACKGROUND"))?;
    println!("about: bilingual history, settings failure/retry, 8 themes, focus and same CMD screen passed; installation retry and controlled updates (check, cancel, signature error, retry, dismiss, ignore, deployment exit request) passed; no real installation, update network, browser or clipboard access");
    Ok(())
}
