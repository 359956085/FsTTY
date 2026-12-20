//! Compiled native file navigation; remote I/O controlled, OSC runs through the real SDK.
//! A separate real CMD keeps producing output. Never connects to a saved SSH target.
mod delete;
mod drag;
mod edit;
mod large;
#[cfg(feature = "sdk-next")]
mod lightweight;
#[cfg(feature = "sdk-next")]
mod local_drop;
mod move_entry;
use crate::{
    appearance, catalogue, files, local,
    runtime::{Host, Open, Opened, RemoteMetadata, TerminalHandle, TerminalInput, Workspace},
    LocalShell, NativeHost, NativeWindow, WindowChecks,
};
use fstty_core::{
    remote_browser::{self, Directory, Target},
    TerminalOutputSender,
};
use slint::{ComponentHandle, Model};
use slint_term_core::TerminalSize;
use std::{
    collections::HashMap,
    io,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;
struct Fixture {
    host: NativeHost,
    mutations: edit::State,
    outputs: Mutex<HashMap<String, TerminalOutputSender>>,
    queries: Mutex<Vec<(Target, String)>>,
    writes: Mutex<Vec<Vec<u8>>>,
    release: watch::Sender<bool>,
    entered: AtomicBool,
}
impl Fixture {
    fn remote(id: &str) -> bool {
        id.starts_with("navigation-fixture:")
    }
    async fn directory(&self, t: &TerminalHandle, path: &str) -> io::Result<()> {
        let sender = self
            .outputs
            .lock()
            .unwrap()
            .get(&t.id().to_string())
            .cloned()
            .ok_or_else(|| io::Error::other("fixture stream absent"))?;
        sender
            .data(format!("\x1b]7;file://localhost{path}\x07").as_bytes())
            .await
            .map_err(io::Error::other)?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while t.snapshot().directory.as_deref() != Some(path) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(io::Error::other)
    }
    fn queries(&self) -> Vec<(Target, String)> {
        self.queries.lock().unwrap().clone()
    }
}
#[slint_term_transport::async_trait]
impl Host for Fixture {
    async fn open(
        &self,
        target: Open,
        id: Uuid,
        output: TerminalOutputSender,
    ) -> io::Result<Opened> {
        if let Open::Ssh(name) = target {
            self.outputs.lock().unwrap().insert(id.to_string(), output);
            Ok(Opened {
                remote: Some(RemoteMetadata {
                    home_path: format!("/home/{name}"),
                    shell_name: None,
                }),
                connection: format!("navigation-fixture:{id}"),
                title: name,
                local_token: None,
                local: false,
            })
        } else {
            Host::open(&self.host, target, id, output).await
        }
    }
    async fn write(&self, id: &str, bytes: Vec<u8>) -> io::Result<()> {
        if Self::remote(id) {
            self.writes.lock().unwrap().push(bytes);
            Ok(())
        } else {
            Host::write(&self.host, id, bytes).await
        }
    }
    async fn resize(&self, id: &str, size: TerminalSize) -> io::Result<()> {
        if Self::remote(id) {
            Ok(())
        } else {
            Host::resize(&self.host, id, size).await
        }
    }
    async fn close(&self, id: &str) -> io::Result<()> {
        if let Some(key) = id.strip_prefix("navigation-fixture:") {
            self.outputs.lock().unwrap().remove(key);
            Ok(())
        } else {
            Host::close(&self.host, id).await
        }
    }
    async fn shutdown(&self) {
        Host::shutdown(&self.host).await;
    }
    async fn record_command(&self, c: String) -> io::Result<()> {
        Host::record_command(&self.host, c).await
    }
    fn report_terminal_error(&self, id: Uuid, message: &str) {
        Host::report_terminal_error(&self.host, id, message);
    }
}
impl remote_browser::Store for Fixture {
    fn list(&self, target: Target, path: String) -> remote_browser::DirectoryFuture<'_> {
        Box::pin(async move {
            self.queries.lock().unwrap().push((target, path.clone()));
            if path == "/paused" {
                self.entered.store(true, Ordering::Release);
                let mut rx = self.release.subscribe();
                while !*rx.borrow_and_update() {
                    rx.changed()
                        .await
                        .map_err(|e| fstty_core::models::AppError::Internal(e.to_string()))?;
                }
            }
            if path == "/missing" {
                return Err(fstty_core::models::AppError::Internal(
                    "fixture access denied".into(),
                ));
            }
            let entries = if path == large::PATH {
                large::entries()
            } else {
                self.mutations.entries(&path)
            };
            Ok(Directory { path, entries })
        })
    }
}
enum Command {
    #[cfg(feature = "sdk-next")]
    Local(local_drop::Event),
    Activate,
    DragFocus(bool),
    Pointer(f32, f32, i32),
    Scroll(f32),
    SelectAll,
    Select(&'static str, bool),
    Read,
    EditOpen(bool),
    MoveMenu(&'static str),
    MoveOpen(&'static str),
    MoveAction(String),
    DeleteMenu,
    DeleteOpen,
    DeleteAction(String),
    EditFocus(i32),
    EditSubmit,
    InlineEnter,
    EditCancel,
    EditText(&'static str),
    EditReplace(&'static str),
    EditSaveClick,
    HostKey(&'static str, bool, bool),
    ModifiedKey(&'static str, fstty_core::font_input::Modifiers),
    MenuOnly,
    MenuAction(String),
    Draft,
    Blur,
    Tab(Uuid),
    Toggle,
    Navigate(&'static str),
    Crumb(String, String),
    Press,
    Release,
    Focus,
    Key(bool),
    Theme(i32),
    Resize,
    Capture(&'static str),
}
#[derive(Debug)]
struct View {
    #[cfg(feature = "sdk-next")]
    local: local_drop::Snapshot,
    open: bool,
    busy: bool,
    path: String,
    directory: String,
    error: String,
    crumbs: Vec<(String, String)>,
    x: f32,
    y: f32,
    focused: bool,
    window_focus: drag::WindowFocus,
    list_right: f32,
    drag_held: bool,
    drag_active: bool,
    drag_target: String,
    drag_feedback: String,
    file_hint: String,
    points: Vec<(String, f32, f32)>,
    rendered_rows: i32,
    active_row: i32,
    outside: (f32, f32),
    bounds: (f32, f32, f32, f32),
    edit_open: bool,
    inline: bool,
    move_mode: bool,
    move_token: String,
    delete_mode: bool,
    delete_stopping: bool,
    delete_remaining: i32,
    delete_rows: Vec<String>,
    edit_focus: i32,
    delete_token: String,
    edit_busy: bool,
    edit_can_save: bool,
    edit_invalid: bool,
    edit_text: String,
    edit_error: String,
    save_x: f32,
    save_y: f32,
    edit_focused: bool,
    menu_token: String,
    selected: Vec<String>,
}
type Message = (Command, oneshot::Sender<View>);
#[derive(Clone)]
pub struct Probe {
    drag_focus: Option<Rc<std::cell::Cell<bool>>>,
    rx: Arc<Mutex<mpsc::Receiver<Message>>>,
    done: Arc<AtomicBool>,
}
impl Probe {
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    pub fn tick(&self, ui: &NativeWindow, key: &crate::KeyHandler) {
        let Ok((command, reply)) = self.rx.lock().unwrap().try_recv() else {
            return;
        };
        match command {
            #[cfg(feature = "sdk-next")]
            Command::Local(event) => event.send(ui),
            Command::Read => {}
            Command::Activate => {
                use slint::winit_030::WinitWindowAccessor;
                if drag::WindowFocus::read(ui) == drag::WindowFocus::Unfocused {
                    ui.window().with_winit_window(|w| w.focus_window());
                }
            }
            Command::DragFocus(focused) => {
                self.drag_focus
                    .as_ref()
                    .expect("controlled drag only")
                    .set(focused);
                if !focused {
                    ui.invoke_files_drag_cancel();
                }
            }
            Command::Select(path, ctrl) => {
                ui.invoke_files_select(path.into(), ui.get_files_token(), ctrl, false)
            }
            Command::Scroll(y) => ui.set_files_scroll_y(y),
            Command::SelectAll => {
                key(
                    ui,
                    "KeyA",
                    fstty_core::font_input::Modifiers {
                        ctrl: true,
                        ..Default::default()
                    },
                    false,
                    false,
                );
            }
            Command::Pointer(x, y, phase) => {
                use slint::platform::{PointerEventButton, WindowEvent};
                let position = slint::LogicalPosition::new(x, y);
                ui.window()
                    .dispatch_event(WindowEvent::PointerMoved { position });
                if phase == 1 {
                    ui.window().dispatch_event(WindowEvent::PointerPressed {
                        position,
                        button: PointerEventButton::Left,
                    });
                }
                if phase == 2 {
                    ui.window().dispatch_event(WindowEvent::PointerReleased {
                        position,
                        button: PointerEventButton::Left,
                    });
                }
            }
            Command::MoveMenu(path) => move_entry::menu(ui, path),
            Command::MoveOpen(path) => {
                move_entry::menu(ui, path);
                let item = ui
                    .get_file_menu_items()
                    .iter()
                    .find(|i| i.action == 14)
                    .expect("move action");
                assert!(item.enabled);
                ui.invoke_file_menu_action(14, item.token);
            }
            Command::MoveAction(token) => ui.invoke_file_menu_action(14, token.into()),
            Command::DeleteMenu => delete::menu(ui),
            Command::DeleteOpen => {
                delete::menu(ui);
                let item = ui
                    .get_file_menu_items()
                    .iter()
                    .find(|i| i.action == 13)
                    .expect("delete action");
                assert!(item.enabled);
                ui.invoke_file_menu_action(13, item.token);
            }
            Command::DeleteAction(token) => ui.invoke_file_menu_action(13, token.into()),
            Command::EditFocus(i) => ui.invoke_focus_file_edit(i),
            Command::EditOpen(rename) => {
                let path = if rename {
                    ui.get_files_rows()
                        .iter()
                        .find(|r| !r.directory)
                        .expect("rename fixture row")
                        .path
                } else {
                    "".into()
                };
                ui.invoke_files_context(
                    path,
                    ui.get_files_token(),
                    ui.get_files_panel_x() + 20.,
                    170.,
                );
                let id = if rename { 12 } else { 11 };
                let item = ui
                    .get_file_menu_items()
                    .iter()
                    .find(|i| i.action == id)
                    .expect("edit menu action");
                assert!(item.enabled);
                ui.invoke_file_menu_action(id, item.token);
            }
            Command::MenuOnly => ui.invoke_files_context(
                "".into(),
                ui.get_files_token(),
                ui.get_files_panel_x() + 20.,
                170.,
            ),
            Command::MenuAction(token) => ui.invoke_file_menu_action(11, token.into()),
            Command::EditSubmit => ui.invoke_file_edit_submit(),
            Command::InlineEnter => {
                use slint::platform::{Key, WindowEvent};
                ui.window().dispatch_event(WindowEvent::KeyPressed {
                    text: Key::Return.into(),
                });
                ui.window().dispatch_event(WindowEvent::KeyReleased {
                    text: Key::Return.into(),
                });
            }
            Command::EditCancel => ui.invoke_file_edit_cancel(),
            Command::EditText(text) => {
                use slint::platform::WindowEvent;
                ui.window()
                    .dispatch_event(WindowEvent::KeyPressed { text: text.into() });
                ui.window()
                    .dispatch_event(WindowEvent::KeyReleased { text: text.into() });
            }
            Command::EditReplace(text) => {
                ui.set_file_edit_text(text.into());
                ui.invoke_file_edit_change(text.into());
            }
            Command::ModifiedKey(code, modifiers) => {
                assert!(key(ui, code, modifiers, false, false), "unhandled {code}");
            }
            Command::HostKey(code, repeat, composing) => {
                key(
                    ui,
                    code,
                    fstty_core::font_input::Modifiers::default(),
                    repeat,
                    composing,
                );
            }
            Command::EditSaveClick => {
                use slint::platform::{PointerEventButton, WindowEvent};
                let position = slint::LogicalPosition::new(
                    ui.get_file_edit_save_x(),
                    ui.get_file_edit_save_y(),
                );
                let button = PointerEventButton::Left;
                ui.window()
                    .dispatch_event(WindowEvent::PointerMoved { position });
                ui.window()
                    .dispatch_event(WindowEvent::PointerPressed { position, button });
                ui.window()
                    .dispatch_event(WindowEvent::PointerReleased { position, button });
            }

            Command::Draft => {
                ui.invoke_focus_files_path();
                ui.set_files_path("/unfinished draft".into());
            }
            Command::Blur => ui.invoke_focus_files_list(),
            Command::Tab(id) => ui.invoke_select_tab(id.to_string().into()),
            Command::Toggle => ui.invoke_files_toggle(),
            Command::Navigate(path) => ui.invoke_files_navigate(path.into()),
            Command::Crumb(path, token) => ui.invoke_files_breadcrumb(path.into(), token.into()),
            Command::Focus => ui.invoke_focus_files_breadcrumb(),
            Command::Theme(i) => ui.invoke_theme_change(i),
            Command::Resize => ui.window().set_size(slint::LogicalSize::new(960., 640.)),
            Command::Capture(name) => assert!(crate::workspace_probe::capture(ui, name)),
            Command::Key(down) => {
                let text = slint::platform::Key::Return.into();
                ui.window().dispatch_event(if down {
                    slint::platform::WindowEvent::KeyPressed { text }
                } else {
                    slint::platform::WindowEvent::KeyReleased { text }
                });
            }
            Command::Press | Command::Release => {
                ui.invoke_observe_files_breadcrumbs();
                let position = slint::LogicalPosition::new(
                    ui.get_files_breadcrumb_x(),
                    ui.get_files_breadcrumb_y(),
                );
                ui.window()
                    .dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
                let button = slint::platform::PointerEventButton::Left;
                ui.window()
                    .dispatch_event(if matches!(command, Command::Press) {
                        slint::platform::WindowEvent::PointerPressed { position, button }
                    } else {
                        slint::platform::WindowEvent::PointerReleased { position, button }
                    });
            }
        }
        ui.invoke_observe_files_breadcrumbs();
        let _ = reply.send(View {
            #[cfg(feature = "sdk-next")]
            local: local_drop::Snapshot::read(ui),
            window_focus: drag::WindowFocus::read(ui),
            list_right: ui.get_files_view_right(),
            bounds: (
                ui.get_files_view_x(),
                ui.get_files_view_y(),
                ui.get_files_view_width(),
                ui.get_files_view_height(),
            ),
            drag_held: ui.get_files_drag_held(),
            drag_active: ui.get_files_drag_active(),
            drag_target: ui.get_files_drag_target().to_string(),
            drag_feedback: ui.get_files_drag_feedback().to_string(),
            file_hint: ui.get_files_hint().to_string(),
            rendered_rows: ui.get_files_rendered_rows(),
            active_row: ui.get_files_active(),
            points: ui
                .get_files_rows()
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    (
                        r.path.to_string(),
                        ui.get_files_view_x() + 40.,
                        ui.get_files_rows_origin_y()
                            + ui.get_files_scroll_y()
                            + i as f32 * 28.
                            + 14.,
                    )
                })
                .collect(),
            outside: (ui.get_files_view_x() - 100., ui.get_files_view_y() + 70.),
            move_mode: ui.get_file_edit_move(),
            move_token: ui
                .get_file_menu_items()
                .iter()
                .find(|i| i.action == 14)
                .map(|i| i.token.to_string())
                .unwrap_or_default(),
            delete_mode: ui.get_file_edit_delete(),
            delete_stopping: ui.get_file_edit_stopping(),
            delete_remaining: ui.get_file_edit_remaining(),
            delete_rows: ui
                .get_file_edit_rows()
                .iter()
                .map(|s| s.to_string())
                .collect(),
            edit_focus: ui.get_file_edit_focus(),
            delete_token: ui
                .get_file_menu_items()
                .iter()
                .find(|i| i.action == 13)
                .map(|i| i.token.to_string())
                .unwrap_or_default(),
            edit_open: ui.get_file_edit_open(),
            inline: ui.get_file_inline(),
            edit_busy: ui.get_file_edit_busy(),
            edit_can_save: ui.get_file_edit_can_save(),
            edit_invalid: ui.get_file_edit_invalid(),
            edit_text: ui.get_file_edit_observed().to_string(),
            edit_error: ui.get_file_edit_error().to_string(),
            save_x: ui.get_file_edit_save_x(),
            save_y: ui.get_file_edit_save_y(),
            edit_focused: ui.get_file_edit_input_focused(),
            menu_token: ui
                .get_file_menu_items()
                .iter()
                .find(|i| i.action == 11)
                .map(|i| i.token.to_string())
                .unwrap_or_default(),
            selected: ui
                .get_files_rows()
                .iter()
                .filter(|r| r.selected)
                .map(|r| r.path.to_string())
                .collect(),
            open: ui.get_files_open(),
            busy: ui.get_files_busy(),
            path: ui.get_files_path().to_string(),
            directory: ui.get_files_directory().to_string(),
            error: ui.get_files_error().to_string(),
            crumbs: ui
                .get_files_breadcrumbs()
                .iter()
                .map(|c| (c.path.to_string(), c.token.to_string()))
                .collect(),
            x: ui.get_files_breadcrumb_x(),
            y: ui.get_files_breadcrumb_y(),
            focused: ui.get_files_controls_focused(),
        });
    }
}
struct Finish(Arc<AtomicBool>);
impl Drop for Finish {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
struct Driver(mpsc::SyncSender<Message>);
impl Driver {
    async fn send(&self, c: Command) -> io::Result<View> {
        let (tx, rx) = oneshot::channel();
        self.0.send((c, tx)).map_err(io::Error::other)?;
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::other)
    }
    async fn settled(&self, path: &str) -> io::Result<View> {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut previous = None;
        loop {
            let v = self.send(Command::Read).await?;
            let point = (v.x.to_bits(), v.y.to_bits());
            let stable = previous == Some(point);
            previous = Some(point);
            if v.open
                && !v.busy
                && v.error.is_empty()
                && v.directory == path
                && v.path == path
                && v.crumbs.last().is_some_and(|c| c.0 == path)
                && stable
                && v.x > 0.
                && v.y > 0.
            {
                return Ok(v);
            }
            if tokio::time::Instant::now() > end {
                self.send(Command::Capture("navigation-settle-failed"))
                    .await?;
                return Err(io::Error::other(format!(
                    "File navigation did not settle: {v:?}"
                )));
            }
            tokio::task::yield_now().await;
        }
    }
}
async fn scenario(
    d: Driver,
    f: Arc<Fixture>,
    a: TerminalHandle,
    b: TerminalHandle,
    appearance: fstty_core::appearance::AppearanceController,
) -> io::Result<()> {
    d.send(Command::Tab(a.id())).await?;
    assert!(f.queries().is_empty());
    f.directory(&a, "/srv/中文 long name").await?;
    assert!(f.queries().is_empty());
    d.send(Command::Toggle).await?;
    let v = d.settled("/srv/中文 long name").await?;
    assert_eq!(
        v.crumbs.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
        ["/", "/srv", "/srv/中文 long name"]
    );
    let initial = f.queries().len();
    for _ in 0..5 {
        d.send(Command::Read).await?;
    }
    assert_eq!(f.queries().len(), initial);
    d.send(Command::Navigate("/manual/first/第二层")).await?;
    d.settled("/manual/first/第二层").await?;
    f.directory(&a, "/srv/中文 long name").await?;
    d.settled("/manual/first/第二层").await?;
    d.send(Command::Press).await?;
    d.send(Command::Release).await?;
    d.settled("/").await?;
    d.send(Command::Navigate("/keyboard/child")).await?;
    d.settled("/keyboard/child").await?;
    d.send(Command::Focus).await?;
    assert!(d.send(Command::Read).await?.focused);
    let writes_before = f.writes.lock().unwrap().len();
    d.send(Command::Key(true)).await?;
    d.send(Command::Key(true)).await?;
    d.send(Command::Key(false)).await?;
    assert_eq!(
        f.writes.lock().unwrap().len(),
        writes_before,
        "breadcrumb keys leaked to remote input"
    );
    d.settled("/").await?;
    f.directory(&a, "/paused").await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !f.entered.load(Ordering::Acquire) {
            d.send(Command::Read).await?;
        }
        Ok::<_, io::Error>(())
    })
    .await
    .map_err(io::Error::other)??;
    f.directory(&a, "/superseded").await?;
    d.send(Command::Read).await?;
    f.directory(&a, "/latest").await?;
    d.send(Command::Read).await?;
    f.release.send_replace(true);
    d.settled("/latest").await?;
    assert!(!f.queries().iter().any(|(_, p)| p == "/superseded"));
    let old = d.settled("/latest").await?.crumbs[0].clone();
    d.send(Command::Press).await?;
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    let before = f.queries().len();
    d.send(Command::Release).await?;
    d.settled("/home/B").await?;
    d.send(Command::Crumb(old.0, old.1)).await?;
    d.settled("/home/B").await?;
    assert_eq!(f.queries().len(), before);
    d.send(Command::Tab(a.id())).await?;
    d.settled("/latest").await?;
    d.send(Command::Toggle).await?;
    f.directory(&a, "/hidden/new").await?;
    for _ in 0..3 {
        d.send(Command::Read).await?;
    }
    d.send(Command::Toggle).await?;
    let committed = d.settled("/hidden/new").await?;
    d.send(Command::Navigate("/missing")).await?;
    let end = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let v = d.send(Command::Read).await?;
        if !v.busy && !v.error.is_empty() {
            assert_eq!(v.directory, "/hidden/new");
            assert_eq!(
                v.crumbs.iter().map(|c| &c.0).collect::<Vec<_>>(),
                committed.crumbs.iter().map(|c| &c.0).collect::<Vec<_>>()
            );
            break;
        }
        if tokio::time::Instant::now() > end {
            return Err(io::Error::other("missing directory error absent"));
        }
    }
    d.send(Command::Capture("navigation-error")).await?;
    d.send(Command::Navigate("/hidden/new")).await?;
    d.settled("/hidden/new").await?;
    d.send(Command::Draft).await?;
    f.directory(&a, "/edited/while-focused").await?;
    let end = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let v = d.send(Command::Read).await?;
        if !v.busy && v.directory == "/edited/while-focused" {
            assert_eq!(v.path, "/unfinished draft");
            break;
        }
        if tokio::time::Instant::now() > end {
            return Err(io::Error::other("focused path directory update absent"));
        }
    }
    d.send(Command::Blur).await?;
    d.settled("/edited/while-focused").await?;
    for (i, name) in [
        (0, "navigation-system"),
        (1, "navigation-light"),
        (2, "navigation-dark"),
        (3, "navigation-terracotta"),
        (4, "navigation-mint"),
        (5, "navigation-lavender"),
        (6, "navigation-rainbow"),
        (7, "navigation-ice"),
    ] {
        d.send(Command::Theme(i)).await?;
        appearance.flush().await.map_err(io::Error::other)?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        d.send(Command::Capture(name)).await?;
    }
    large::exercise(&d, &f, a.id(), b.id()).await?;
    d.send(Command::Resize).await?;
    d.send(Command::Navigate(
        "/very long directory name/中文 and spaces/another long path component/final",
    ))
    .await?;
    d.settled("/very long directory name/中文 and spaces/another long path component/final")
        .await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    d.send(Command::Capture("navigation-narrow")).await?;
    Ok(())
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    host: &NativeHost,
    appearance: appearance::Runtime,
    shortcuts: fstty_core::shortcuts::Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Arc::new(Fixture {
        host: host.clone(),
        mutations: edit::State::new(
            std::env::args().any(|a| a == "--smoke-file-edit" || a == "--smoke-file-edit-en"),
        ),
        outputs: Default::default(),
        queries: Default::default(),
        writes: Default::default(),
        release: watch::channel(false).0,
        entered: AtomicBool::new(false),
    });
    if std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--smoke-file-delete"
                | "--smoke-file-delete-en"
                | "--smoke-file-move"
                | "--smoke-file-move-en"
        )
    }) {
        fixture.mutations.reset_delete();
    }
    let drag_mode = drag::Mode::requested();
    if drag_mode.is_some() {
        fixture.mutations.reset_drag();
    }
    let app = Workspace::new(fixture.clone(), executor.handle().clone(), false);
    let a = app.start(Open::Ssh("A".into()))?;
    let b = app.start(Open::Ssh("B".into()))?;
    let cmd = app.start(local(LocalShell::Cmd, false))?;
    for t in [&a, &b, &cmd] {
        executor.block_on(crate::wait_running(t))?;
    }
    executor.block_on(cmd.input(TerminalInput::Write(
        b"ping -n 2 127.0.0.1 >nul & echo FSTTY_NAVIGATION_BACKGROUND\r".to_vec(),
    )))?;
    let screens = [
        a.screen().unwrap(),
        b.screen().unwrap(),
        cmd.screen().unwrap(),
    ];
    let generations = [a.generation(), b.generation(), cmd.generation()];
    #[cfg(feature = "sdk-next")]
    let upload = if local_drop::requested() || lightweight::requested() {
        Some(crate::files_probe::upload::Fixture::for_drag(
            host.clone(),
            &crate::ssh_probe::data_directory()?,
        )?)
    } else {
        None
    };
    #[cfg(feature = "sdk-next")]
    let desktop = upload.as_ref().map(|f| f.desktop());
    #[cfg(not(feature = "sdk-next"))]
    let desktop = None;
    let mut choices = catalogue::Runtime::new_with_credentials(
        host,
        vec![],
        executor.handle().clone(),
        app.clone(),
        desktop,
        // Restore reloads the catalogue, even though the initial list is empty.
        Some(crate::credentials_probe::stores()),
        None,
    )?;
    let tasks: Arc<dyn fstty_core::file_tasks::Store> = Arc::new(host.clone());
    #[cfg(feature = "sdk-next")]
    let tasks = upload.as_ref().map(|f| f.task_store()).unwrap_or(tasks);
    let picker: Arc<dyn fstty_core::upload_picker::Store> = Arc::new(host.clone());
    #[cfg(feature = "sdk-next")]
    let picker = upload.as_ref().map(|f| f.store()).unwrap_or(picker);
    let mut files = files::Runtime::new(
        fixture.clone(),
        picker,
        tasks,
        Arc::new(host.clone()),
        fixture.clone(),
        executor.handle().clone(),
    );
    // Only the isolated navigation fixture can supply a simulated focus source.
    let drag_focus = (drag_mode == Some(drag::Mode::Controlled)).then(|| {
        let focus = Rc::new(std::cell::Cell::new(false));
        let read = focus.clone();
        files.drag_focused = Rc::new(move |_| read.get());
        focus
    });
    Rc::get_mut(&mut choices).ok_or("choices shared")?.files = files;
    let exercise = || -> Result<(), Box<dyn std::error::Error>> {
        #[cfg(feature = "sdk-next")]
        if lightweight::requested() {
            return lightweight::run(
                executor,
                &app,
                &mut choices,
                appearance,
                shortcuts,
                fixture.clone(),
                upload.unwrap(),
            );
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let done = Arc::new(AtomicBool::new(false));
        let probe = Probe {
            drag_focus,
            rx: Arc::new(Mutex::new(rx)),
            done: done.clone(),
        };
        let f = fixture.clone();
        let aa = a.clone();
        let bb = b.clone();
        let appearance_controller = appearance.controller.clone();
        let deletion = choices.files.edits.clone();
        let task = executor.spawn(async move {
            let _done = Finish(done);
            #[cfg(feature = "sdk-next")]
            if let Some(upload) = upload {
                return local_drop::scenario(Driver(tx), f, aa, bb, appearance_controller, upload)
                    .await;
            }
            if let Some(mode) = drag_mode {
                drag::scenario(Driver(tx), f, aa, bb, appearance_controller, deletion, mode).await
            } else if std::env::args()
                .any(|a| a == "--smoke-file-move" || a == "--smoke-file-move-en")
            {
                move_entry::scenario(Driver(tx), f, aa, bb, appearance_controller, deletion).await
            } else if std::env::args()
                .any(|a| a == "--smoke-file-delete" || a == "--smoke-file-delete-en")
            {
                delete::scenario(Driver(tx), f, aa, bb, appearance_controller, deletion).await
            } else if std::env::args()
                .any(|a| a == "--smoke-file-edit" || a == "--smoke-file-edit-en")
            {
                edit::scenario(Driver(tx), f, aa, bb, appearance_controller).await
            } else {
                scenario(Driver(tx), f, aa, bb, appearance_controller).await
            }
        });
        let window = crate::show_window(
            app.clone(),
            choices.clone(),
            appearance,
            shortcuts,
            WindowChecks {
                navigation: Some(probe),
                duration: Some(Duration::from_secs(65)),
                ..Default::default()
            },
        );
        fixture.release.send_replace(true);
        let result = executor.block_on(task);
        window?;
        result??;
        Ok(())
    };
    let result = exercise();
    fixture.mutations.release_pending();
    executor.block_on(choices.files.edits.shutdown());
    let retained = [&a, &b, &cmd].into_iter().enumerate().all(|(i, t)| {
        t.generation() == generations[i] && Arc::ptr_eq(&screens[i], &t.screen().unwrap())
    });
    let output = executor.block_on(crate::wait_text(&cmd, "FSTTY_NAVIGATION_BACKGROUND"));
    executor.block_on(choices.window.shutdown())?;
    executor.block_on(choices.layout.shutdown())?;
    let cleanup = executor.block_on(app.shutdown());
    result?;
    output?;
    cleanup?;
    assert!(retained);
    #[cfg(feature = "sdk-next")]
    if lightweight::requested() {
        assert!(fixture.writes.lock().unwrap().is_empty());
        println!("Lightweight file jobs: real Slint windows, tray events, detached CMD output, three retained SDK generations. Controlled conflict, download, recursive permissions, detached start failure and retry, cache pause/resume and OS hover passed.");
        return Ok(());
    }
    #[cfg(feature = "sdk-next")]
    if local_drop::requested() {
        println!("Local drop: synthetic Winit events and positions on compiled UI, controlled upload store, real CMD background and three SDK generations retained.");
        return Ok(());
    }
    if drag_mode.is_some()
        || std::env::args().any(|a| {
            a == "--smoke-file-move"
                || a == "--smoke-file-move-en"
                || a == "--smoke-file-delete"
                || a == "--smoke-file-delete-en"
                || a == "--smoke-file-edit"
                || a == "--smoke-file-edit-en"
        })
    {
        println!("File edit window: same three SDK screens/generations and real CMD background output retained; controlled remote I/O.");
    } else {
        println!("File navigation: real compiled breadcrumbs pointer/keyboard, stale press/release and target isolation, OSC7 via SDK, live/background/hidden directory follow, manual navigation, coalescing, failed navigation, 8 themes and narrow width passed; same SDK screens/generations and real CMD output. Remote Host/SFTP controlled; no real SSH targets or remote writes.");
    }
    Ok(())
}
