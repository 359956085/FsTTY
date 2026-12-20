use super::*;
use fstty_core::file_edit::Operation;
pub(super) fn menu(ui: &NativeWindow, path: &str) {
    ui.invoke_files_context(
        path.into(),
        ui.get_files_token(),
        ui.get_files_panel_x() + 20.,
        170.,
    );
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
    let stale = d
        .send(Command::MoveMenu("/home/A/original 中文.txt"))
        .await?
        .move_token;
    assert!(!stale.is_empty());
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    assert!(!d.send(Command::MoveAction(stale)).await?.edit_open);
    d.send(Command::Tab(a.id())).await?;
    d.settled("/home/A").await?;
    let link = d.send(Command::MoveMenu("/home/A/link")).await?;
    assert!(link.move_token.is_empty());
    d.send(Command::HostKey("Escape", false, false)).await?;
    d.send(Command::MoveOpen("/home/A/original 中文.txt"))
        .await?;
    let v = d.edit_ready("").await?;
    assert!(v.move_mode && v.edit_focused && !v.edit_can_save);
    d.send(Command::EditText("relative")).await?;
    assert!(d.edit_ready("relative").await?.edit_invalid);
    d.send(Command::EditSaveClick).await?;
    assert!(f.mutations.pending_empty());
    d.send(Command::EditReplace("/home/A/./")).await?;
    assert!(!d.edit_ready("/home/A/./").await?.edit_can_save);
    d.send(Command::HostKey("Escape", false, true)).await?;
    assert!(d.send(Command::Read).await?.edit_open);
    d.send(Command::HostKey("Escape", false, false)).await?;
    d.closed().await?;
    assert!(f.mutations.pending_empty());
    d.send(Command::MoveOpen("/home/A/original 中文.txt"))
        .await?;
    d.edit_ready("").await?;
    d.send(Command::EditText("/out/中文 archive")).await?;
    assert!(d.edit_ready("/out/中文 archive").await?.edit_can_save);
    for (i, name) in [
        (0, "move-system"),
        (1, "move-light"),
        (2, "move-dark"),
        (3, "move-terracotta"),
        (4, "move-mint"),
        (5, "move-lavender"),
        (6, "move-rainbow"),
        (7, "move-ice"),
    ] {
        d.send(Command::Theme(i)).await?;
        tokio::time::timeout(Duration::from_secs(5), appearance.flush())
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::other)?;
        d.edit_ready("/out/中文 archive").await?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        d.send(Command::Capture(name)).await?;
    }
    d.send(Command::EditSaveClick).await?;
    let (t, op, reply) = f.mutations.next().await?;
    assert_eq!(t.tab, a.id());
    assert_eq!(
        op,
        Operation::Move {
            path: "/home/A/original 中文.txt".into(),
            destination: "/out/中文 archive".into()
        }
    );
    d.send(Command::EditSubmit).await?;
    d.send(Command::EditCancel).await?;
    assert!(d.send(Command::Read).await?.edit_busy);
    assert!(f.mutations.pending_empty());
    d.send(Command::Capture("move-busy")).await?;
    reply
        .send(Err(fstty_core::models::AppError::Conflict(
            "fixture target exists".into(),
        )))
        .unwrap();
    let v = d.edit_ready("/out/中文 archive").await?;
    assert!(v.edit_error.contains("fixture target exists"));
    d.send(Command::Capture("move-conflict")).await?;
    d.send(Command::EditReplace("/out/./")).await?;
    d.edit_ready("/out/./").await?;
    d.send(Command::Key(true)).await?;
    d.send(Command::Key(false)).await?;
    let (t, op, reply) = f.mutations.next().await?;
    assert_eq!(t.tab, a.id());
    assert_eq!(
        op,
        Operation::Move {
            path: "/home/A/original 中文.txt".into(),
            destination: "/out".into()
        }
    );
    d.send(Command::Tab(b.id())).await?;
    d.settled("/home/B").await?;
    reply.send(Ok(())).unwrap();
    controller.wait().await;
    assert!(!d.send(Command::Read).await?.edit_open);
    d.send(Command::Tab(a.id())).await?;
    d.closed().await?;
    assert!(!f
        .mutations
        .entries("/home/A")
        .iter()
        .any(|e| e.name == "original 中文.txt"));
    d.send(Command::Navigate("/out")).await?;
    d.settled("/out").await?;
    assert!(f
        .mutations
        .entries("/out")
        .iter()
        .any(|e| e.name == "original 中文.txt"));
    d.send(Command::Capture("move-complete")).await?;
    d.send(Command::Navigate("/home/A")).await?;
    d.settled("/home/A").await?;
    d.send(Command::MoveOpen("/home/A/folder")).await?;
    d.edit_ready("").await?;
    d.send(Command::EditText("/home/A/folder/sub")).await?;
    assert!(d.edit_ready("/home/A/folder/sub").await?.edit_invalid);
    d.send(Command::EditReplace("/out")).await?;
    d.edit_ready("/out").await?;
    d.send(Command::EditSaveClick).await?;
    let (_, op, reply) = f.mutations.next().await?;
    assert_eq!(
        op,
        Operation::Move {
            path: "/home/A/folder".into(),
            destination: "/out".into()
        }
    );
    reply.send(Ok(())).unwrap();
    d.closed().await?;
    assert!(f
        .mutations
        .entries("/out/folder")
        .iter()
        .any(|e| e.name == ".hidden"));
    d.send(Command::Resize).await?;
    d.send(Command::Navigate("/out")).await?;
    d.settled("/out").await?;
    d.send(Command::MoveOpen("/out/original 中文.txt")).await?;
    d.edit_ready("").await?;
    d.send(Command::EditText(
        "/very long 中文 destination directory with spaces/another long component/final",
    ))
    .await?;
    d.edit_ready("/very long 中文 destination directory with spaces/another long component/final")
        .await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    d.send(Command::Capture("move-narrow")).await?;
    d.send(Command::EditCancel).await?;
    d.closed().await?;
    assert!(
        f.writes.lock().unwrap().is_empty(),
        "move inputs leaked into Shell"
    );
    assert!(f.mutations.pending_empty());
    println!("Move: compiled path typing/save click/Enter, no-op and subtree validation, link exclusion, conflict/retry, single write, stale menu/cross-tab completion, directory contents and 8 themes/narrow view passed; remote I/O controlled.");
    Ok(())
}
