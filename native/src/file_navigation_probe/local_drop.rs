//! Synthetic Winit paths + controlled coordinates. Actual Slint panel, dispatcher,
//! job controller and retained SDK screens. No saved SSH targets or remote writes.
use super::*;
use crate::files_probe::upload;
use slint::winit_030::winit::event::WindowEvent;
use std::path::PathBuf;

pub(super) fn requested() -> bool {
    std::env::args().any(|s| matches!(s.as_str(), "--smoke-file-drop" | "--smoke-file-drop-en"))
}

#[derive(Debug)]
pub(super) struct Snapshot {
    hover: bool,
    job: bool,
    waiting: bool,
    enabled: bool,
    notice: String,
}
impl Snapshot {
    pub(super) fn read(ui: &NativeWindow) -> Self {
        Self {
            hover: ui.get_files_local_hover(),
            job: ui.get_files_job_visible(),
            waiting: ui.get_files_job_waiting(),
            enabled: ui.get_files_upload_enabled(),
            notice: ui.get_app_notice_text().to_string(),
        }
    }
}
pub(super) enum Event {
    Hover(Vec<String>, Option<&'static str>),
    Leave,
    Release(String, i32),
    CancelJob,
}
impl Event {
    pub(super) fn send(self, ui: &NativeWindow) {
        let point = [ui.get_files_view_x() + 15., ui.get_files_view_y() + 40.];
        let send = |e, p| files::local_drop::dispatch(ui.window(), &e, Some(p));
        match self {
            Event::Hover(paths, capture) => {
                for path in paths {
                    send(WindowEvent::HoveredFile(PathBuf::from(path)), point);
                }
                if let Some(name) = capture {
                    assert!(ui.get_files_local_hover());
                    assert!(crate::workspace_probe::capture(ui, name));
                }
            }
            Event::Leave => send(WindowEvent::HoveredFileCancelled, point),
            Event::Release(path, area) => {
                let p = match area {
                    1 => [ui.get_files_panel_x() - 12., point[1]],
                    2 => [
                        point[0],
                        ui.get_files_panel_y() + ui.get_files_panel_height() + 16.,
                    ],
                    _ => point,
                };
                send(WindowEvent::DroppedFile(path.into()), p);
            }
            Event::CancelJob => {
                ui.invoke_files_job_action(ui.get_files_job_id(), ui.get_files_job_conflict(), 0)
            }
        }
    }
}
impl Driver {
    async fn local(&self, event: Event) -> io::Result<Snapshot> {
        Ok(self.send(Command::Local(event)).await?.local)
    }
    async fn wait_local(&self, ready: impl Fn(&Snapshot) -> bool) -> io::Result<()> {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let v = self.send(Command::Read).await?.local;
            if ready(&v) {
                return Ok(());
            }
            if tokio::time::Instant::now() > end {
                return Err(io::Error::other(format!("local drop timeout {v:?}")));
            }
        }
    }
}

pub(super) async fn scenario(
    d: Driver,
    f: Arc<Fixture>,
    a: TerminalHandle,
    b: TerminalHandle,
    appearance: fstty_core::appearance::AppearanceController,
    upload: upload::Fixture,
) -> io::Result<()> {
    let paths = upload.drag_paths();
    assert!(std::path::Path::new(&paths[0]).is_dir() && std::path::Path::new(&paths[1]).is_file());
    let hover = || Event::Hover(paths.clone(), None);
    let release = |i: usize, area| Event::Release(paths[i].clone(), area);
    d.send(Command::Tab(a.id())).await?;
    d.send(Command::Toggle).await?;
    d.settled("/home/A").await?;
    for area in [1, 2] {
        assert!(d.local(hover()).await?.hover);
        assert!(!d.local(release(0, area)).await?.hover);
        d.local(release(1, 0)).await?;
    }
    for (i, name) in [
        "system",
        "light",
        "dark",
        "terracotta",
        "mint",
        "lavender",
        "rainbow",
        "ice",
    ]
    .into_iter()
    .enumerate()
    {
        d.send(Command::Theme(i as i32)).await?;
        appearance.flush().await.map_err(io::Error::other)?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        d.local(Event::Hover(paths.clone(), Some(name))).await?;
        assert!(!d.local(Event::Leave).await?.hover);
        d.local(release(0, 0)).await?;
        d.local(release(1, 0)).await?;
    }
    d.local(hover()).await?;
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    d.send(Command::Tab(a.id())).await?;
    d.settled("/home/A").await?;
    d.local(release(0, 0)).await?;
    d.local(release(1, 0)).await?;
    d.local(hover()).await?;
    d.local(release(0, 0)).await?;
    f.directory(&a, "/changed").await?;
    d.settled("/changed").await?;
    d.local(release(1, 0)).await?;
    d.send(Command::EditOpen(false)).await?;
    assert!(d.send(Command::Read).await?.edit_open);
    assert!(!d.local(hover()).await?.hover);
    d.local(release(0, 0)).await?;
    d.local(release(1, 0)).await?;
    d.send(Command::EditCancel).await?;
    d.send(Command::Resize).await?;
    d.settled("/changed").await?;
    assert!(upload.starts().is_empty());
    upload.fail_start(true);
    d.local(Event::Hover(paths.clone(), Some("narrow"))).await?;
    d.local(release(0, 0)).await?;
    assert!(upload.starts().is_empty());
    d.local(release(1, 0)).await?;
    d.wait_local(|s| s.enabled && s.notice.contains("fixture submit failed"))
        .await?;
    d.send(Command::Capture("drop-error")).await?;
    upload.fail_start(false);
    d.local(hover()).await?;
    d.local(release(0, 0)).await?;
    d.local(release(1, 0)).await?;
    d.wait_local(|s| s.job && !s.enabled).await?;
    assert!(!d.local(hover()).await?.hover);
    d.local(release(0, 0)).await?;
    d.local(release(1, 0)).await?;
    upload.conflict();
    d.wait_local(|s| s.waiting).await?;
    d.send(Command::Capture("drop-conflict")).await?;
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    assert!(!d.send(Command::Read).await?.local.job);
    d.send(Command::Tab(a.id())).await?;
    d.settled("/changed").await?;
    d.wait_local(|s| s.waiting).await?;
    d.local(Event::CancelJob).await?;
    d.wait_local(|s| s.job && s.enabled && !s.waiting).await?;
    assert!(upload.cancelled());
    let expected = (
        a.file_connection().unwrap().target,
        "/changed".to_string(),
        paths,
    );
    assert_eq!(upload.starts(), [expected.clone(), expected]);
    assert!(f.writes.lock().unwrap().is_empty());
    Ok(())
}
