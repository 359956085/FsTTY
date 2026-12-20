//! Exercise the interval between showing an upload conflict and accepting it.
use super::*;
use fstty_core::{
    file_tasks::{Operation, Store},
    remote_browser::Target,
};

const DEST: &str = "/out/upload/sub/one.txt";

fn node(mode: u32, bytes: &[u8]) -> Node {
    Node {
        mode,
        bytes: bytes.to_vec(),
    }
}

enum Change {
    None,
    LocalLink,
    RemoteLink(&'static str),
    MissingParent,
}

async fn check(change: Change) {
    let f = Fixture::new().await;
    let host = f.native_host();
    let source = f.directory.join("upload");
    tokio::fs::create_dir_all(source.join("sub")).await.unwrap();
    tokio::fs::write(source.join("sub/one.txt"), b"selected")
        .await
        .unwrap();
    {
        let mut fs = f.fs.lock().unwrap();
        for path in ["/out/upload", "/out/upload/sub"] {
            fs.entries.insert(path.into(), node(0o040755, b""));
        }
        fs.entries.insert(DEST.into(), node(0o100644, b"original"));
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
                paths: vec![source.to_string_lossy().into_owned()],
            },
        )
        .await
        .unwrap();
    let conflict = time::timeout(
        Duration::from_secs(8),
        rx.wait_for(|s| s.state == TransferJobState::WaitingForConflict),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    assert_eq!(conflict.file_name, "upload/sub/one.txt");
    match change {
        Change::None => {}
        Change::LocalLink => {
            let other = f.directory.join("other");
            tokio::fs::create_dir_all(other.join("sub")).await.unwrap();
            tokio::fs::write(other.join("sub/one.txt"), b"different")
                .await
                .unwrap();
            tokio::fs::rename(&source, f.directory.join("saved"))
                .await
                .unwrap();
            #[cfg(windows)]
            {
                // A junction works without Developer Mode. Both names are fixed
                // siblings inside the disposable fixture directory.
                use std::os::windows::process::CommandExt;
                let status = std::process::Command::new("cmd.exe")
                    .current_dir(&f.directory)
                    .args(["/d", "/c", "mklink", "/J", "upload", "other"])
                    .creation_flags(0x08000000)
                    .output()
                    .unwrap()
                    .status;
                assert!(status.success());
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(&other, &source).unwrap();
            assert_eq!(
                tokio::fs::read(source.join("sub/one.txt")).await.unwrap(),
                b"different"
            );
        }
        Change::RemoteLink(path) => {
            // Keep deeper entries addressable to catch clients checking just the leaf.
            let mut fs = f.fs.lock().unwrap();
            fs.follow_stat_links = true;
            let target: &[u8] = if path == DEST {
                b"/tree/one.txt"
            } else {
                b"/tree"
            };
            fs.entries.insert(path.into(), node(0o120777, target));
        }
        Change::MissingParent => {
            f.fs.lock().unwrap().entries.remove("/out/upload/sub");
        }
    }
    let id = conflict.job_id;
    host.control(
        id.clone(),
        Some((
            conflict.conflict_id.unwrap(),
            TransferConflictDecision::Overwrite,
        )),
    )
    .await
    .unwrap();
    let done = time::timeout(
        Duration::from_secs(8),
        rx.wait_for(|s| s.state.is_terminal()),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    host.acknowledge(id).await.unwrap();
    drop(host);
    let fs = f.fs.clone();
    f.close().await;

    let fs = fs.lock().unwrap();
    assert_eq!(
        (
            done.batch_index,
            done.batch_total,
            done.details.processed_items
        ),
        (1, 1, 3)
    );
    assert_eq!((done.active_count, done.queued_count), (0, 0));
    assert!(!fs
        .entries
        .keys()
        .any(|path| path.ends_with(".part") || path.ends_with(".bak")));
    if matches!(change, Change::None) {
        assert_eq!((done.uploaded, done.failed), (1, 0));
        assert_eq!(fs.entries[DEST].bytes, b"selected");
    } else {
        assert_eq!((done.uploaded, done.failed), (0, 1));
        assert!(done.message.is_some());
        assert_eq!(fs.followed_links, 0);
        if matches!(change, Change::RemoteLink(DEST)) {
            assert_eq!(fs.entries[DEST].mode, 0o120777);
            assert_eq!(fs.entries[DEST].bytes, b"/tree/one.txt");
            assert_eq!(fs.entries["/tree/one.txt"].bytes, b"one\0\xff");
        } else {
            assert_eq!(fs.entries[DEST].bytes, b"original");
        }
        assert!(fs.removed.is_empty());
        if matches!(change, Change::MissingParent) {
            assert!(!fs.entries.contains_key("/out/upload/sub"));
        }
    }
}

#[tokio::test]
async fn overwrite_still_works_for_unchanged_directories() {
    check(Change::None).await;
}

#[tokio::test]
async fn overwrite_rejects_replaced_local_upload_root() {
    check(Change::LocalLink).await;
}

#[tokio::test]
async fn overwrite_checks_the_leaf_without_following_a_remote_link() {
    check(Change::RemoteLink(DEST)).await;
}

#[tokio::test]
async fn overwrite_rejects_replaced_remote_base() {
    check(Change::RemoteLink("/out")).await;
}

#[tokio::test]
async fn overwrite_rejects_link_above_remote_parent() {
    check(Change::RemoteLink("/out/upload")).await;
}

#[tokio::test]
async fn overwrite_does_not_recreate_missing_remote_parent() {
    check(Change::MissingParent).await;
}
