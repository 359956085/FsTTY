use super::*;
use fstty_core::{
    file_edit::{Operation, Store},
    file_tasks::FutureResult,
    models::{AppError, FileEntry, FileKind},
};
use std::collections::VecDeque;
type Reply = oneshot::Sender<Result<(), AppError>>;
pub(super) struct State {
    nodes: Mutex<Vec<FileEntry>>,
    pending: Mutex<VecDeque<(Target, Operation, Reply)>>,
}
impl State {
    pub fn new(enabled: bool) -> Self {
        Self {
            nodes: Mutex::new(if enabled {
                vec![entry("/home/A/original 中文.txt", FileKind::File)]
            } else {
                vec![]
            }),
            pending: Default::default(),
        }
    }
    pub(super) fn reset_delete(&self) {
        *self.nodes.lock().unwrap() = vec![
            entry("/home/A/original 中文.txt", FileKind::File),
            entry("/home/A/folder", FileKind::Folder),
            entry("/home/A/link", FileKind::Symlink),
            entry("/home/A/folder/.hidden", FileKind::File),
        ];
    }
    pub(super) fn reset_drag(&self) {
        self.reset_delete();
        let mut nodes = self.nodes.lock().unwrap();
        for (name, kind) in [("source.txt", FileKind::File), ("dest", FileKind::Folder)] {
            nodes.push(entry(&format!("{}/{name}", drag::LONG_PATH), kind));
        }
        for i in 0..60 {
            nodes.push(entry(
                &format!("/home/A/visible scroll fixture {i:02}.txt"),
                FileKind::File,
            ));
        }
    }
    pub(super) fn add_long(&self) {
        self.nodes.lock().unwrap().push(entry("/home/A/very long 中文 file name with spaces for reviewing the narrow deletion confirmation layout.txt",FileKind::File));
    }
    #[cfg(feature = "sdk-next")]
    pub(super) fn commit_upload(&self) {
        self.nodes
            .lock()
            .unwrap()
            .push(entry("/home/A/a.txt", FileKind::File));
    }
    pub fn entries(&self, parent: &str) -> Vec<FileEntry> {
        self.nodes
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                e.path
                    .rsplit_once('/')
                    .map(|(p, _)| if p.is_empty() { "/" } else { p })
                    == Some(parent)
            })
            .cloned()
            .collect()
    }
    pub(super) fn pending_empty(&self) -> bool {
        self.pending.lock().unwrap().is_empty()
    }
    pub fn release_pending(&self) {
        for (_, _, reply) in self.pending.lock().unwrap().drain(..) {
            let _ = reply.send(Err(AppError::Internal("fixture ended".into())));
        }
    }
    pub(super) async fn next(&self) -> io::Result<(Target, Operation, Reply)> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(q) = self.pending.lock().unwrap().pop_front() {
                    return q;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(io::Error::other)
    }
}
pub(super) fn entry(path: &str, kind: FileKind) -> FileEntry {
    FileEntry {
        path: path.into(),
        name: path.rsplit('/').next().unwrap().into(),
        kind,
        size: Some(3),
        modified_at: Some(1_700_000_000_000),
        owner: "fixture".into(),
        group: "fixture".into(),
        permissions: "rw-------".into(),
    }
}
impl Store for Fixture {
    fn apply(&self, target: Target, op: Operation) -> FutureResult<'_, ()> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.mutations
                .pending
                .lock()
                .unwrap()
                .push_back((target, op.clone(), tx));
            rx.await.map_err(|e| AppError::Internal(e.to_string()))??;
            let mut nodes = self.mutations.nodes.lock().unwrap();
            match op {
                Operation::Move { path, destination } => {
                    let (_, target) = fstty_core::file_edit::move_target(&path, &destination)?;
                    for node in nodes
                        .iter_mut()
                        .filter(|n| n.path == path || n.path.starts_with(&(path.clone() + "/")))
                    {
                        node.path = format!("{}{}", target, &node.path[path.len()..]);
                        node.name = node.path.rsplit('/').next().unwrap().into();
                    }
                }
                Operation::Delete { path } => {
                    nodes.retain(|n| n.path != path && !n.path.starts_with(&(path.clone() + "/")));
                }

                Operation::Create { parent, name } => {
                    nodes.push(entry(&format!("{parent}/{name}"), FileKind::Folder));
                }
                Operation::Rename { path, name } => {
                    let node = nodes
                        .iter_mut()
                        .find(|n| n.path == path)
                        .ok_or_else(|| AppError::NotFound("fixture missing".into()))?;
                    node.name = name.clone();
                    node.path = format!("{}/{name}", path.rsplit_once('/').unwrap().0);
                }
            }
            Ok(())
        })
    }
}
impl Driver {
    pub(super) async fn edit_ready(&self, text: &str) -> io::Result<View> {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut previous = None;
        loop {
            let v = self.send(Command::Read).await?;
            let point = (v.save_x.to_bits(), v.save_y.to_bits());
            let stable = previous == Some(point);
            previous = Some(point);
            if v.edit_open
                && !v.edit_busy
                && v.edit_text == text
                && v.save_x > 0.
                && v.save_y > 0.
                && stable
            {
                return Ok(v);
            }
            if tokio::time::Instant::now() > end {
                self.send(Command::Capture("edit-settle-failed")).await?;
                return Err(io::Error::other(format!(
                    "File editor did not settle: {v:?}"
                )));
            }
        }
    }
    pub(super) async fn closed(&self) -> io::Result<View> {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let v = self.send(Command::Read).await?;
            if !v.edit_open && !v.busy {
                return Ok(v);
            }
            if tokio::time::Instant::now() > end {
                return Err(io::Error::other(format!(
                    "file editor did not close: {v:?}"
                )));
            }
        }
    }
}
async fn click(d: &Driver, (x, y): (f32, f32)) -> io::Result<View> {
    d.send(Command::Pointer(x, y, 1)).await?;
    d.send(Command::Pointer(x, y, 2)).await
}

async fn slow_click(d: &Driver, path: &str) -> io::Result<View> {
    let v = d.send(Command::Read).await?;
    let (_, x, y) = v.points.iter().find(|r| r.0 == path).unwrap();
    assert!(!click(d, (*x, *y)).await?.edit_open);
    tokio::time::sleep(Duration::from_millis(700)).await;
    click(d, (*x, *y)).await?;
    let v = d.send(Command::Read).await?;
    assert!(
        v.inline && v.edit_focused,
        "expected an inline editor: {v:?}"
    );
    Ok(v)
}

async fn inline_scenario(d: &Driver, f: &Fixture, tab: Uuid, other: Uuid) -> io::Result<()> {
    let path = "/home/A/renamed 中文.txt";
    let writes = f.writes.lock().unwrap().len();
    let v = d.send(Command::Read).await?;
    let (_, x, y) = v.points.iter().find(|r| r.0 == path).unwrap();
    assert!(!click(d, (*x, *y)).await?.edit_open);
    assert!(
        !click(d, (*x, *y)).await?.edit_open,
        "a double click must not rename"
    );
    tokio::time::sleep(Duration::from_millis(650)).await;
    let v = slow_click(d, path).await?;
    assert_eq!(v.edit_text, "renamed 中文.txt");
    d.send(Command::InlineEnter).await?;
    d.closed().await?;
    assert!(f.mutations.pending_empty());
    slow_click(d, path).await?;
    d.send(Command::EditText("bad/name")).await?;
    d.send(Command::InlineEnter).await?;
    let v = d.edit_ready("bad/name").await?;
    assert!(v.inline && v.edit_invalid && !v.edit_can_save);
    d.send(Command::Capture("file-inline-invalid")).await?;
    d.send(Command::HostKey("Escape", false, true)).await?;
    assert!(d.send(Command::Read).await?.inline);
    d.send(Command::HostKey("Escape", false, false)).await?;
    d.closed().await?;
    let folder = "/home/A/new directory";
    let v = slow_click(d, folder).await?;
    assert_eq!(v.edit_text, "new directory");
    d.send(Command::HostKey("Escape", false, false)).await?;
    d.closed().await?;
    tokio::time::sleep(Duration::from_millis(650)).await;
    let v = d.send(Command::Read).await?;
    let (_, x, y) = v.points.iter().find(|r| r.0 == folder).unwrap();
    click(d, (*x, *y)).await?;
    assert!(!click(d, (*x, *y)).await?.edit_open);
    d.settled(folder).await?;
    d.send(Command::Navigate("/home/A")).await?;
    d.settled("/home/A").await?;

    slow_click(d, path).await?;
    d.send(Command::EditText("stale.txt")).await?;
    d.send(Command::Tab(other)).await?;
    d.settled("/home/B").await?;
    d.send(Command::EditSubmit).await?;
    assert!(f.mutations.pending_empty());
    d.send(Command::Tab(tab)).await?;
    d.settled("/home/A").await?;
    slow_click(d, path).await?;
    d.send(Command::EditText("  inline 中文.txt  ")).await?;
    d.send(Command::Capture("file-inline")).await?;
    d.send(Command::InlineEnter).await?;
    let (target, op, reply) = f.mutations.next().await?;
    assert_eq!(target.tab, tab);
    assert_eq!(
        op,
        Operation::Rename {
            path: path.into(),
            name: "inline 中文.txt".into()
        }
    );
    d.send(Command::EditSubmit).await?;
    assert!(f.mutations.pending_empty());
    reply
        .send(Err(AppError::Conflict("inline conflict".into())))
        .unwrap();
    let failed = d.edit_ready("  inline 中文.txt  ").await?;
    assert!(failed.inline && failed.edit_focused && failed.edit_error.contains("inline conflict"));
    d.send(Command::Capture("file-inline-conflict")).await?;
    d.send(Command::EditText("retry 中文.txt")).await?;
    let ready = d.edit_ready("retry 中文.txt").await?;
    click(d, ready.outside).await?;
    let (target, op, reply) = f.mutations.next().await?;
    assert_eq!(target.tab, tab);
    assert_eq!(
        op,
        Operation::Rename {
            path: path.into(),
            name: "retry 中文.txt".into()
        }
    );
    reply.send(Ok(())).unwrap();
    let v = d.closed().await?;
    assert!(v.selected.contains(&"/home/A/retry 中文.txt".into()));
    assert_eq!(writes, f.writes.lock().unwrap().len());
    assert!(f.mutations.pending_empty());
    println!("Inline rename: pointer timing, keyboard, stale tab, conflict, blur retry and selection passed.");
    Ok(())
}

pub(super) async fn scenario(
    d: Driver,
    f: Arc<Fixture>,
    a: TerminalHandle,
    b: TerminalHandle,
    appearance: fstty_core::appearance::AppearanceController,
) -> io::Result<()> {
    d.send(Command::Tab(a.id())).await?;
    d.send(Command::Toggle).await?;
    d.settled("/home/A").await?;
    let stale = d.send(Command::MenuOnly).await?.menu_token;
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    assert!(!d.send(Command::MenuAction(stale)).await?.edit_open);
    assert!(f.mutations.pending.lock().unwrap().is_empty());
    d.send(Command::Tab(a.id())).await?;
    d.settled("/home/A").await?;
    d.send(Command::EditOpen(false)).await?;
    assert!(d.edit_ready("").await?.edit_focused);
    d.send(Command::EditText("bad/name")).await?;
    let invalid = d.edit_ready("bad/name").await?;
    assert!(invalid.edit_invalid && !invalid.edit_can_save);
    d.send(Command::EditSaveClick).await?;
    assert!(f.mutations.pending.lock().unwrap().is_empty());
    d.send(Command::HostKey("Escape", false, true)).await?;
    assert!(d.send(Command::Read).await?.edit_open);
    d.send(Command::HostKey("Escape", false, false)).await?;
    d.closed().await?;
    d.send(Command::HostKey("Escape", true, false)).await?;
    assert!(d.send(Command::Read).await?.open);
    d.send(Command::EditOpen(false)).await?;
    d.edit_ready("").await?;
    d.send(Command::EditText("  新建 folder  ")).await?;
    assert!(d.edit_ready("  新建 folder  ").await?.edit_can_save);
    for (i, name) in [
        (0, "file-edit-system"),
        (1, "file-edit-light"),
        (2, "file-edit-dark"),
        (3, "file-edit-terracotta"),
        (4, "file-edit-mint"),
        (5, "file-edit-lavender"),
        (6, "file-edit-rainbow"),
        (7, "file-edit-ice"),
    ] {
        d.send(Command::Theme(i)).await?;
        appearance.flush().await.map_err(io::Error::other)?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        d.send(Command::Capture(name)).await?;
    }
    let writes = f.writes.lock().unwrap().len();
    d.edit_ready("  新建 folder  ").await?;
    d.send(Command::EditSaveClick).await?;
    let (t, op, reply) = f.mutations.next().await?;
    assert_eq!(t.tab, a.id());
    assert_eq!(
        op,
        Operation::Create {
            parent: "/home/A".into(),
            name: "新建 folder".into()
        }
    );
    d.send(Command::EditCancel).await?;
    let busy = d.send(Command::Read).await?;
    assert!(busy.edit_open && busy.edit_busy && !busy.edit_can_save);
    d.send(Command::EditSubmit).await?;
    assert!(f.mutations.pending.lock().unwrap().is_empty());
    d.send(Command::Capture("file-edit-busy")).await?;
    reply
        .send(Err(AppError::Conflict("fixture target exists".into())))
        .unwrap();
    let failed = d.edit_ready("  新建 folder  ").await?;
    assert!(failed.edit_error.contains("fixture target exists"));
    d.send(Command::Capture("file-edit-conflict")).await?;
    d.send(Command::EditReplace("new directory")).await?;
    d.edit_ready("new directory").await?;
    d.send(Command::Key(true)).await?;
    d.send(Command::Key(false)).await?;
    let (_, _, reply) = f.mutations.next().await?;
    reply.send(Ok(())).unwrap();
    let v = d.closed().await?;
    assert!(v.selected.contains(&"/home/A/new directory".into()));
    assert_eq!(
        f.writes.lock().unwrap().len(),
        writes,
        "file name/save leaked to Shell"
    );
    d.send(Command::EditOpen(true)).await?;
    assert!(!d.edit_ready("original 中文.txt").await?.edit_can_save);
    d.send(Command::EditReplace("")).await?;
    d.send(Command::EditText("renamed 中文.txt")).await?;
    d.edit_ready("renamed 中文.txt").await?;
    d.send(Command::EditSubmit).await?;
    let (t, op, reply) = f.mutations.next().await?;
    assert_eq!(t.tab, a.id());
    assert_eq!(
        op,
        Operation::Rename {
            path: "/home/A/original 中文.txt".into(),
            name: "renamed 中文.txt".into()
        }
    );
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    reply.send(Ok(())).unwrap();
    d.send(Command::Tab(a.id())).await?;
    let v = d.closed().await?;
    assert!(v.selected.contains(&"/home/A/renamed 中文.txt".into()));
    d.send(Command::Resize).await?;
    d.send(Command::EditOpen(true)).await?;
    d.edit_ready("renamed 中文.txt").await?;
    d.send(Command::EditReplace(
        "very long 中文 filename for narrow windows and conflict feedback.txt",
    ))
    .await?;
    d.edit_ready("very long 中文 filename for narrow windows and conflict feedback.txt")
        .await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    d.send(Command::Capture("file-edit-narrow")).await?;
    d.send(Command::EditCancel).await?;
    d.closed().await?;
    inline_scenario(&d, &f, a.id(), b.id()).await?;
    println!("File edit: compiled native name typing/save click/Enter, invalid and unchanged names, conflict/retry, protected single write, late menu and cross-tab completion, selection/focus, 8 themes and narrow width passed; remote mutations controlled, no saved SSH targets or remote writes.");
    Ok(())
}
