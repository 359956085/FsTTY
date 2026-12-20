//! Cancel after the destination has changed but before the worker accounts for it.
use super::*;
use fstty_core::{
    file_tasks::{Operation, Store},
    remote_browser::Target,
};
use tokio_util::sync::CancellationToken;

fn target(f: &Fixture) -> Target {
    Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    }
}

async fn terminal_summary(
    f: &Fixture,
    rx: &mut tokio::sync::watch::Receiver<TransferJobSummary>,
) -> TransferJobSummary {
    let observed = time::timeout(
        Duration::from_secs(5),
        rx.wait_for(|s| s.state.is_terminal()),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    let stored = f.service.summaries().await.pop().unwrap();
    assert_eq!(observed.state, stored.state);
    assert_eq!(
        (observed.uploaded, observed.downloaded),
        (stored.uploaded, stored.downloaded)
    );
    observed
}

async fn upload_during_cleanup(count: usize) {
    let f = Fixture::new().await;
    let host = f.native_host();
    let committed = CancellationToken::new();
    let release = CancellationToken::new();
    let mut paths = Vec::new();
    for i in 0..count {
        let file = f.directory.join(i.to_string());
        tokio::fs::write(&file, b"saved").await.unwrap();
        paths.push(file.to_string_lossy().into_owned());
        f.fs.lock().unwrap().entries.insert(
            format!("/out/{i}"),
            Node {
                mode: 0o100644,
                bytes: b"original".to_vec(),
            },
        );
    }
    // The SFTP server has renamed the new file and removed the backup,
    // but has not yet acknowledged the removal.
    f.fs.lock().unwrap().remove_gate = Some((committed.clone(), release.clone()));
    let mut rx = host
        .start(
            target(&f),
            Operation::Upload {
                directory: "/out".into(),
                paths,
            },
        )
        .await
        .unwrap();
    let conflict = time::timeout(
        Duration::from_secs(5),
        rx.wait_for(|s| s.state == TransferJobState::WaitingForConflict),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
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
    time::timeout(Duration::from_secs(5), committed.cancelled())
        .await
        .unwrap();
    host.control(id.clone(), None).await.unwrap();
    release.cancel();
    let done = terminal_summary(&f, &mut rx).await;
    host.acknowledge(id).await.unwrap();
    drop(host);
    let fs = f.fs.clone();
    f.close().await;
    let fs = fs.lock().unwrap();
    for i in 0..count {
        let expected: &[u8] = if i.to_string() == conflict.file_name {
            b"saved"
        } else {
            b"original"
        };
        assert_eq!(fs.entries[&format!("/out/{i}")].bytes, expected);
    }
    assert!(!fs
        .entries
        .keys()
        .any(|p| p.ends_with(".part") || p.ends_with(".bak")));
    assert_eq!(
        (done.uploaded, done.details.processed_items, done.failed),
        (1, 1, 0)
    );
    assert_eq!((done.active_count, done.queued_count), (0, 0));
    assert_eq!(
        done.state,
        if count == 1 {
            TransferJobState::Completed
        } else {
            TransferJobState::Cancelled
        }
    );
}

#[tokio::test]
async fn cancel_during_backup_cleanup_counts_committed_upload_and_stops_next_file() {
    upload_during_cleanup(2).await;
}

#[tokio::test]
async fn cancel_after_last_upload_commit_does_not_undo_completion() {
    upload_during_cleanup(1).await;
}

async fn cancel_after_rename(batch: bool, pending: bool) {
    let f = Fixture::new().await;
    let host = f.native_host();
    let reading = CancellationToken::new();
    let release = CancellationToken::new();
    f.fs.lock().unwrap().read_gate = Some((reading.clone(), release.clone()));
    let file = f.directory.join("one.txt");
    let remote_path = "/tree/one.txt".to_owned();
    let op = if batch {
        let mut remote_paths = vec![remote_path];
        if pending {
            tokio::fs::write(f.directory.join(".hidden"), b"original")
                .await
                .unwrap();
            remote_paths.push("/tree/.hidden".into());
        }
        Operation::DownloadBatch {
            remote_paths,
            local_directory: f.directory.to_string_lossy().into_owned(),
        }
    } else {
        Operation::Download {
            remote_path,
            local_path: file.to_string_lossy().into_owned(),
        }
    };
    let mut rx = host.start(target(&f), op).await.unwrap();
    let id = rx.borrow().job_id.clone();
    time::timeout(Duration::from_secs(5), async {
        reading.cancelled().await;
        if pending {
            rx.wait_for(|s| s.state == TransferJobState::WaitingForConflict)
                .await
                .unwrap();
        }
        // Hold only deregistration. The download can flush and rename but cannot
        // yet return to the job. Observe real cancellation before unlocking.
        let transfers = f.manager.inner.transfers.lock().await;
        let cancelled = transfers.values().next().unwrap().cancelled.clone();
        release.cancel();
        while !file.exists() {
            time::sleep(Duration::from_millis(2)).await;
        }
        let cancel = host.control(id.clone(), None);
        let unlock = async {
            cancelled.cancelled().await;
            drop(transfers);
        };
        let (result, ()) = tokio::join!(cancel, unlock);
        result.unwrap();
    })
    .await
    .unwrap();
    let done = terminal_summary(&f, &mut rx).await;
    host.acknowledge(id).await.unwrap();
    let saved = tokio::fs::read(file).await.unwrap();
    if pending {
        assert_eq!(
            tokio::fs::read(f.directory.join(".hidden")).await.unwrap(),
            b"original"
        );
    }
    drop(host);
    f.close().await;
    assert_eq!(saved, b"one\0\xff");
    assert_eq!(
        (done.downloaded, done.failed, done.transferred_bytes),
        (1, 0, 5)
    );
    assert_eq!((done.active_count, done.queued_count), (0, 0));
    if batch {
        assert_eq!((done.batch_index, done.details.processed_items), (1, 1));
    }
    assert_eq!(
        done.state,
        if pending {
            TransferJobState::Cancelled
        } else {
            TransferJobState::Completed
        }
    );
}

#[tokio::test]
async fn single_download_commit_wins_over_late_cancellation() {
    cancel_after_rename(false, false).await;
}

#[tokio::test]
async fn final_batch_download_commit_wins_over_late_cancellation() {
    cancel_after_rename(true, false).await;
}

#[tokio::test]
async fn interrupted_batch_counts_only_the_committed_download() {
    cancel_after_rename(true, true).await;
}
