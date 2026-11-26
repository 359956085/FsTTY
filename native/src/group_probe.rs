//! Compiled Slint callbacks + real local Host/storage. No physical input injection.
use crate::{
    appearance, catalogue, local,
    runtime::{TerminalInput, Workspace},
    session_editor, show_window, wait_running, wait_text, LocalShell, NativeHost, NativeWindow,
    WindowChecks,
};
use fstty_core::{
    session_editor::{Action, Controller, Draft, Kind},
    shortcuts,
};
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
    Read,
    Menu(String),
    Action(i32),
    Name(String),
    Submit,
    Cancel,
    Focus(bool),
    Nav(i32),
    Select(String),
    Fold(String),
    Drag(String, String, bool),
    CancelDrag(String, String, bool),
    Filter(String),
    Favorites(bool),
    FreshPress(String),
    ToggleFavorite(String),
    InterruptedDrag(String, String),
    BlurDrag(String, String),
}
struct Snapshot {
    open: bool,
    menu: bool,
    group_menu: bool,
    count: i32,
    focus: i32,
    error: String,
    selected: String,
    keys: Vec<String>,
    allowed: bool,
    drag: String,
    panes: usize,
    english: bool,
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
            Command::Read => {}
            Command::Menu(k) => ui.invoke_list_context(k.into(), -1., -1.),
            Command::Action(a) => ui.invoke_context_action(a),
            Command::Name(n) => ui.set_group_name(n.into()),
            Command::Submit => {
                ui.invoke_group_submit();
                ui.invoke_group_submit();
            }
            Command::Cancel => ui.invoke_group_cancel(),
            Command::Focus(back) => ui.invoke_advance_group_focus(back),
            Command::Nav(d) => ui.invoke_list_navigate(d),
            Command::Select(k) => {
                ui.set_list_selected(k.into());
                ui.invoke_focus_list();
            }
            Command::Fold(k) => ui.invoke_list_toggle(k.into(), true),
            Command::Filter(q) => {
                ui.set_list_query(q.clone().into());
                ui.invoke_list_query_change(q.into());
            }
            Command::Favorites(f) => ui.invoke_list_filter_change(f),
            Command::ToggleFavorite(k) => ui.invoke_list_toggle(k.into(), false),
            Command::InterruptedDrag(ref source, ref target)
            | Command::BlurDrag(ref source, ref target) => {
                let (sy, sh) = list.row_geometry(ui, source).expect("source");
                let (ty, th) = list.row_geometry(ui, target).expect("target");
                let x = ui.get_list_view_x() + 30.;
                let y = ty + th * 0.2;
                ui.invoke_list_drag_event(0, source.clone().into(), x, sy + sh / 2.);
                ui.invoke_list_drag_event(1, source.clone().into(), x, y);
                if matches!(command, Command::BlurDrag(..)) {
                    list.reset_keys();
                } else {
                    ui.set_list_query("Native".into());
                    ui.invoke_list_query_change("Native".into());
                }
                ui.invoke_list_drag_event(2, source.clone().into(), x, y);
            }
            Command::FreshPress(k) => {
                ui.invoke_list_drag_event(0, k.clone().into(), 40., 160.);
                ui.invoke_list_drag_event(2, k.into(), 40., 160.);
            }
            Command::Drag(ref source, ref target, after)
            | Command::CancelDrag(ref source, ref target, after) => {
                let cancel = matches!(command, Command::CancelDrag(..));
                // Both fixture groups are at the top. Use the compiled layout's measured row/viewport coordinates.
                ui.set_list_scroll_y(0.);
                let (sy, sh) = list.row_geometry(ui, source).expect("visible source");
                let (ty, th) = list.row_geometry(ui, target).expect("visible target");
                let x = ui.get_list_view_x() + 30.;
                let y = ty + th * if after { 0.8 } else { 0.2 };
                assert!(
                    x >= ui.get_list_view_x()
                        && x < ui.get_list_view_x() + ui.get_list_view_width()
                );
                assert!(
                    y >= ui.get_list_view_y()
                        && y < ui.get_list_view_y() + ui.get_list_view_height(),
                    "target outside viewport: {y}"
                );
                ui.invoke_list_drag_event(0, source.clone().into(), x, sy + sh / 2.);
                ui.invoke_list_drag_event(1, source.clone().into(), x, y);
                if cancel {
                    assert!(list.key(ui, "Escape", Default::default(), false, false));
                }
                ui.invoke_list_drag_event(2, source.clone().into(), x, y);
            }
        }
        list.sync(ui);
        editor.sync(ui);
        let _ = reply.send(Snapshot {
            open: ui.get_group_open(),
            menu: ui.get_context_open(),
            group_menu: ui.get_context_group(),
            count: ui.get_group_count(),
            focus: ui.get_group_focused(),
            error: ui.get_group_error().to_string(),
            selected: ui.get_list_selected().to_string(),
            keys: ui
                .get_list_rows()
                .iter()
                .map(|r| r.key.to_string())
                .collect(),
            allowed: ui.invoke_list_allow_click(),
            drag: ui.get_list_drag_source().to_string(),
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
async fn apply(s: &Controller, a: Action) -> io::Result<()> {
    s.submit(a).map_err(io::Error::other)?;
    s.wait().await.map_err(io::Error::other)
}
async fn seed(s: &Controller, group: &str, name: &str) -> io::Result<String> {
    let mut d = Draft::new(Kind::Cmd);
    d.name = name.into();
    d.group = group.into();
    apply(s, Action::Save(d)).await?;
    Ok(s.status().completed.unwrap().change.unwrap().key)
}
fn members(s: &Controller, group: &str) -> Vec<String> {
    s.status()
        .groups
        .iter()
        .find(|g| g.name == group)
        .map(|g| {
            g.sessions
                .iter()
                .map(|p| match p {
                    fstty_core::models::WorkspaceSession::Local(p) => format!("local:{}", p.id),
                    fstty_core::models::WorkspaceSession::Ssh(p) => format!("ssh:{}", p.id),
                })
                .collect()
        })
        .unwrap_or_default()
}
struct Blocker(PathBuf);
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
    keys: [String; 3],
    english: bool,
) -> io::Result<()> {
    let [a, b, c] = keys;
    let ga = "group:Native group A".to_string();
    let gb = "group:Native group B".to_string();
    let retained = workspace
        .terminals()
        .into_iter()
        .find(|t| t.source_key() == c)
        .unwrap();
    wait_running(&retained).await?;
    let screen = retained.screen().unwrap();
    let generation = retained.generation();
    let initial_panes = workspace.terminals().len();
    let first = driver.send(Command::Read).await?;
    assert_eq!(first.english, english);
    assert_eq!(first.panes, initial_panes);
    assert_eq!(driver.send(Command::Nav(2)).await?.selected, ga);
    assert_eq!(driver.send(Command::Nav(1)).await?.selected, a);
    assert_eq!(driver.send(Command::Nav(4)).await?.selected, ga);
    driver.send(Command::Nav(4)).await?;
    prefs.wait().await.map_err(io::Error::other)?;
    assert!(!driver.send(Command::Read).await?.keys.contains(&a));
    driver.send(Command::Nav(5)).await?;
    prefs.wait().await.map_err(io::Error::other)?;
    assert!(driver.send(Command::Read).await?.keys.contains(&a));
    let last = driver.send(Command::Nav(3)).await?;
    assert_eq!(last.selected, *last.keys.last().unwrap());
    driver.send(Command::Select(ga.clone())).await?;
    let menu = driver.send(Command::Menu(ga.clone())).await?;
    assert!(menu.menu && menu.group_menu);
    let dialog = driver.send(Command::Action(10)).await?;
    assert!(dialog.open);
    assert_eq!(dialog.focus, 0);
    for expected in [1, 2, 0] {
        assert_eq!(driver.send(Command::Focus(false)).await?.focus, expected);
    }
    driver.send(Command::Name("Native group B".into())).await?;
    driver.send(Command::Submit).await?;
    assert!(sessions.wait().await.is_err());
    let failed = driver.send(Command::Read).await?;
    assert!(failed.open && !failed.error.is_empty());
    assert_eq!(members(&sessions, "Native group A"), [a.clone(), b.clone()]);
    // Actual primary replacement failure must preserve groups and running tabs.
    let path = directory.join("sessions.v2.json.tmp");
    std::fs::create_dir(&path)?;
    let blocker = Blocker(path);
    driver
        .send(Command::Name("Native renamed group".into()))
        .await?;
    driver.send(Command::Submit).await?;
    assert!(sessions.wait().await.is_err());
    assert!(driver.send(Command::Read).await?.open);
    assert_eq!(workspace.terminals().len(), initial_panes);
    drop(blocker);
    driver.send(Command::Cancel).await?;
    driver.send(Command::Fold(ga.clone())).await?;
    prefs.wait().await.map_err(io::Error::other)?;
    driver.send(Command::Read).await?;
    driver.send(Command::Menu(ga.clone())).await?;
    driver.send(Command::Action(10)).await?;
    driver
        .send(Command::Name("Native renamed group".into()))
        .await?;
    driver.send(Command::Submit).await?;
    sessions.wait().await.map_err(io::Error::other)?;
    assert!(!driver.send(Command::Read).await?.open);
    prefs.wait().await.map_err(io::Error::other)?;
    let renamed = "group:Native renamed group".to_string();
    assert!(prefs.status().value.collapsed_groups.contains(&renamed));
    assert!(!prefs.status().value.collapsed_groups.contains(&ga));
    driver.send(Command::Read).await?;
    driver.send(Command::Fold(renamed.clone())).await?;
    prefs.wait().await.map_err(io::Error::other)?;
    driver.send(Command::Read).await?;
    let dropped = driver
        .send(Command::Drag(a.clone(), b.clone(), true))
        .await?;
    assert!(!dropped.allowed && dropped.drag.is_empty());
    sessions.wait().await.map_err(io::Error::other)?;
    driver.send(Command::Read).await?;
    assert_eq!(
        members(&sessions, "Native renamed group"),
        [b.clone(), a.clone()]
    );
    assert!(driver.send(Command::FreshPress(a.clone())).await?.allowed);
    let before = sessions.status().revision;
    let cancelled = driver
        .send(Command::CancelDrag(a.clone(), b.clone(), false))
        .await?;
    assert!(!cancelled.allowed && cancelled.drag.is_empty());
    assert_eq!(sessions.status().revision, before);
    driver.send(Command::FreshPress(a.clone())).await?;
    driver.send(Command::Filter("Native".into())).await?;
    driver
        .send(Command::Drag(a.clone(), b.clone(), false))
        .await?;
    assert_eq!(sessions.status().revision, before);
    driver.send(Command::Filter(String::new())).await?;
    driver
        .send(Command::InterruptedDrag(a.clone(), b.clone()))
        .await?;
    assert_eq!(sessions.status().revision, before);
    driver.send(Command::Filter(String::new())).await?;
    driver.send(Command::BlurDrag(a.clone(), b.clone())).await?;
    assert_eq!(sessions.status().revision, before);
    assert!(!driver.send(Command::Read).await?.allowed);
    for key in [&a, &b] {
        driver.send(Command::ToggleFavorite(key.clone())).await?;
        prefs.wait().await.map_err(io::Error::other)?;
        driver.send(Command::Read).await?;
    }
    driver.send(Command::Favorites(true)).await?;
    driver
        .send(Command::Drag(a.clone(), b.clone(), false))
        .await?;
    assert_eq!(sessions.status().revision, before);
    driver.send(Command::Favorites(false)).await?;
    driver
        .send(Command::Drag(a.clone(), gb.clone(), false))
        .await?;
    sessions.wait().await.map_err(io::Error::other)?;
    driver.send(Command::Read).await?;
    assert_eq!(members(&sessions, "Native group B"), [c.clone(), a.clone()]);
    driver
        .send(Command::Drag(a.clone(), renamed.clone(), false))
        .await?;
    sessions.wait().await.map_err(io::Error::other)?;
    driver.send(Command::Read).await?;
    assert_eq!(
        members(&sessions, "Native renamed group"),
        [b.clone(), a.clone()]
    );
    driver
        .send(Command::Drag(gb.clone(), renamed.clone(), false))
        .await?;
    sessions.wait().await.map_err(io::Error::other)?;
    let order = driver.send(Command::Read).await?;
    assert_eq!(order.keys.first().unwrap(), &gb);
    assert_eq!(workspace.terminals().len(), initial_panes);
    driver.send(Command::Menu(renamed.clone())).await?;
    let confirm = driver.send(Command::Action(11)).await?;
    assert!(confirm.open);
    assert_eq!(confirm.count, 2);
    assert_eq!(confirm.focus, 1);
    // Change membership after the confirmation snapshot, then reject this outdated deletion.
    let extra = seed(&sessions, "Native renamed group", "Native late member").await?;
    driver.send(Command::Read).await?;
    driver.send(Command::Submit).await?;
    assert!(sessions.wait().await.is_err());
    let drift = driver.send(Command::Read).await?;
    assert!(drift.open && !drift.error.is_empty());
    assert_eq!(members(&sessions, "Native renamed group").len(), 3);
    driver.send(Command::Cancel).await?;
    driver.send(Command::Menu(renamed.clone())).await?;
    let reopen = driver.send(Command::Action(11)).await?;
    assert_eq!(reopen.count, 3);
    driver.send(Command::Submit).await?;
    sessions.wait().await.map_err(io::Error::other)?;
    let deleted = driver.send(Command::Read).await?;
    assert!(!deleted.open && !deleted.keys.contains(&renamed));
    assert!(
        deleted.keys.contains(&deleted.selected),
        "deleted group must restore focus to a visible row"
    );
    assert!(members(&sessions, "Native renamed group").is_empty());
    assert_eq!(
        members(&sessions, "Native group B").as_slice(),
        std::slice::from_ref(&c)
    );
    for key in [&a, &b, &extra] {
        assert!(!workspace.terminals().iter().any(|t| t.source_key() == key));
    }
    assert_eq!(retained.snapshot().phase, crate::runtime::Phase::Running);
    assert!(Arc::ptr_eq(&screen, &retained.screen().unwrap()));
    assert_eq!(generation, retained.generation());
    retained
        .input(TerminalInput::Write(
            b"echo FSTTY_GROUP_RETAINED\r".to_vec(),
        ))
        .await?;
    wait_text(&retained, "FSTTY_GROUP_RETAINED").await?;
    assert!(!driver.send(Command::Menu("quick:group".into())).await?.menu);
    assert!(
        !driver
            .send(Command::Menu("group:未分组".into()))
            .await?
            .menu
    );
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
    let directory = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|p| p[0] == "--data-dir")
        .map(|p| PathBuf::from(&p[1]))
        .ok_or("isolated data required")?
        .canonicalize()?;
    let terminal = workspace.start(local(LocalShell::Cmd, false))?;
    executor.block_on(wait_running(&terminal))?;
    let sessions = choices.sessions.clone();
    let keys = executor.block_on(async {
        let a = seed(&sessions, "Native group A", "Native A1").await?;
        let b = seed(&sessions, "Native group A", "Native A2").await?;
        let c = seed(&sessions, "Native group B", "Native B1").await?;
        apply(
            &sessions,
            Action::ReorderGroup {
                group: "Native group B".into(),
                index: 0,
            },
        )
        .await?;
        apply(
            &sessions,
            Action::ReorderGroup {
                group: "Native group A".into(),
                index: 0,
            },
        )
        .await?;
        Ok::<_, io::Error>([a, b, c])
    })?;
    let (probe, driver) = Probe::new();
    let done = probe.done.clone();
    let app = workspace.clone();
    let prefs = choices.prefs.clone();
    let english = host.settings()?.language == fstty_core::models::Language::EnUs;
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(driver, app, sessions, prefs, directory, keys, english).await
    });
    let window = show_window(
        workspace.clone(),
        choices,
        appearance,
        shortcuts,
        WindowChecks {
            duration: Some(Duration::from_secs(90)),
            groups: Some(probe),
            ..Default::default()
        },
    );
    let result = executor.block_on(task)?;
    window?;
    result?;
    println!("groups: compiled bilingual callbacks, measured drag coordinates, keyboard navigation, fold-preserving rename, conflict/atomic failure, reorder/cancel/filter guards, confirmation membership drift, group close and unrelated live screen retained; english={english}");
    Ok(())
}
