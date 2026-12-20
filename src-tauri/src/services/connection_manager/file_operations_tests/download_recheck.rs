//! Pause before overwrite or before the last read and change the selected path.
use super::*;
use fstty_core::{
    file_tasks::{Operation, Store},
    remote_browser::Target,
};
use tokio_util::sync::CancellationToken;

enum Change {
    LocalLink,
    MissingDirectory,
    RemoteLink,
    DirectoryDuringRead,
    ExistingDirectory,
}

enum Selection {
    Single,
    FileBatch,
    Folder,
}

async fn check(selection: Selection, change: Change) {
    let f = Fixture::new().await;
    let host = f.native_host();
    let folder = f.directory.join("out");
    let path = folder.join("one.txt");
    let saved = f.directory.join("saved");
    let other = f.directory.join("other");
    tokio::fs::create_dir(&folder).await.unwrap();
    tokio::fs::create_dir(&other).await.unwrap();
    tokio::fs::write(other.join("one.txt"), b"unrelated")
        .await
        .unwrap();
    if matches!(change, Change::ExistingDirectory) {
        tokio::fs::create_dir(&path).await.unwrap();
    } else {
        tokio::fs::write(&path, b"original").await.unwrap();
    }
    let reading = CancellationToken::new();
    let release = CancellationToken::new();
    if !matches!(change, Change::DirectoryDuringRead) {
        release.cancel();
    }
    let remote = "/out/one.txt";
    {
        let mut fs = f.fs.lock().unwrap();
        fs.read_gate = Some((reading.clone(), release.clone()));
        fs.entries.insert(
            remote.into(),
            Node {
                mode: 0o100644,
                bytes: b"new".to_vec(),
            },
        );
    }
    let op = match selection {
        Selection::Single => Operation::Download {
            remote_path: remote.into(),
            local_path: path.to_string_lossy().into_owned(),
        },
        Selection::FileBatch => Operation::DownloadBatch {
            remote_paths: vec![remote.into()],
            local_directory: folder.to_string_lossy().into_owned(),
        },
        Selection::Folder => Operation::DownloadBatch {
            remote_paths: vec!["/out".into()],
            local_directory: f.directory.to_string_lossy().into_owned(),
        },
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
    let initial = time::timeout(
        Duration::from_secs(8),
        rx.wait_for(|s| s.state.is_terminal() || s.state == TransferJobState::WaitingForConflict),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    let id = initial.job_id;
    let prompted = initial.state == TransferJobState::WaitingForConflict;
    if prompted {
        match change {
            Change::LocalLink | Change::MissingDirectory => {
                tokio::fs::rename(&folder, &saved).await.unwrap();
                if matches!(change, Change::LocalLink) {
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        assert!(std::process::Command::new("cmd.exe")
                            .current_dir(&f.directory)
                            .args(["/d", "/c", "mklink", "/J", "out", "other"])
                            .creation_flags(0x08000000)
                            .output()
                            .unwrap()
                            .status
                            .success());
                    }
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(&other, &folder).unwrap();
                    assert_eq!(tokio::fs::read(&path).await.unwrap(), b"unrelated");
                }
            }
            Change::RemoteLink => {
                // A request for the child would still succeed on this server.
                f.fs.lock().unwrap().entries.insert(
                    "/out".into(),
                    Node {
                        mode: 0o120777,
                        bytes: b"/tree".to_vec(),
                    },
                );
            }
            Change::DirectoryDuringRead | Change::ExistingDirectory => {}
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
    if matches!(change, Change::DirectoryDuringRead) {
        time::timeout(Duration::from_secs(5), reading.cancelled())
            .await
            .unwrap();
        tokio::fs::rename(&path, &saved).await.unwrap();
        tokio::fs::create_dir(&path).await.unwrap();
        tokio::fs::write(path.join("keep"), b"keep").await.unwrap();
        release.cancel();
    }
    let done = f.complete(&id, TransferConflictDecision::Cancel).await;
    host.acknowledge(id).await.unwrap();
    drop(host);
    let intact = match change {
        Change::LocalLink | Change::MissingDirectory => {
            tokio::fs::read(saved.join("one.txt")).await.unwrap() == b"original"
                && tokio::fs::read(other.join("one.txt")).await.unwrap() == b"unrelated"
                && (matches!(change, Change::LocalLink) || !folder.exists())
        }
        Change::DirectoryDuringRead => {
            path.is_dir()
                && tokio::fs::read(path.join("keep")).await.unwrap() == b"keep"
                && tokio::fs::read(&saved).await.unwrap() == b"original"
        }
        Change::ExistingDirectory => path.is_dir(),
        Change::RemoteLink => tokio::fs::read(&path).await.unwrap() == b"original",
    };
    let clean = [&folder, &other]
        .iter()
        .filter(|dir| dir.exists())
        .all(|dir| {
            std::fs::read_dir(dir).unwrap().all(|e| {
                !e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".fstty-")
            })
        });
    f.close().await;
    assert_eq!(prompted, !matches!(change, Change::ExistingDirectory));
    assert_eq!((done.downloaded, done.failed), (0, 1));
    assert_eq!((done.queued_count, done.active_count), (0, 0));
    assert!(done.message.is_some());
    assert_eq!(
        reading.is_cancelled(),
        matches!(change, Change::DirectoryDuringRead)
    );
    assert!(intact && clean);
}

#[tokio::test]
async fn save_as_rejects_a_replaced_local_directory() {
    check(Selection::Single, Change::LocalLink).await;
}

#[tokio::test]
async fn folder_retry_does_not_recreate_a_missing_directory() {
    check(Selection::Folder, Change::MissingDirectory).await;
}

#[tokio::test]
async fn save_as_rechecks_the_remote_directory() {
    check(Selection::Single, Change::RemoteLink).await;
}

#[tokio::test]
async fn a_batch_of_files_rechecks_the_remote_directory() {
    check(Selection::FileBatch, Change::RemoteLink).await;
}

#[tokio::test]
async fn overwrite_never_moves_a_directory_to_the_backup_path() {
    check(Selection::Single, Change::DirectoryDuringRead).await;
}

#[tokio::test]
async fn directory_conflicts_do_not_offer_file_overwrite() {
    check(Selection::Folder, Change::ExistingDirectory).await;
}
