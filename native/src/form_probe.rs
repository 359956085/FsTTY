//! Compiled form/menu callbacks with injected desktop effects. OS dialog/clipboard not automated.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalInput, Workspace},
    session_editor, show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow,
    WindowChecks,
};
use fstty_core::{
    desktop_actions::{self, Outcome, Request},
    models::AppError,
    session_editor::Controller,
    shortcuts,
};
use slint::Model;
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
    static INSTANCE: OnceLock<Arc<Fixture>> = OnceLock::new();
    INSTANCE
        .get_or_init(|| {
            Arc::new(Fixture {
                requests: Default::default(),
                reply: Mutex::new(Ok(Outcome::Directory(None))),
                gate: Semaphore::new(0),
            })
        })
        .clone()
}
impl desktop_actions::Platform for Fixture {
    fn perform(&self, request: Request) -> desktop_actions::ResultFuture<'_> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(request);
            let permit = self
                .gate
                .acquire()
                .await
                .map_err(|e| AppError::Internal(e.to_string()))?;
            permit.forget();
            self.reply.lock().unwrap().clone()
        })
    }
}
impl Fixture {
    fn release(&self, result: Result<Outcome, AppError>) {
        *self.reply.lock().unwrap() = result;
        self.gate.add_permits(1);
    }
    async fn received(&self, n: usize) -> io::Result<()> {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.requests.lock().unwrap().len() < n {
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(io::Error::other)
    }
}
type Message = (Command, oneshot::Sender<Snapshot>);
#[derive(Clone)]
pub struct Probe {
    rx: Arc<Mutex<mpsc::Receiver<Message>>>,
    done: Arc<AtomicBool>,
}
struct Finish(Arc<AtomicBool>);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
#[derive(Clone)]
struct Driver(mpsc::SyncSender<Message>);
enum Command {
    New,
    Kind(i32),
    Name(String),
    Directory(String),
    Group(String),
    ShowGroups,
    ManyGroups,
    GroupKey(&'static str, bool, bool),
    Choose(i32),
    Browse,
    Cancel,
    Save,
    Menu(String),
    MenuNext(bool),
    MenuAction(i32),
    Read,
}
struct Snapshot {
    open: bool,
    busy: bool,
    group_open: bool,
    group_scroll: f32,
    group: String,
    choices: Vec<String>,
    directory: String,
    error: String,
    focus: i32,
    status: String,
    menu_focus: i32,
    panes: usize,
    english: bool,
}
impl Probe {
    fn new() -> (Self, Driver) {
        let (tx, rx) = mpsc::sync_channel(1);
        (
            Self {
                rx: Arc::new(Mutex::new(rx)),
                done: Default::default(),
            },
            Driver(tx),
        )
    }
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    pub fn tick(&self, ui: &NativeWindow, editor: &session_editor::Ui, list: &catalogue::Ui) {
        let Ok((command, reply)) = self.rx.lock().unwrap().try_recv() else {
            return;
        };
        list.sync(ui);
        editor.sync(ui);
        match command {
            Command::New => ui.invoke_session_new(),
            Command::Kind(v) => {
                ui.set_editor_kind(v);
                ui.invoke_editor_kind_change(v);
            }
            Command::Name(v) => ui.set_editor_name(v.into()),
            Command::Directory(v) => ui.set_editor_directory(v.into()),
            Command::Group(v) => ui.set_editor_group(v.into()),
            Command::ShowGroups => ui.invoke_show_editor_group_choices(),
            Command::ManyGroups => {
                ui.set_editor_groups(
                    Rc::new(slint::VecModel::from(
                        (0..24)
                            .map(|n| slint::SharedString::from(format!("Long group 中文 {n}")))
                            .collect::<Vec<_>>(),
                    ))
                    .into(),
                );
                ui.set_editor_group("Long group 中文 23".into());
                ui.invoke_show_editor_group_choices();
            }
            Command::GroupKey(code, repeat, ime) => {
                assert!(editor.key(ui, code, repeat, ime));
            }
            Command::Choose(i) => ui.invoke_choose_editor_group(i),
            Command::Browse => {
                ui.invoke_editor_browse();
                ui.invoke_editor_browse();
            }
            Command::Cancel => ui.invoke_editor_cancel(),
            Command::Save => ui.invoke_editor_save(),
            Command::Menu(k) => ui.invoke_list_context(k.into(), -1., -1.),
            Command::MenuNext(back) => ui.invoke_advance_context_focus(back),
            Command::MenuAction(a) => ui.invoke_context_action(a),
            Command::Read => {}
        }
        list.sync(ui);
        editor.sync(ui);
        let _ = reply.send(Snapshot {
            open: ui.get_editor_open(),
            busy: ui.get_editor_busy(),
            group_open: ui.get_editor_group_choices_open(),
            group_scroll: ui.get_editor_group_choices_scroll(),
            group: ui.get_editor_group().to_string(),
            choices: ui
                .get_editor_groups()
                .iter()
                .map(|s| s.to_string())
                .collect(),
            directory: ui.get_editor_directory().to_string(),
            error: ui.get_editor_error().to_string(),
            focus: ui.get_editor_focused(),
            status: ui.get_status_message().to_string(),
            menu_focus: ui.get_context_focused(),
            panes: ui.get_panes().row_count(),
            english: ui.get_settings_english(),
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
async fn scenario(
    driver: Driver,
    sessions: Controller,
    effects: desktop_actions::Controller,
    workspace: Workspace,
    directory: PathBuf,
    english: bool,
) -> io::Result<()> {
    let fixture = fixture();
    let start = driver.send(Command::New).await?;
    assert!(start.open && start.english == english);
    assert_eq!(start.panes, 1);
    driver.send(Command::Kind(1)).await?;
    driver
        .send(Command::Name("Native form local".into()))
        .await?;
    driver
        .send(Command::Group("Native form choices".into()))
        .await?;
    driver
        .send(Command::Directory(directory.to_string_lossy().into_owned()))
        .await?;
    driver.send(Command::Save).await?;
    sessions.wait().await.map_err(io::Error::other)?;
    let key = sessions.status().completed.unwrap().change.unwrap().key;
    let original = workspace
        .terminals()
        .into_iter()
        .find(|t| t.source_key() == key)
        .unwrap();
    wait_running(&original).await?;
    let screen = original.screen().unwrap();
    let generation = original.generation();
    driver.send(Command::Read).await?;
    let menu = driver.send(Command::Menu(key.clone())).await?;
    assert_eq!(menu.menu_focus, 0);
    for expected in [1, 2, 6, 4, 3, 7, 5, 0] {
        assert_eq!(
            driver.send(Command::MenuNext(false)).await?.menu_focus,
            expected
        );
    }
    for expected in [5, 7, 3, 4, 6, 2, 1, 0] {
        assert_eq!(
            driver.send(Command::MenuNext(true)).await?.menu_focus,
            expected
        );
    }
    driver.send(Command::MenuAction(0)).await?;
    let count = workspace
        .terminals()
        .iter()
        .filter(|t| t.source_key() == key)
        .count();
    assert_eq!(count, 2);
    assert!(Arc::ptr_eq(&screen, &original.screen().unwrap()));
    assert_eq!(generation, original.generation());
    driver.send(Command::Menu(key.clone())).await?;
    driver.send(Command::MenuAction(6)).await?;
    fixture.received(1).await?;
    let copied = fixture.requests.lock().unwrap()[0].clone();
    let Request::CopyText(text) = copied else {
        panic!("expected clipboard request")
    };
    assert_eq!(
        text,
        format!("Native form local CMD · {}", directory.to_string_lossy())
    );
    fixture.release(Err(AppError::Internal(
        "fixture clipboard unavailable".into(),
    )));
    effects.wait().await;
    assert!(driver
        .send(Command::Read)
        .await?
        .status
        .contains("clipboard unavailable"));
    driver.send(Command::Menu(key.clone())).await?;
    driver.send(Command::MenuAction(6)).await?;
    fixture.received(2).await?;
    fixture.release(Ok(Outcome::Copied));
    effects.wait().await;
    assert!(driver
        .send(Command::Read)
        .await?
        .status
        .contains(if english { "copied" } else { "已复制" }));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        driver
            .send(Command::Read)
            .await?
            .status
            .contains(if english { "copied" } else { "已复制" }),
        "copy notice was overwritten by a subsequent terminal frame"
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while driver
            .send(Command::Read)
            .await?
            .status
            .contains(if english { "copied" } else { "已复制" })
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, io::Error>(())
    })
    .await
    .map_err(io::Error::other)??;
    driver.send(Command::Menu(key.clone())).await?;
    driver.send(Command::MenuAction(7)).await?;
    sessions.wait().await.map_err(io::Error::other)?;
    driver.send(Command::Read).await?;
    driver.send(Command::Menu(key.clone())).await?;
    let edit = driver.send(Command::MenuAction(4)).await?;
    assert_eq!(edit.group, "Native form choices");
    let popup = driver.send(Command::ShowGroups).await?;
    assert!(popup.group_open);
    let selected = popup
        .choices
        .iter()
        .position(|s| s == "Native form choices")
        .unwrap();
    assert_eq!(popup.choices[0], "");
    let ime = driver
        .send(Command::GroupKey("Escape", false, true))
        .await?;
    assert!(ime.open && ime.group_open);
    let repeat = driver
        .send(Command::GroupKey("Escape", true, false))
        .await?;
    assert!(repeat.group_open);
    let closed = driver
        .send(Command::GroupKey("Escape", false, false))
        .await?;
    assert!(closed.open && !closed.group_open);
    driver.send(Command::ShowGroups).await?;
    driver
        .send(Command::GroupKey("ArrowDown", false, false))
        .await?;
    let repeated = driver.send(Command::GroupKey("Enter", true, false)).await?;
    assert!(repeated.group_open);
    driver
        .send(Command::GroupKey("Enter", false, false))
        .await?;
    assert!(!driver.send(Command::Read).await?.group_open);
    driver.send(Command::ShowGroups).await?;
    let chosen = driver.send(Command::Choose(selected as i32)).await?;
    assert_eq!(chosen.group, "Native form choices");
    assert!(!chosen.group_open);
    assert_eq!(chosen.focus, 4);
    driver.send(Command::ShowGroups).await?;
    assert!(driver.send(Command::Choose(-1)).await?.group_open);
    driver.send(Command::Choose(0)).await?;
    assert_eq!(driver.send(Command::Read).await?.group, "");
    let long = driver.send(Command::ManyGroups).await?;
    assert!(long.group_open && long.group_scroll < 0.);
    driver
        .send(Command::GroupKey("Escape", false, false))
        .await?;
    driver.send(Command::Group("新建自定义分组".into())).await?;
    let original_path = directory.to_string_lossy().into_owned();
    let busy = driver.send(Command::Browse).await?;
    assert!(busy.busy);
    fixture.received(3).await?;
    assert!(driver.send(Command::Cancel).await?.open);
    assert!(driver.send(Command::Save).await?.busy);
    assert_eq!(
        workspace
            .terminals()
            .iter()
            .filter(|t| t.source_key() == key)
            .count(),
        2
    );
    {
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(
            matches!(&requests[2],Request::Directory{owner,initial,english:e} if *owner!=0 && initial==&original_path && *e==english)
        );
    }
    fixture.release(Ok(Outcome::Directory(None)));
    effects.wait().await;
    let cancelled = driver.send(Command::Read).await?;
    assert!(!cancelled.busy);
    assert_eq!(cancelled.directory, original_path);
    assert_eq!(cancelled.focus, 14);
    driver.send(Command::Browse).await?;
    fixture.received(4).await?;
    fixture.release(Err(AppError::Internal("fixture directory denied".into())));
    effects.wait().await;
    let failed = driver.send(Command::Read).await?;
    assert_eq!(failed.directory, original_path);
    assert!(failed.error.contains("directory denied"));
    assert_eq!(failed.focus, 14);
    let selected_path = directory.join("选择 中文 directory");
    std::fs::create_dir(&selected_path)?;
    driver.send(Command::Browse).await?;
    fixture.received(5).await?;
    fixture.release(Ok(Outcome::Directory(Some(
        selected_path.to_string_lossy().into_owned(),
    ))));
    effects.wait().await;
    let success = driver.send(Command::Read).await?;
    assert_eq!(success.directory, selected_path.to_string_lossy());
    assert!(success.error.is_empty());
    driver.send(Command::Save).await?;
    sessions.wait().await.map_err(io::Error::other)?;
    assert!(!driver.send(Command::Read).await?.open);
    let found = sessions
        .status()
        .groups
        .iter()
        .flat_map(|g| g.sessions.iter())
        .find_map(|p| match p {
            fstty_core::models::WorkspaceSession::Local(p) if format!("local:{}", p.id) == key => {
                Some(p.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(found.group, "新建自定义分组");
    assert_eq!(found.starting_directory, selected_path.to_string_lossy());
    assert!(Arc::ptr_eq(&screen, &original.screen().unwrap()));
    assert_eq!(generation, original.generation());
    driver.send(Command::New).await?;
    driver.send(Command::Kind(1)).await?;
    driver
        .send(Command::Directory("retain old draft".into()))
        .await?;
    driver.send(Command::Browse).await?;
    fixture.received(6).await?;
    assert!(effects.status().busy);
    Ok(())
}
struct ReleaseFixture;
impl Drop for ReleaseFixture {
    fn drop(&mut self) {
        fixture().release(Err(AppError::Internal("fixture finished".into())));
    }
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: shortcuts::Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let _release = ReleaseFixture;
    let directory = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|p| p[0] == "--data-dir")
        .map(|p| PathBuf::from(&p[1]))
        .ok_or("isolated directory required")?
        .canonicalize()?;
    let terminal = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(wait_running(&terminal))?;
    let (probe, driver) = Probe::new();
    let done = probe.done.clone();
    let app = workspace.clone();
    let sessions = choices.sessions.clone();
    let effects = choices.desktop.clone();
    let english = host.settings()?.language == fstty_core::models::Language::EnUs;
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(driver, sessions, effects, app, directory, english).await
    });
    let result = show_window(
        workspace.clone(),
        choices.clone(),
        appearance.clone(),
        shortcuts.clone(),
        WindowChecks {
            duration: Some(Duration::from_secs(90)),
            form: Some(probe),
            ..Default::default()
        },
    );
    executor.block_on(task)??;
    result?;
    assert!(choices.desktop.status().busy);
    assert!(executor
        .block_on(async {
            tokio::time::timeout(Duration::from_millis(10), choices.desktop.wait()).await
        })
        .is_err());
    let (probe, driver) = Probe::new();
    let done = probe.done.clone();
    let effects = choices.desktop.clone();
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        assert!(!driver.send(Command::Read).await?.open);
        fixture().release(Ok(Outcome::Directory(Some("LATE OLD WINDOW".into()))));
        effects.wait().await;
        driver.send(Command::New).await?;
        driver.send(Command::Kind(1)).await?;
        let current = driver.send(Command::Read).await?;
        assert_eq!(current.directory, "");
        assert!(current.error.is_empty());
        assert!(!current.busy);
        driver.send(Command::Cancel).await?;
        Ok::<(), io::Error>(())
    });
    let result = show_window(
        workspace.clone(),
        choices,
        appearance,
        shortcuts,
        WindowChecks {
            duration: Some(Duration::from_secs(30)),
            form: Some(probe),
            ..Default::default()
        },
    );
    executor.block_on(task)??;
    result?;
    executor.block_on(async {
        terminal
            .input(TerminalInput::Write(b"echo FSTTY_FORM_RETAINED\r".to_vec()))
            .await?;
        wait_text(&terminal, "FSTTY_FORM_RETAINED").await
    })?;
    println!("form: compiled bilingual editable group popup, default/new group values, keyboard/IME/repeat dismissal, menu focus and default start, injected clipboard failure/retry, picker owner/initial path, cancel/failure/success, busy duplicate guards, saved metadata, view recreation and late-result rejection; english={english}; OS directory dialog and clipboard remain manual acceptance");
    Ok(())
}
