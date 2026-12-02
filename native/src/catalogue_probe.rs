//! Compiled Slint callback/message-loop acceptance, not OS mouse/keyboard injection.
use crate::{
    appearance, catalogue,
    runtime::{TerminalHandle, TerminalInput, Workspace},
    show_window, wait_running, wait_text, NativeHost, NativeWindow, TabView, WindowChecks,
};
use fstty_core::{catalogue::preferences::FILE_NAME, font_input::Modifiers, shortcuts::Controller};
use slint::Model;
use std::{
    cell::RefCell,
    io,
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
#[derive(Clone)]
struct Driver(mpsc::SyncSender<Request>);
struct Finish(Arc<AtomicBool>);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
enum Command {
    SearchFocus,
    Select(&'static str),
    Activate(&'static str),
    Key(&'static str, Modifiers, bool, bool),
    Query(&'static str),
    Filter(bool),
    Toggle(&'static str, bool),
    ResetKeys,
    Read,
}
struct Snapshot {
    tabs: Vec<uuid::Uuid>,
    keys: Vec<String>,
    names: Vec<String>,
    kinds: Vec<crate::TerminalKind>,
    english: bool,
    focused: bool,
    error: String,
    controls_focused: bool,
    terminal_focused: bool,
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
    pub fn tick(&self, ui: &NativeWindow, list: &catalogue::Ui, tabs: &Rc<RefCell<Vec<TabView>>>) {
        let Ok((command, reply)) = self.requests.lock().unwrap().try_recv() else {
            return;
        };
        match command {
            Command::SearchFocus => ui.invoke_focus_list_search(),
            Command::Select(key) => {
                ui.set_list_selected(key.into());
                ui.invoke_focus_list();
            }
            Command::Activate(key) => ui.invoke_list_activate(key.into()),
            Command::Key(code, m, repeat, ime) => {
                list.key(ui, code, m, repeat, ime);
            }
            Command::Query(query) => {
                ui.set_list_query(query.into());
                ui.invoke_list_query_change(query.into());
            }
            Command::Filter(favorites) => {
                ui.set_list_favorites(favorites);
                ui.invoke_list_filter_change(favorites);
            }
            Command::Toggle(key, group) => ui.invoke_list_toggle(key.into(), group),
            Command::ResetKeys => list.reset_keys(),
            Command::Read => {}
        }
        list.sync(ui);
        let rows = ui.get_list_rows();
        let _ = reply.send(Snapshot {
            tabs: tabs.borrow().iter().map(|t| t.terminal.id()).collect(),
            keys: rows.iter().map(|r| r.key.to_string()).collect(),
            names: rows.iter().map(|r| r.name.to_string()).collect(),
            kinds: rows.iter().map(|r| r.kind).collect(),
            english: ui.get_settings_english(),
            focused: ui.get_list_row_focused(),
            error: ui.get_list_error().to_string(),
            controls_focused: ui.get_workspace_controls_focused(),
            terminal_focused: tabs
                .borrow()
                .get(ui.get_active_tab() as usize)
                .and_then(|t| t.binding.as_ref())
                .is_some_and(|v| v.borrow().is_focused()),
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
    workspace: Workspace,
    prefs: fstty_core::committed::Controller<fstty_core::catalogue::preferences::Preferences>,
    directory: std::path::PathBuf,
) -> io::Result<()> {
    let labels = driver.send(Command::Read).await?;
    assert_eq!(
        labels.names[0],
        if labels.english {
            "Quick start"
        } else {
            "快速启动"
        }
    );
    assert_eq!(
        labels.names[4],
        if labels.english {
            "Administrator CMD"
        } else {
            "管理员 CMD"
        }
    );
    for (key, expected) in [
        ("quick:cmd", crate::TerminalKind::Cmd),
        ("quick:powershell", crate::TerminalKind::Powershell),
        ("quick:git-bash", crate::TerminalKind::GitBash),
        ("quick:admin-cmd", crate::TerminalKind::Cmd),
    ] {
        let index = labels
            .keys
            .iter()
            .position(|k| k == key)
            .expect("missing quick target");
        assert_eq!(labels.kinds[index], expected);
    }
    let m = Modifiers::default();
    let selected = driver.send(Command::Select("quick:cmd")).await?;
    assert!(selected.focused);
    assert!(selected.tabs.is_empty());
    let first = driver.send(Command::Key("Enter", m, false, false)).await?;
    assert_eq!(first.tabs.len(), 1);
    let terminal = workspace
        .terminals()
        .into_iter()
        .find(|t| t.id() == first.tabs[0])
        .unwrap();
    let search = driver.send(Command::SearchFocus).await?;
    assert!(search.controls_focused);
    assert!(!search.terminal_focused);
    wait_running(&terminal).await?;
    assert!(!driver.send(Command::Read).await?.terminal_focused);
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    assert_eq!(
        driver
            .send(Command::Key("Enter", m, true, false))
            .await?
            .tabs,
        first.tabs
    );
    driver.send(Command::Select("quick:powershell")).await?;
    assert_eq!(
        driver
            .send(Command::Key("Space", m, false, true))
            .await?
            .tabs,
        first.tabs
    );
    assert_eq!(
        driver
            .send(Command::Key(
                "Enter",
                Modifiers { ctrl: true, ..m },
                false,
                false
            ))
            .await?
            .tabs,
        first.tabs
    );
    let ps = driver
        .send(Command::Key(
            "Space",
            Modifiers { shift: true, ..m },
            false,
            false,
        ))
        .await?;
    assert_eq!(ps.tabs.len(), 2);
    assert_eq!(
        driver
            .send(Command::Key("Space", m, true, false))
            .await?
            .tabs,
        ps.tabs
    );
    driver.send(Command::ResetKeys).await?;
    let second = driver.send(Command::Activate("quick:cmd")).await?;
    assert_eq!(second.tabs.len(), 3);
    assert_ne!(second.tabs[0], second.tabs[2]);
    driver.send(Command::Toggle("quick:cmd", false)).await?;
    prefs.wait().await.map_err(io::Error::other)?;
    let filtered = driver.send(Command::Filter(true)).await?;
    assert_eq!(filtered.keys, ["quick:group", "quick:cmd"]);
    assert_eq!(filtered.tabs, second.tabs);
    let hidden = driver.send(Command::Activate("quick:powershell")).await?;
    assert_eq!(hidden.tabs, second.tabs);
    driver.send(Command::Query("git")).await?;
    assert!(driver.send(Command::Read).await?.keys.is_empty());
    driver.send(Command::Filter(false)).await?;
    assert_eq!(
        driver.send(Command::Read).await?.keys,
        ["quick:group", "quick:git-bash"]
    );
    let git = driver.send(Command::Activate("quick:git-bash")).await?;
    assert_eq!(git.tabs.len(), 4);
    driver.send(Command::Query("")).await?;
    driver.send(Command::Toggle("quick:group", true)).await?;
    prefs.wait().await.map_err(io::Error::other)?;
    let collapsed = driver.send(Command::Read).await?;
    assert_eq!(collapsed.keys, ["quick:group"]);
    assert_eq!(
        driver.send(Command::Activate("quick:cmd")).await?.tabs,
        git.tabs
    );
    driver.send(Command::Toggle("quick:group", true)).await?;
    prefs.wait().await.map_err(io::Error::other)?;
    let expanded = driver.send(Command::Read).await?;
    assert!(expanded.keys.iter().any(|k| k == "quick:powershell"));
    let primary = directory.join(FILE_NAME);
    let original = std::fs::read(&primary)?;
    // A corrupted current primary must not be overwritten from an in-memory preference snapshot.
    std::fs::write(&primary, b"{")?;
    driver
        .send(Command::Toggle("quick:powershell", false))
        .await?;
    assert!(prefs.wait().await.is_err());
    assert!(!driver.send(Command::Read).await?.error.is_empty());
    assert_eq!(prefs.status().value.favorites, ["quick:cmd"]);
    assert_eq!(std::fs::read(&primary)?, b"{");
    std::fs::write(&primary, original)?;
    driver
        .send(Command::Toggle("quick:powershell", false))
        .await?;
    prefs.wait().await.map_err(io::Error::other)?;
    assert!(driver.send(Command::Read).await?.error.is_empty());
    assert_eq!(
        fstty_core::catalogue::preferences::load(&directory).map_err(io::Error::other)?,
        prefs.status().value
    );
    for current in workspace.terminals() {
        check_output(&current).await?;
    }
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(generation, terminal.generation());
    Ok(())
}
async fn check_output(terminal: &TerminalHandle) -> io::Result<()> {
    wait_running(terminal).await?;
    terminal
        .input(TerminalInput::Write(b"echo FSTTY_LIST_RETAINED\r".to_vec()))
        .await?;
    wait_text(terminal, "FSTTY_LIST_RETAINED").await
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    workspace: &Workspace,
    choices: Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let directory = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .find(|p| p[0] == "--data-dir")
        .map(|p| std::path::PathBuf::from(&p[1]))
        .ok_or("missing isolated data directory")?;
    let (probe, driver) = Probe::new();
    let done = probe.done.clone();
    let runtime = workspace.clone();
    let prefs = choices.prefs.clone();
    let task = executor.spawn(async move {
        let _finish = Finish(done);
        scenario(driver, runtime, prefs, directory).await
    });
    let window = show_window(
        workspace.clone(),
        choices,
        appearance,
        shortcuts,
        WindowChecks {
            duration: Some(Duration::from_secs(90)),
            catalogue: Some(probe),
            ..Default::default()
        },
    );
    let result = executor.block_on(task)?;
    window?;
    result?;
    assert_eq!(
        host.workspace_preferences()?.favorites,
        ["quick:cmd", "quick:powershell"]
    );
    println!("list callbacks: selection opens no tab; Enter/Space, repeats, IME, independent activation, filter intersection, collapsed/hidden target rejection, actual preference failure/retry, CMD/PowerShell/Git Bash output and original session retained");
    Ok(())
}
