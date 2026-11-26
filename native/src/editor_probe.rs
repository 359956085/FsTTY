//! Isolated compiled Slint callbacks and real local session storage. Not physical OS input.
use crate::{
    appearance, catalogue, local,
    runtime::{Phase, TerminalInput, Workspace},
    session_editor, show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow,
    WindowChecks,
};
use fstty_core::{session_editor::Controller, shortcuts};
use slint::Model;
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
type Request = (Command, oneshot::Sender<Snapshot>);
#[derive(Clone)]
pub struct Probe {
    requests: Arc<Mutex<mpsc::Receiver<Request>>>,
    done: Arc<AtomicBool>,
}
struct Finish(Arc<AtomicBool>);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
#[derive(Clone)]
struct Driver(mpsc::SyncSender<Request>);
enum Command {
    New,
    Kind(i32),
    Field(&'static str, String),
    Admin(bool),
    Save,
    DoubleSave,
    Cancel,
    Escape(bool, bool),
    Menu(String),
    Action(i32),
    FocusNext(bool),
    Read,
}
struct Snapshot {
    open: bool,
    menu: bool,
    editing: bool,
    deleting: bool,
    busy: bool,
    kind: i32,
    name: String,
    error: String,
    focus: i32,
    menu_saved: bool,
    english: bool,
    panes: usize,
}
impl Probe {
    fn new() -> (Self, Driver) {
        let (tx, rx) = mpsc::sync_channel(1);
        (
            Self {
                requests: Arc::new(Mutex::new(rx)),
                done: Default::default(),
            },
            Driver(tx),
        )
    }
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    pub fn tick(&self, ui: &NativeWindow, editor: &session_editor::Ui, list: &catalogue::Ui) {
        let Ok((command, reply)) = self.requests.lock().unwrap().try_recv() else {
            return;
        };
        list.sync(ui);
        editor.sync(ui);
        match command {
            Command::New => ui.invoke_session_new(),
            Command::Kind(value) => {
                ui.set_editor_kind(value);
                ui.invoke_editor_kind_change(value);
            }
            Command::Field(field, value) => match field {
                "name" => ui.set_editor_name(value.into()),
                "group" => ui.set_editor_group(value.into()),
                "directory" => ui.set_editor_directory(value.into()),
                "host" => ui.set_editor_host(value.into()),
                "port" => ui.set_editor_port(value.into()),
                "username" => ui.set_editor_username(value.into()),
                _ => panic!("unknown fixture field"),
            },
            Command::Admin(value) => ui.set_editor_admin(value),
            Command::Save => ui.invoke_editor_save(),
            Command::DoubleSave => {
                ui.invoke_editor_save();
                ui.invoke_editor_save();
            }
            Command::Cancel => ui.invoke_editor_cancel(),
            Command::Escape(repeat, composing) => {
                editor.key(ui, "Escape", repeat, composing);
            }
            Command::Menu(key) => ui.invoke_list_context(key.into(), 24., 150.),
            Command::Action(value) => ui.invoke_context_action(value),
            Command::FocusNext(back) => ui.invoke_advance_editor_focus(back),
            Command::Read => {}
        }
        editor.sync(ui);
        let _ = reply.send(Snapshot {
            open: ui.get_editor_open(),
            menu: ui.get_context_open(),
            editing: ui.get_editor_editing(),
            deleting: ui.get_editor_delete(),
            busy: ui.get_editor_busy(),
            kind: ui.get_editor_kind(),
            name: ui.get_editor_name().to_string(),
            error: ui.get_editor_error().to_string(),
            focus: ui.get_editor_focused(),
            menu_saved: ui.get_context_saved(),
            english: ui.get_settings_english(),
            panes: ui.get_panes().row_count(),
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
}
struct Blocker(PathBuf);
impl Blocker {
    fn new(directory: &std::path::Path) -> io::Result<Self> {
        let path = directory.join("sessions.v2.json.tmp");
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Blocker {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}
async fn scenario(
    driver: Driver,
    workspace: Workspace,
    sessions: Controller,
    prefs: fstty_core::committed::Controller<fstty_core::catalogue::preferences::Preferences>,
    directory: PathBuf,
    english: bool,
) -> io::Result<()> {
    let background = workspace.terminals()[0].clone();
    let screen = background.screen().unwrap();
    let generation = background.generation();
    let initial = driver.send(Command::New).await?;
    assert!(initial.open);
    assert_eq!(initial.english, english);
    assert_eq!(initial.focus, 0);
    assert!(!initial.editing);
    for expected in [1, 2, 3, 4, 13, 5, 6, 11, 12, 0] {
        assert_eq!(
            driver.send(Command::FocusNext(false)).await?.focus,
            expected
        );
    }
    driver
        .send(Command::Field("host", "example.test".into()))
        .await?;
    driver
        .send(Command::Field("username", "test".into()))
        .await?;
    driver.send(Command::Field("port", "22.5".into())).await?;
    let invalid = driver.send(Command::Save).await?;
    assert!(invalid.open);
    assert!(!invalid.error.is_empty());
    assert!(!invalid.busy);
    assert_eq!(workspace.terminals().len(), 1);
    assert!(driver.send(Command::Escape(false, true)).await?.open);
    assert!(driver.send(Command::Escape(true, false)).await?.open);
    assert!(!driver.send(Command::Escape(false, false)).await?.open);
    driver.send(Command::New).await?;
    driver.send(Command::Kind(1)).await?;
    driver
        .send(Command::Field("name", "Fixture 原生 CMD".into()))
        .await?;
    driver
        .send(Command::Field("group", "Native Fixtures".into()))
        .await?;
    driver
        .send(Command::Field(
            "directory",
            directory.to_string_lossy().into_owned(),
        ))
        .await?;
    driver.send(Command::DoubleSave).await?;
    sessions.wait().await.map_err(io::Error::other)?;
    let saved = sessions.status().completed.unwrap().change.unwrap();
    assert!(saved.created);
    let key = saved.key;
    assert!(!driver.send(Command::Read).await?.open);
    let created = workspace
        .terminals()
        .into_iter()
        .filter(|t| t.source_key() == key)
        .collect::<Vec<_>>();
    assert_eq!(created.len(), 1);
    let first = created[0].clone();
    wait_running(&first).await?;
    assert_eq!(driver.send(Command::Read).await?.panes, 2);
    let first_screen = first.screen().unwrap();
    let first_generation = first.generation();
    assert!(driver.send(Command::Menu(key.clone())).await?.menu_saved);
    let edit = driver.send(Command::Action(4)).await?;
    assert!(edit.open && edit.editing);
    assert_eq!(edit.kind, 1);
    assert_eq!(edit.name, "Fixture 原生 CMD");
    assert_eq!(edit.focus, 3);
    for expected in [4, 13, 7, 14, 8, 11, 12, 3] {
        assert_eq!(
            driver.send(Command::FocusNext(false)).await?.focus,
            expected
        );
    }
    let primary = directory.join("sessions.v2.json");
    let unchanged = std::fs::read(&primary)?;
    let blocker = Blocker::new(&directory)?;
    driver
        .send(Command::Field("name", "Fixture renamed CMD".into()))
        .await?;
    driver.send(Command::Admin(true)).await?;
    driver.send(Command::Save).await?;
    assert!(sessions.wait().await.is_err());
    let failed = driver.send(Command::Read).await?;
    assert!(failed.open);
    assert!(!failed.error.is_empty());
    assert_eq!(failed.name, "Fixture renamed CMD");
    assert_eq!(std::fs::read(&primary)?, unchanged);
    assert_eq!(first.snapshot().phase, Phase::Running);
    drop(blocker);
    driver.send(Command::Save).await?;
    sessions.wait().await.map_err(io::Error::other)?;
    assert!(!driver.send(Command::Read).await?.open);
    assert!(Arc::ptr_eq(&first_screen, &first.screen().unwrap()));
    assert_eq!(first_generation, first.generation());
    driver.send(Command::Menu(key.clone())).await?;
    driver.send(Command::Action(1)).await?;
    let local = workspace
        .terminals()
        .into_iter()
        .filter(|t| t.source_key() == key)
        .collect::<Vec<_>>();
    assert_eq!(local.len(), 2);
    for t in &local {
        wait_running(t).await?;
    }
    // Temporary normal launch must not rewrite the saved administrator default.
    let groups = sessions.status().groups;
    let profile = groups
        .iter()
        .flat_map(|g| &g.sessions)
        .find_map(|p| match p {
            fstty_core::models::WorkspaceSession::Local(p) if key == format!("local:{}", p.id) => {
                Some(p)
            }
            _ => None,
        })
        .unwrap();
    assert!(profile.run_as_admin);
    driver.send(Command::Menu(key.clone())).await?;
    driver.send(Command::Action(3)).await?;
    prefs.wait().await.map_err(io::Error::other)?;
    assert!(prefs.status().value.favorites.contains(&key));
    driver.send(Command::Menu(key.clone())).await?;
    let deleting = driver.send(Command::Action(5)).await?;
    assert!(deleting.open && deleting.deleting);
    assert_eq!(deleting.focus, 11);
    assert!(!driver.send(Command::Cancel).await?.open);
    assert_eq!(workspace.terminals().len(), 3);
    driver.send(Command::Menu(key.clone())).await?;
    driver.send(Command::Action(5)).await?;
    let blocker = Blocker::new(&directory)?;
    driver.send(Command::Save).await?;
    assert!(sessions.wait().await.is_err());
    assert!(driver.send(Command::Read).await?.open);
    for t in &local {
        assert_eq!(t.snapshot().phase, Phase::Running);
    }
    drop(blocker);
    driver.send(Command::Save).await?;
    sessions.wait().await.map_err(io::Error::other)?;
    assert!(!driver.send(Command::Read).await?.open);
    prefs.wait().await.map_err(io::Error::other)?;
    assert!(!prefs.status().value.favorites.contains(&key));
    for t in &local {
        t.closed().await?;
    }
    assert_eq!(
        workspace
            .terminals()
            .iter()
            .map(|t| t.id())
            .collect::<Vec<_>>(),
        [background.id()]
    );
    assert!(!driver.send(Command::Menu(key)).await?.menu);
    let quick = driver.send(Command::Menu("quick:cmd".into())).await?;
    assert!(quick.menu && !quick.menu_saved);
    assert!(!driver.send(Command::Action(4)).await?.open);
    background
        .input(TerminalInput::Write(
            b"echo FSTTY_EDITOR_RETAINED\r".to_vec(),
        ))
        .await?;
    wait_text(&background, "FSTTY_EDITOR_RETAINED").await?;
    assert!(Arc::ptr_eq(&screen, &background.screen().unwrap()));
    assert_eq!(generation, background.generation());
    Ok(())
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: shortcuts::Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let terminal = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(wait_running(&terminal))?;
    let directory = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|p| p[0] == "--data-dir")
        .map(|p| PathBuf::from(&p[1]))
        .ok_or("missing isolated acceptance data")?
        .canonicalize()?;
    let (probe, driver) = Probe::new();
    let done = probe.done.clone();
    let app = workspace.clone();
    let sessions = choices.sessions.clone();
    let prefs = choices.prefs.clone();
    let english = host.settings()?.language == fstty_core::models::Language::EnUs;
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(driver, app, sessions, prefs, directory, english).await
    });
    let window = show_window(
        workspace.clone(),
        choices,
        appearance,
        shortcuts,
        WindowChecks {
            duration: Some(Duration::from_secs(90)),
            editor: Some(probe),
            ..Default::default()
        },
    );
    let result = executor.block_on(task)?;
    window?;
    result?;
    println!("editor: compiled bilingual form/menu callbacks, Tab cycle, IME/repeat Escape, invalid input, one create, atomic save failure/retry, metadata-only edit, temporary permission snapshot, delete cancel/failure/cleanup, stale target rejection and unrelated live session retained; english={english}");
    Ok(())
}
