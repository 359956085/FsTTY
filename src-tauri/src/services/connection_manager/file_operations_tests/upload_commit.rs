//! Mutate the destination after SFTP OPEN but before the client commits its part.
use super::*;
use fstty_core::{
    file_tasks::{Operation, Store},
    remote_browser::Target,
};
use tokio_util::sync::CancellationToken;

const DEST: &str = "/out/one.txt";

fn node(mode: u32, bytes: &[u8]) -> Node {
    Node {
        mode,
        bytes: bytes.to_vec(),
    }
}

enum Change {
    Folder,
    Link,
    NewFile(TransferConflictDecision),
    CleanupDenied,
    Removed,
    CancelDuringRecheck,
}

async fn exercise(change: Change) {
    let f = Fixture::new().await;
    let host = f.native_host();
    let path = f.directory.join("one.txt");
    tokio::fs::write(&path, b"uploaded").await.unwrap();
    let writing = CancellationToken::new();
    let release = CancellationToken::new();
    let overwrite = !matches!(change, Change::NewFile(_));
    {
        let mut fs = f.fs.lock().unwrap();
        fs.write_gate = Some((writing.clone(), release.clone()));
        fs.follow_stat_links = true;
        if overwrite {
            fs.entries.insert(DEST.into(), node(0o100644, b"original"));
        }
    }
    let mut rx = host
        .start(
            Target {
                tab: Uuid::new_v4(),
                generation: 1,
                connection: f.connection.clone(),
            },
            Operation::Upload {
                directory: "/out".into(),
                paths: vec![path.to_string_lossy().into_owned()],
            },
        )
        .await
        .unwrap();
    let id = rx.borrow().job_id.clone();
    if overwrite {
        let conflict = time::timeout(
            Duration::from_secs(5),
            rx.wait_for(|s| s.state == TransferJobState::WaitingForConflict),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        host.control(
            id.clone(),
            Some((
                conflict.conflict_id.unwrap(),
                TransferConflictDecision::Overwrite,
            )),
        )
        .await
        .unwrap();
    }
    time::timeout(Duration::from_secs(5), writing.cancelled())
        .await
        .unwrap();
    let checking = CancellationToken::new();
    let allow_check = CancellationToken::new();
    {
        let mut fs = f.fs.lock().unwrap();
        match change {
            Change::Removed => {
                fs.entries.remove(DEST);
            }
            Change::Folder => {
                fs.entries.insert(DEST.into(), node(0o040755, b""));
                fs.entries
                    .insert(format!("{DEST}/keep"), node(0o100644, b"keep"));
            }
            Change::Link | Change::CleanupDenied => {
                fs.entries
                    .insert(DEST.into(), node(0o120777, b"/tree/one.txt"));
                fs.deny_remove = matches!(change, Change::CleanupDenied);
            }
            Change::NewFile(_) => {
                fs.entries
                    .insert(DEST.into(), node(0o100644, b"new arrival"));
            }
            Change::CancelDuringRecheck => {
                fs.lstat_gate = Some((DEST.into(), checking.clone(), allow_check.clone()));
            }
        }
    }
    release.cancel();
    if matches!(change, Change::CancelDuringRecheck) {
        time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                _ = checking.cancelled() => host.control(id.clone(), None).await.unwrap(),
                _ = rx.wait_for(|s|s.state.is_terminal()) => {}
            }
        })
        .await
        .unwrap();
        allow_check.cancel();
    }
    let state = time::timeout(
        Duration::from_secs(5),
        rx.wait_for(|s| s.state.is_terminal() || s.state == TransferJobState::WaitingForConflict),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    let prompted = state.state == TransferJobState::WaitingForConflict;
    let clean_at_prompt = !f
        .fs
        .lock()
        .unwrap()
        .entries
        .keys()
        .any(|k| k.ends_with(".part"));
    let decision = match change {
        Change::NewFile(decision) => decision,
        _ => TransferConflictDecision::Cancel,
    };
    let done = f.complete(&id, decision).await;
    host.acknowledge(id).await.unwrap();
    drop(host);
    let fs = f.fs.clone();
    f.close().await;
    let fs = fs.lock().unwrap();
    assert_eq!(prompted, matches!(change, Change::NewFile(_)));
    assert_eq!(
        (
            done.batch_index,
            done.batch_total,
            done.queued_count,
            done.active_count
        ),
        (1, 1, 0, 0)
    );
    assert_eq!(fs.followed_links, 0);
    assert_eq!(fs.entries["/tree/one.txt"].bytes, b"one\0\xff");
    match change {
        Change::Removed => {
            assert_eq!(
                (done.state, done.failed, done.uploaded),
                (TransferJobState::Failed, 1, 0)
            );
            assert!(!fs.entries.contains_key(DEST));
            assert!(done.message.unwrap().contains("远程原文件已消失"));
        }
        Change::Folder | Change::Link | Change::CleanupDenied => {
            assert_eq!(
                (done.state, done.failed, done.uploaded),
                (TransferJobState::Failed, 1, 0)
            );
            if matches!(change, Change::Folder) {
                assert_eq!(fs.entries[DEST].mode, 0o040755);
                assert_eq!(fs.entries[&format!("{DEST}/keep")].bytes, b"keep");
            } else {
                assert_eq!(fs.entries[DEST].mode, 0o120777);
                assert_eq!(fs.entries[DEST].bytes, b"/tree/one.txt");
            }
            if matches!(change, Change::CleanupDenied) {
                assert!(done.message.unwrap().contains("远程临时文件清理未确认"));
            }
        }
        Change::NewFile(decision) => {
            assert!(clean_at_prompt);
            assert_eq!(done.failed, 0);
            match decision {
                TransferConflictDecision::Overwrite => {
                    assert_eq!(done.uploaded, 1);
                    assert_eq!(fs.entries[DEST].bytes, b"uploaded");
                }
                TransferConflictDecision::Skip => {
                    assert_eq!(done.skipped, 1);
                    assert_eq!(fs.entries[DEST].bytes, b"new arrival");
                }
                TransferConflictDecision::Cancel => {
                    assert_eq!(done.state, TransferJobState::Cancelled);
                    assert_eq!(fs.entries[DEST].bytes, b"new arrival");
                }
            }
        }
        Change::CancelDuringRecheck => {
            assert!(checking.is_cancelled());
            assert_eq!(
                (done.state, done.uploaded, done.failed),
                (TransferJobState::Cancelled, 0, 0)
            );
            assert_eq!(fs.entries[DEST].bytes, b"original");
        }
    }
    assert!(!fs.entries.keys().any(|k| k.ends_with(".bak")));
    assert_eq!(
        fs.entries.keys().filter(|k| k.ends_with(".part")).count(),
        usize::from(matches!(change, Change::CleanupDenied))
    );
}

#[tokio::test]
async fn removed_target_is_not_recreated_by_an_overwrite() {
    exercise(Change::Removed).await;
}

#[tokio::test]
async fn preserves_a_nonempty_directory_before_commit() {
    exercise(Change::Folder).await;
}

#[tokio::test]
async fn preserves_a_link_without_following_it_before_commit() {
    exercise(Change::Link).await;
}

#[tokio::test]
async fn late_conflict_can_overwrite_after_confirmation() {
    exercise(Change::NewFile(TransferConflictDecision::Overwrite)).await;
}

#[tokio::test]
async fn late_conflict_can_skip() {
    exercise(Change::NewFile(TransferConflictDecision::Skip)).await;
}

#[tokio::test]
async fn late_conflict_can_cancel() {
    exercise(Change::NewFile(TransferConflictDecision::Cancel)).await;
}

#[tokio::test]
async fn failed_recheck_reports_denied_cleanup() {
    exercise(Change::CleanupDenied).await;
}

#[tokio::test]
async fn cancellation_during_the_final_check_prevents_rename() {
    exercise(Change::CancelDuringRecheck).await;
}

#[tokio::test]
async fn temporary_file_must_be_created_exclusively() {
    let f = Fixture::new().await;
    let transfer = Uuid::new_v4().to_string();
    let temp = format!("/out/.fstty-{transfer}.part");
    f.fs.lock()
        .unwrap()
        .entries
        .insert(temp.clone(), node(0o100644, b"unrelated"));
    let path = f.directory.join("one.txt");
    tokio::fs::write(&path, b"uploaded").await.unwrap();
    let result = f
        .manager
        .upload_file(
            &f.connection,
            &transfer,
            path.to_str().unwrap(),
            "/out",
            false,
            crate::event_sink::EventSink::new(|_| Ok(())),
        )
        .await;
    let fs = f.fs.clone();
    f.close().await;
    let fs = fs.lock().unwrap();
    assert!(result.is_err());
    assert_eq!(fs.entries[&temp].bytes, b"unrelated");
    assert!(!fs.entries.contains_key(DEST));
}
