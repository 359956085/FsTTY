//! Overwrite prompts on one connection must not stall the other connections.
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

fn batch(f: &Fixture) -> Operation {
    let mut fs = f.fs.lock().unwrap();
    for i in 0..MAX_CONCURRENT_DOWNLOADS {
        fs.entries.insert(
            format!("/out/{i}"),
            Node {
                mode: 0o100644,
                bytes: vec![i as u8],
            },
        );
    }
    Operation::DownloadBatch {
        remote_paths: vec!["/out".into()],
        local_directory: f.directory.to_string_lossy().into_owned(),
    }
}

async fn check_slots(multiple: bool, cancel_retry: bool) {
    let a = Fixture::new().await;
    let b = Fixture::connect(Some(a.manager.clone()), None).await;
    let host = a.native_host();
    let slots = MAX_CONCURRENT_DOWNLOADS as u32;
    let op = if multiple {
        let dir = a.directory.join("out");
        tokio::fs::create_dir(&dir).await.unwrap();
        for i in 0..slots {
            tokio::fs::write(dir.join(i.to_string()), b"original")
                .await
                .unwrap();
        }
        batch(&a)
    } else {
        let path = a.directory.join("one.txt");
        tokio::fs::write(&path, b"original").await.unwrap();
        Operation::Download {
            remote_path: "/tree/one.txt".into(),
            local_path: path.to_string_lossy().into_owned(),
        }
    };
    let retry_read = CancellationToken::new();
    let ready = CancellationToken::new();
    ready.cancel();
    a.fs.lock().unwrap().read_gate = Some((retry_read.clone(), ready));
    let mut first = host.start(target(&a), op).await.unwrap();
    let waiting = time::timeout(
        Duration::from_secs(5),
        first.wait_for(|s| s.state == TransferJobState::WaitingForConflict && s.queued_count == 0),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    let original = if multiple {
        a.directory.join("out").join(&waiting.file_name)
    } else {
        a.directory.join("one.txt")
    };
    let release = CancellationToken::new();
    b.fs.lock().unwrap().read_gate = Some((CancellationToken::new(), release.clone()));
    let mut second = host.start(target(&b), batch(&b)).await.unwrap();
    let id = second.borrow().job_id.clone();
    let all_started = time::timeout(
        Duration::from_secs(3),
        second.wait_for(|s| s.active_count == slots),
    )
    .await
    .is_ok_and(|s| s.is_ok());
    let active = second.borrow().active_count;
    let first_id = waiting.job_id;
    host.control(
        first_id.clone(),
        Some((
            waiting.conflict_id.unwrap(),
            TransferConflictDecision::Overwrite,
        )),
    )
    .await
    .unwrap();
    // With B now holding every slot, A must queue again before touching the file.
    let queued = time::timeout(
        Duration::from_secs(3),
        first.wait_for(|s| s.queued_count == 1 && s.active_count + s.queued_count == s.batch_total),
    )
    .await
    .is_ok_and(|s| s.is_ok());
    let bypassed_limit = retry_read.is_cancelled();
    let mut cancelled = false;
    if cancel_retry {
        host.control(first_id.clone(), None).await.unwrap();
        cancelled = time::timeout(
            Duration::from_secs(2),
            first.wait_for(|s| s.state == TransferJobState::Cancelled),
        )
        .await
        .is_ok_and(|s| s.is_ok());
    }
    release.cancel();
    let other = b.complete(&id, TransferConflictDecision::Cancel).await;
    let done = a.complete(&first_id, TransferConflictDecision::Skip).await;
    let saved = tokio::fs::read(original).await.unwrap();
    host.acknowledge(first_id).await.unwrap();
    host.acknowledge(id).await.unwrap();
    drop(host);
    b.close().await;
    a.close().await;
    assert!(all_started, "B only started {active} of {slots} downloads");
    assert!(queued);
    assert!(!bypassed_limit);
    assert_eq!((other.downloaded, other.failed), (slots, 0));
    if cancel_retry {
        assert!(cancelled);
        assert!(!retry_read.is_cancelled());
        assert_eq!(saved, b"original");
        assert_eq!(done.downloaded, 0);
    } else {
        assert_eq!(
            (done.state, done.downloaded),
            (TransferJobState::Completed, 1)
        );
        if multiple {
            assert_eq!(done.skipped, slots - 1);
            assert_eq!(saved, vec![waiting.file_name.parse::<u8>().unwrap()]);
        } else {
            assert_eq!(saved, b"one\0\xff");
        }
    }
}

#[tokio::test]
async fn simultaneous_conflicts_release_all_slots_and_overwrite_reacquires_one() {
    check_slots(true, false).await;
}

#[tokio::test]
async fn single_download_does_not_reserve_a_slot_during_confirmation() {
    check_slots(false, false).await;
}

#[tokio::test]
async fn cancelling_an_overwrite_waiting_for_a_slot_preserves_the_original() {
    check_slots(true, true).await;
    check_slots(false, true).await;
}

#[tokio::test]
async fn overwrite_rechecks_the_remote_parent_after_confirmation() {
    let f = Fixture::new().await;
    let host = f.native_host();
    let folder = f.directory.join("out");
    let path = folder.join("one.txt");
    tokio::fs::create_dir(&folder).await.unwrap();
    tokio::fs::write(&path, b"original").await.unwrap();
    f.fs.lock().unwrap().entries.insert(
        "/out/one.txt".into(),
        Node {
            mode: 0o100644,
            bytes: b"new".to_vec(),
        },
    );
    let mut rx = host
        .start(
            target(&f),
            Operation::DownloadBatch {
                remote_paths: vec!["/out".into()],
                local_directory: f.directory.to_string_lossy().into_owned(),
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
    // Keep the child readable so only rechecking the parent can stop this retry.
    f.fs.lock().unwrap().entries.insert(
        "/out".into(),
        Node {
            mode: 0o120777,
            bytes: b"/tree".to_vec(),
        },
    );
    host.control(
        conflict.job_id.clone(),
        Some((
            conflict.conflict_id.unwrap(),
            TransferConflictDecision::Overwrite,
        )),
    )
    .await
    .unwrap();
    let done = f
        .complete(&conflict.job_id, TransferConflictDecision::Cancel)
        .await;
    let saved = tokio::fs::read(&path).await.unwrap();
    host.acknowledge(conflict.job_id).await.unwrap();
    drop(host);
    f.close().await;
    assert_eq!((done.downloaded, done.failed), (0, 1));
    assert_eq!(saved, b"original");
}
