//! Compiled Slint pointer capture with controlled remote writes. The default
//! scenario requires actual foreground focus and never falls back to simulation.
use super::*;
use fstty_core::file_edit::Operation;

pub(super) const LONG_PATH: &str =
    "/very long directory name/中文 and spaces/another long path component/final";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Foreground,
    Controlled,
}
impl Mode {
    pub(super) fn requested() -> Option<Self> {
        std::env::args().find_map(|a| match a.as_str() {
            "--smoke-file-drag" | "--smoke-file-drag-en" => Some(Self::Foreground),
            "--smoke-file-drag-controlled" | "--smoke-file-drag-controlled-en" => {
                Some(Self::Controlled)
            }
            _ => None,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum WindowFocus {
    Unavailable,
    Minimized,
    Hidden,
    Unfocused,
    Focused,
}
impl WindowFocus {
    pub(super) fn read(ui: &NativeWindow) -> Self {
        use slint::winit_030::WinitWindowAccessor;
        ui.window()
            .with_winit_window(|w| {
                if w.is_minimized() == Some(true) {
                    Self::Minimized
                } else if w.is_visible() == Some(false) {
                    Self::Hidden
                } else if w.has_focus() {
                    Self::Focused
                } else {
                    Self::Unfocused
                }
            })
            .unwrap_or(Self::Unavailable)
    }
}

async fn require_foreground(d: &Driver) -> io::Result<()> {
    let end = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut requested = false;
    loop {
        let state = d.send(Command::Read).await?.window_focus;
        if state == WindowFocus::Focused {
            return Ok(());
        }
        if state == WindowFocus::Unfocused && !requested {
            d.send(Command::Activate).await?;
            requested = true;
        }
        if tokio::time::Instant::now() > end {
            return Err(io::Error::other(format!(
                "Drag requires foreground focus before pointer checks (state={state:?}, activation requested={requested})"
            )));
        }
    }
}

async fn check_focus_loss(d: &Driver, f: &Fixture, v: &View) -> io::Result<()> {
    let source = point(v, "/home/A/original 中文.txt");
    let dest = point(v, "/home/A/folder");
    assert!(!pointer(d, source, 1).await?.drag_held);
    assert!(!pointer(d, dest, 0).await?.drag_active);
    pointer(d, dest, 2).await?;
    d.send(Command::DragFocus(true)).await?;
    let p = start(d).await?;
    let lost = d.send(Command::DragFocus(false)).await?;
    assert!(!lost.drag_held && !lost.drag_active && lost.drag_target.is_empty());
    d.send(Command::DragFocus(true)).await?;
    let released = pointer(d, p, 2).await?;
    assert!(!released.edit_open && !released.drag_held && released.drag_feedback.is_empty());
    assert!(f.mutations.pending_empty());
    Ok(())
}
fn point(v: &View, path: &str) -> (f32, f32) {
    let p = v.points.iter().find(|p| p.0 == path).expect("drag row");
    (p.1, p.2)
}
async fn pointer(d: &Driver, p: (f32, f32), phase: i32) -> io::Result<View> {
    d.send(Command::Pointer(p.0, p.1, phase)).await
}
async fn ready(d: &Driver) -> io::Result<View> {
    let end = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let v = d.send(Command::Read).await?;
        if v.drag_active && v.drag_target == "/home/A/folder" {
            return Ok(v);
        }
        if tokio::time::Instant::now() > end {
            d.send(Command::Capture("drag-settle-failed")).await?;
            return Err(io::Error::other(format!("drag failed: {v:?}")));
        }
    }
}
async fn check_short_list(d: &Driver, f: &Fixture) -> io::Result<()> {
    d.send(Command::Navigate(LONG_PATH)).await?;
    let v = d.settled(LONG_PATH).await?;
    let source = point(&v, &format!("{LONG_PATH}/source.txt"));
    let dest = format!("{LONG_PATH}/dest");
    pointer(d, source, 1).await?;
    // With only two rows there is no vertical bar. Keep the full row usable.
    let right = (v.list_right - 4., point(&v, &dest).1);
    assert_eq!(pointer(d, right, 0).await?.drag_target, dest);
    // The lower part of the 24px breadcrumb is covered by the horizontal bar.
    assert_eq!(pointer(d, (v.x, v.y), 0).await?.drag_target, "/");
    let track = (v.x, v.y + 9.);
    let hit = pointer(d, track, 0).await?;
    assert!(hit.drag_active && hit.drag_target.is_empty());
    d.send(Command::Capture("drag-crumb-scrollbar")).await?;
    let released = pointer(d, track, 2).await?;
    assert!(!released.edit_open && !released.drag_active && f.mutations.pending_empty());
    Ok(())
}

async fn start(d: &Driver) -> io::Result<(f32, f32)> {
    let v = d.send(Command::Read).await?;
    pointer(d, point(&v, "/home/A/original 中文.txt"), 1).await?;
    let p = point(&v, "/home/A/folder");
    pointer(d, p, 0).await?;
    ready(d).await?;
    Ok(p)
}
pub(super) async fn scenario(
    d: Driver,
    f: Arc<Fixture>,
    a: TerminalHandle,
    b: TerminalHandle,
    appearance: fstty_core::appearance::AppearanceController,
    controller: fstty_core::file_edit::Controller,
    mode: Mode,
) -> io::Result<()> {
    println!("Drag focus mode: {mode:?}");
    if mode == Mode::Foreground {
        require_foreground(&d).await?;
    }
    d.send(Command::Tab(a.id())).await?;
    d.send(Command::Toggle).await?;
    let v = d.settled("/home/A").await?;
    if mode == Mode::Controlled {
        check_focus_loss(&d, &f, &v).await?;
    }
    let source = point(&v, "/home/A/original 中文.txt");
    pointer(&d, source, 1).await?;
    let v = pointer(&d, (source.0 + 2., source.1 + 2.), 2).await?;
    assert!(!v.drag_active && !v.drag_held);
    assert!(f.mutations.pending_empty());
    let v = d.send(Command::Read).await?;
    let folder = point(&v, "/home/A/folder");
    pointer(&d, folder, 1).await?;
    pointer(&d, folder, 2).await?;
    pointer(&d, folder, 1).await?;
    pointer(&d, folder, 2).await?;
    d.settled("/home/A/folder").await?;
    assert!(f.mutations.pending_empty());
    d.send(Command::Navigate("/home/A")).await?;
    d.settled("/home/A").await?;
    start(&d).await?;
    let v = d.send(Command::Read).await?;
    pointer(&d, v.outside, 0).await?;
    assert!(d.send(Command::Read).await?.drag_target.is_empty());
    d.send(Command::Capture("drag-invalid")).await?;
    pointer(&d, v.outside, 2).await?;
    assert!(f.mutations.pending_empty());
    assert_eq!(d.send(Command::Read).await?.directory, "/home/A");
    let y = point(&v, "/home/A/folder").1;
    for q in [
        (v.list_right + 1., y),
        (v.bounds.0 + 40., v.bounds.1 + 12.),
        (v.list_right - 4., y),
    ] {
        start(&d).await?;
        let hit = pointer(&d, q, 0).await?;
        assert!(
            hit.drag_target.is_empty(),
            "unexpected drop at {q:?} on {} (bounds {:?})",
            hit.drag_target,
            hit.bounds
        );
        pointer(&d, q, 2).await?;
        assert!(f.mutations.pending_empty());
    }
    start(&d).await?;
    let edge = (v.list_right - 15., y);
    assert_eq!(pointer(&d, edge, 0).await?.drag_target, "/home/A/folder");
    d.send(Command::HostKey("Escape", false, false)).await?;
    pointer(&d, edge, 2).await?;
    assert!(f.mutations.pending_empty());
    let p = start(&d).await?;
    d.send(Command::HostKey("Escape", false, true)).await?;
    assert!(d.send(Command::Read).await?.drag_active);
    d.send(Command::HostKey("Escape", false, false)).await?;
    assert!(!d.send(Command::Read).await?.drag_active);
    pointer(&d, p, 2).await?;
    d.send(Command::HostKey("Escape", true, false)).await?;
    assert!(d.send(Command::Read).await?.open);
    assert!(f.mutations.pending_empty());
    let p = start(&d).await?;
    d.send(Command::Navigate("/home/A")).await?;
    d.settled("/home/A").await?;
    pointer(&d, p, 2).await?;
    assert!(f.mutations.pending_empty());
    let p = start(&d).await?;
    d.send(Command::Scroll(-28.)).await?;
    d.send(Command::Read).await?;
    pointer(&d, p, 2).await?;
    assert!(f.mutations.pending_empty());
    d.send(Command::Scroll(0.)).await?;
    let p = start(&d).await?;
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    pointer(&d, p, 2).await?;
    assert!(f.mutations.pending_empty());
    d.send(Command::Tab(a.id())).await?;
    d.settled("/home/A").await?;
    d.send(Command::Select("/home/A/original 中文.txt", false))
        .await?;
    d.send(Command::Select("/home/A/folder", true)).await?;
    let v = d.send(Command::Read).await?;
    assert_eq!(v.selected.len(), 2);
    pointer(&d, point(&v, "/home/A/original 中文.txt"), 1).await?;
    assert!(!d.send(Command::Read).await?.drag_held);
    pointer(&d, point(&v, "/home/A/folder"), 2).await?;
    assert!(f.mutations.pending_empty());
    let v = d.send(Command::Read).await?;
    pointer(&d, point(&v, "/home/A/link"), 1).await?;
    assert!(!d.send(Command::Read).await?.drag_held);
    pointer(&d, point(&v, "/home/A/folder"), 2).await?;
    assert!(f.mutations.pending_empty());
    d.send(Command::Select("/home/A/original 中文.txt", false))
        .await?;
    let p = start(&d).await?;
    for (i, name) in [
        (0, "drag-system"),
        (1, "drag-light"),
        (2, "drag-dark"),
        (3, "drag-terracotta"),
        (4, "drag-mint"),
        (5, "drag-lavender"),
        (6, "drag-rainbow"),
        (7, "drag-ice"),
    ] {
        d.send(Command::Theme(i)).await?;
        appearance.flush().await.map_err(io::Error::other)?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        ready(&d).await?;
        d.send(Command::Capture(name)).await?;
    }
    pointer(&d, p, 2).await?;
    let (t, op, reply) = f.mutations.next().await?;
    assert_eq!(t.tab, a.id());
    assert_eq!(
        op,
        Operation::Move {
            path: "/home/A/original 中文.txt".into(),
            destination: "/home/A/folder".into()
        }
    );
    let v = d.send(Command::Read).await?;
    assert!(!v.edit_open && controller.status().busy && controller.status().background);
    assert!(!v.drag_feedback.is_empty());
    d.send(Command::Capture("drag-busy")).await?;
    pointer(&d, p, 1).await?;
    assert!(!d.send(Command::Read).await?.drag_held);
    pointer(&d, p, 2).await?;
    assert!(f.mutations.pending_empty());
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    reply
        .send(Err(fstty_core::models::AppError::Conflict(
            "fixture target exists".into(),
        )))
        .unwrap();
    controller.wait().await;
    assert!(!d.send(Command::Read).await?.edit_open);
    d.send(Command::Tab(a.id())).await?;
    let v = d.edit_ready("/home/A/folder").await?;
    assert!(v.edit_error.contains("fixture target exists"));
    d.send(Command::Capture("drag-conflict")).await?;
    d.send(Command::Key(true)).await?;
    d.send(Command::Key(false)).await?;
    let (_, _, reply) = f.mutations.next().await?;
    reply.send(Ok(())).unwrap();
    controller.wait().await;
    d.closed().await?;
    d.send(Command::Capture("drag-complete")).await?;
    assert!(f
        .mutations
        .entries("/home/A/folder")
        .iter()
        .any(|e| e.name == "original 中文.txt"));
    d.send(Command::Resize).await?;
    check_short_list(&d, &f).await?;
    d.send(Command::Navigate("/home/A")).await?;
    let v = d.settled("/home/A").await?;
    pointer(&d, point(&v, "/home/A/folder"), 1).await?;
    let v = d.send(Command::Read).await?;
    let root = (v.x, v.y);
    pointer(&d, root, 0).await?;
    let end = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let v = d.send(Command::Read).await?;
        if v.drag_active && v.drag_target == "/" {
            break;
        }
        if tokio::time::Instant::now() > end {
            return Err(io::Error::other(format!("breadcrumb drop failed: {v:?}")));
        }
    }
    d.send(Command::Capture("drag-narrow")).await?;
    pointer(&d, root, 2).await?;
    let (_, op, reply) = f.mutations.next().await?;
    assert_eq!(
        op,
        Operation::Move {
            path: "/home/A/folder".into(),
            destination: "/".into()
        }
    );
    reply.send(Ok(())).unwrap();
    controller.wait().await;
    d.closed().await?;
    assert!(f
        .mutations
        .entries("/folder")
        .iter()
        .any(|e| e.name == ".hidden"));
    assert!(
        f.writes.lock().unwrap().is_empty(),
        "drag keys leaked to Shell"
    );
    assert!(f.mutations.pending_empty());
    println!("Drag: real compiled pointer capture/threshold, folder and clipped breadcrumb hit targets, invalid drop/click suppression, Esc/composition, scroll/navigation/tab fencing, links/multiselect, nonmodal single write, conflict/manual retry, 8 themes/narrow view passed; remote I/O controlled.");
    Ok(())
}
