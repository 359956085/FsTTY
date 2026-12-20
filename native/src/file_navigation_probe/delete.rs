use super::*;
use fstty_core::file_edit::Operation;
pub(super) fn menu(ui: &NativeWindow) {
    let row = ui.get_files_rows().row_data(0).expect("delete rows");
    ui.invoke_files_context(
        row.path.clone(),
        ui.get_files_token(),
        ui.get_files_panel_x() + 20.,
        170.,
    );
    let all = ui
        .get_file_menu_items()
        .iter()
        .find(|i| i.action == 4)
        .expect("select all");
    ui.invoke_file_menu_action(4, all.token);
    ui.invoke_files_context(
        row.path,
        ui.get_files_token(),
        ui.get_files_panel_x() + 20.,
        170.,
    );
}
impl Driver {
    async fn delete_ready(&self, remaining: i32) -> io::Result<View> {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut previous = None;
        loop {
            let v = self.send(Command::Read).await?;
            let point = (v.save_x.to_bits(), v.save_y.to_bits());
            let stable = previous == Some(point);
            previous = Some(point);
            if v.edit_open
                && v.delete_mode
                && !v.edit_busy
                && v.delete_remaining == remaining
                && v.save_x > 0.
                && v.save_y > 0.
                && stable
            {
                return Ok(v);
            }
            if tokio::time::Instant::now() > end {
                self.send(Command::Capture("delete-settle-failed")).await?;
                return Err(io::Error::other(format!(
                    "delete view did not settle: {v:?}"
                )));
            }
        }
    }
    async fn delete_closed(&self) -> io::Result<View> {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let v = self.send(Command::Read).await?;
            if !v.edit_open && !v.busy {
                return Ok(v);
            }
            if tokio::time::Instant::now() > end {
                return Err(io::Error::other(format!(
                    "delete view did not close: {v:?}"
                )));
            }
        }
    }
}
async fn root(
    f: &Fixture,
    a: &TerminalHandle,
    path: &str,
) -> io::Result<oneshot::Sender<Result<(), fstty_core::models::AppError>>> {
    let (t, op, reply) = f.mutations.next().await?;
    assert_eq!(t.tab, a.id());
    assert_eq!(op, Operation::Delete { path: path.into() });
    Ok(reply)
}
pub(super) async fn scenario(
    d: Driver,
    f: Arc<Fixture>,
    a: TerminalHandle,
    b: TerminalHandle,
    appearance: fstty_core::appearance::AppearanceController,
    controller: fstty_core::file_edit::Controller,
) -> io::Result<()> {
    d.send(Command::Tab(a.id())).await?;
    d.send(Command::Toggle).await?;
    d.settled("/home/A").await?;
    let stale = d.send(Command::DeleteMenu).await?.delete_token;
    assert!(!stale.is_empty());
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    assert!(!d.send(Command::DeleteAction(stale)).await?.edit_open);
    assert!(f.mutations.entries("/home/B").is_empty());
    d.send(Command::Tab(a.id())).await?;
    d.settled("/home/A").await?;
    d.send(Command::DeleteOpen).await?;
    let v = d.delete_ready(3).await?;
    assert_eq!(v.edit_focus, 1);
    assert_eq!(v.delete_rows.len(), 3);
    d.send(Command::Key(true)).await?;
    d.send(Command::Key(false)).await?;
    d.delete_closed().await?;
    assert!(f.mutations.pending_empty());
    d.send(Command::DeleteOpen).await?;
    d.delete_ready(3).await?;
    d.send(Command::HostKey("Escape", false, true)).await?;
    assert!(d.send(Command::Read).await?.edit_open);
    for (i, name) in [
        (0, "delete-system"),
        (1, "delete-light"),
        (2, "delete-dark"),
        (3, "delete-terracotta"),
        (4, "delete-mint"),
        (5, "delete-lavender"),
        (6, "delete-rainbow"),
        (7, "delete-ice"),
    ] {
        d.send(Command::Theme(i)).await?;
        appearance.flush().await.map_err(io::Error::other)?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        d.send(Command::Capture(name)).await?;
    }
    d.delete_ready(3).await?;
    d.send(Command::EditSaveClick).await?;
    let reply = root(&f, &a, "/home/A/original 中文.txt").await?;
    d.send(Command::EditSubmit).await?;
    assert!(f.mutations.pending_empty());
    reply.send(Ok(())).unwrap();
    let reply = root(&f, &a, "/home/A/folder").await?;
    reply
        .send(Err(fstty_core::models::AppError::Sftp(
            "fixture permission denied / partially deleted".into(),
        )))
        .unwrap();
    let reply = root(&f, &a, "/home/A/link").await?;
    reply.send(Ok(())).unwrap();
    let v = d.delete_ready(1).await?;
    assert!(v.edit_can_save && v.delete_rows[1].contains("fixture permission denied"));
    d.send(Command::Capture("delete-partial")).await?;
    d.send(Command::EditFocus(2)).await?;
    d.send(Command::Key(true)).await?;
    d.send(Command::Key(false)).await?;
    let reply = root(&f, &a, "/home/A/folder").await?;
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    reply.send(Ok(())).unwrap();
    controller.wait().await;
    assert!(!d.send(Command::Read).await?.edit_open);
    d.send(Command::Tab(a.id())).await?;
    assert!(!d.delete_ready(0).await?.edit_can_save);
    d.send(Command::Capture("delete-complete")).await?;
    d.send(Command::EditCancel).await?;
    d.delete_closed().await?;
    assert!(f.mutations.entries("/home/A").is_empty());
    f.mutations.reset_delete();
    d.send(Command::Navigate("/home/A")).await?;
    d.settled("/home/A").await?;
    d.send(Command::DeleteOpen).await?;
    d.delete_ready(3).await?;
    d.send(Command::EditSaveClick).await?;
    let reply = root(&f, &a, "/home/A/original 中文.txt").await?;
    d.send(Command::EditCancel).await?;
    let v = d.send(Command::Read).await?;
    assert!(v.edit_open && v.edit_busy && v.delete_stopping);
    d.send(Command::Capture("delete-stopping")).await?;
    reply.send(Ok(())).unwrap();
    d.delete_ready(2).await?;
    assert!(f.mutations.pending_empty());
    d.send(Command::Capture("delete-stopped")).await?;
    d.send(Command::EditSaveClick).await?;
    let reply = root(&f, &a, "/home/A/folder").await?;
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    reply.send(Ok(())).unwrap();
    let reply = root(&f, &a, "/home/A/link").await?;
    reply
        .send(Err(fstty_core::models::AppError::Sftp(
            "fixture late failure".into(),
        )))
        .unwrap();
    controller.wait().await;
    assert!(!d.send(Command::Read).await?.edit_open);
    d.send(Command::Tab(a.id())).await?;
    d.delete_ready(1).await?;
    d.send(Command::Capture("delete-restored")).await?;
    d.send(Command::EditCancel).await?;
    d.delete_closed().await?;
    f.mutations.reset_delete();
    f.mutations.add_long();
    d.send(Command::Navigate("/home/A")).await?;
    d.settled("/home/A").await?;
    d.send(Command::Resize).await?;
    d.send(Command::DeleteOpen).await?;
    d.delete_ready(4).await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    d.send(Command::Capture("delete-narrow")).await?;
    d.send(Command::HostKey("Escape", false, false)).await?;
    d.delete_closed().await?;
    d.send(Command::HostKey("Escape", true, false)).await?;
    assert!(d.send(Command::Read).await?.open);
    assert!(
        f.writes.lock().unwrap().is_empty(),
        "delete keys leaked into Shell"
    );
    println!("Batch delete: compiled confirmation, safe default focus, native save/Enter, partial failures, remaining-only retry, stop/drain, late menu and target isolation, retained results, 8 themes and narrow width passed; remote I/O controlled.");
    Ok(())
}
