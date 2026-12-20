//! Download confirmation belongs to the observed file, not a reusable pathname.
use super::*;
use fstty_core::{
    file_tasks::{Operation, Store},
    remote_browser::Target,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    BeforeApproval,
    DuringRead,
    Removed,
    Edited,
    BackupCollision,
    LateFile,
    #[cfg(windows)]
    Locked,
}

// Preserve both size and modification time so the identity check is essential.
fn replace_with_matching_metadata(path: &std::path::Path, saved: &std::path::Path) {
    let old = std::fs::metadata(path).unwrap();
    let modified = old.modified().unwrap();
    std::fs::rename(path, saved).unwrap();
    std::fs::write(path, b"replaced").unwrap();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let new = std::fs::metadata(path).unwrap();
    assert_eq!(old.len(), new.len());
    assert_eq!(modified, new.modified().unwrap());
}

async fn exercise(batch: bool, change: Change) {
    let f = Fixture::new().await;
    let host = f.native_host();
    let path = f.directory.join("one.txt");
    let saved = f.directory.join("saved");
    if change != Change::LateFile {
        tokio::fs::write(&path, b"original").await.unwrap();
    }
    let reading = CancellationToken::new();
    let release = CancellationToken::new();
    if change == Change::BeforeApproval {
        release.cancel();
    }
    f.fs.lock().unwrap().read_gate = Some((reading.clone(), release.clone()));
    let remote = "/tree/one.txt";
    let op = if batch {
        Operation::DownloadBatch {
            remote_paths: vec![remote.into()],
            local_directory: f.directory.to_string_lossy().into_owned(),
        }
    } else {
        Operation::Download {
            remote_path: remote.into(),
            local_path: path.to_string_lossy().into_owned(),
        }
    };
    let mut rx = host
        .start(
            Target {
                tab: Uuid::new_v4(),
                generation: 1,
                connection: f.connection.clone(),
            },
            op,
        )
        .await
        .unwrap();
    let id = rx.borrow().job_id.clone();
    if change != Change::LateFile {
        let initial = time::timeout(
            Duration::from_secs(5),
            rx.wait_for(|s| s.state == TransferJobState::WaitingForConflict),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        if change == Change::BeforeApproval {
            replace_with_matching_metadata(&path, &saved);
        }
        host.control(
            id.clone(),
            Some((
                initial.conflict_id.unwrap(),
                TransferConflictDecision::Overwrite,
            )),
        )
        .await
        .unwrap();
    }
    let mut backup = None;
    #[cfg(windows)]
    let mut lock = None;
    if change != Change::BeforeApproval {
        time::timeout(Duration::from_secs(5), reading.cancelled())
            .await
            .unwrap();
        match change {
            Change::DuringRead => replace_with_matching_metadata(&path, &saved),
            Change::Removed => tokio::fs::rename(&path, &saved).await.unwrap(),
            #[cfg(windows)]
            Change::Locked => {
                use std::os::windows::fs::OpenOptionsExt;
                use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
                lock = Some(
                    std::fs::File::options()
                        .read(true)
                        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                        .open(&path)
                        .unwrap(),
                );
            }
            Change::Edited => tokio::fs::write(&path, b"edited by another program")
                .await
                .unwrap(),
            Change::LateFile => tokio::fs::write(&path, b"arrived").await.unwrap(),
            Change::BackupCollision => {
                let part = std::fs::read_dir(&f.directory)
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .find(|p| p.extension().is_some_and(|x| x == "part"))
                    .unwrap();
                let taken = part.with_extension("bak");
                tokio::fs::write(&taken, b"unrelated").await.unwrap();
                backup = Some(taken);
            }
            Change::BeforeApproval => unreachable!(),
        }
        release.cancel();
    }
    if change == Change::LateFile {
        let conflict = time::timeout(
            Duration::from_secs(5),
            rx.wait_for(|s| {
                s.state == TransferJobState::WaitingForConflict || s.state.is_terminal()
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        assert_eq!(conflict.state, TransferJobState::WaitingForConflict);
    }
    let done = f.complete(&id, TransferConflictDecision::Skip).await;
    let observed = time::timeout(
        Duration::from_secs(5),
        rx.wait_for(|s| s.state.is_terminal()),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    host.acknowledge(id).await.unwrap();
    drop(host);
    #[cfg(windows)]
    drop(lock);
    let contents = tokio::fs::read(&path).await.ok();
    let saved_contents = tokio::fs::read(&saved).await.ok();
    let unrelated = if let Some(p) = backup {
        tokio::fs::read(p).await.ok()
    } else {
        None
    };
    let clean = std::fs::read_dir(&f.directory)
        .unwrap()
        .all(|e| e.unwrap().path().extension().is_none_or(|x| x != "part"));
    f.close().await;
    assert!(clean);
    assert_eq!((done.active_count, done.queued_count), (0, 0));
    assert_eq!(observed.message, done.message);
    assert_eq!(observed.state, done.state);
    match change {
        #[cfg(windows)]
        Change::Locked => {
            assert_eq!(
                (done.state, done.downloaded, done.failed),
                (TransferJobState::Failed, 0, 1)
            );
            assert!(done.message.unwrap().contains("无法提交本地文件"));
            assert_eq!(contents.unwrap(), b"original");
        }
        Change::BackupCollision => {
            assert_eq!((done.downloaded, done.failed), (1, 0));
            assert_eq!(unrelated.unwrap(), b"unrelated");
            assert_eq!(contents.unwrap(), b"one\0\xff");
        }
        Change::LateFile => {
            assert_eq!((done.downloaded, done.failed, done.skipped), (0, 0, 1));
            assert_eq!(contents.unwrap(), b"arrived");
        }
        _ => {
            assert_eq!(
                (done.state, done.downloaded, done.failed),
                (TransferJobState::Failed, 0, 1)
            );
            assert_eq!(reading.is_cancelled(), change != Change::BeforeApproval);
            if change == Change::Edited {
                assert_eq!(contents.unwrap(), b"edited by another program");
            } else {
                assert_eq!(saved_contents.unwrap(), b"original");
                if change == Change::Removed {
                    assert!(contents.is_none());
                } else {
                    assert_eq!(contents.unwrap(), b"replaced");
                }
            }
        }
    }
}

#[tokio::test]
async fn approval_is_bound_to_the_file_shown_before_confirmation() {
    exercise(false, Change::BeforeApproval).await;
}
#[tokio::test]
async fn batch_approval_is_bound_to_the_file_shown_before_confirmation() {
    exercise(true, Change::BeforeApproval).await;
}
#[tokio::test]
async fn replacement_during_download_survives_commit() {
    exercise(false, Change::DuringRead).await;
}
#[tokio::test]
async fn batch_does_not_recreate_a_removed_file() {
    exercise(true, Change::Removed).await;
}
#[tokio::test]
async fn in_place_edit_survives_commit() {
    exercise(true, Change::Edited).await;
}
#[tokio::test]
async fn overwrite_never_claims_an_unrelated_backup() {
    exercise(false, Change::BackupCollision).await;
}
#[tokio::test]
#[cfg(windows)]
async fn sharing_violation_preserves_the_original_and_cleans_the_part() {
    exercise(false, Change::Locked).await;
}
#[tokio::test]
async fn new_file_at_commit_still_offers_skip() {
    exercise(true, Change::LateFile).await;
}
