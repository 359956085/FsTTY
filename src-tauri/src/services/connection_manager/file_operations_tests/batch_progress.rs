//! Directory sizes must include queued files and pending overwrite decisions.
use super::*;
use fstty_core::{
    file_tasks::{Operation, Store},
    remote_browser::Target,
};
use tokio_util::sync::CancellationToken;

async fn start(
    f: &Fixture,
    host: &crate::native::NativeHost,
    path: &str,
) -> tokio::sync::watch::Receiver<TransferJobSummary> {
    host.start(
        Target {
            tab: Uuid::new_v4(),
            generation: 1,
            connection: f.connection.clone(),
        },
        Operation::DownloadBatch {
            remote_paths: vec![path.into()],
            local_directory: f.directory.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap()
}

async fn conflict(decision: TransferConflictDecision) {
    let f = Fixture::new().await;
    let host = f.native_host();
    let tree = f.directory.join("tree");
    tokio::fs::create_dir(&tree).await.unwrap();
    tokio::fs::write(tree.join("one.txt"), b"original")
        .await
        .unwrap();
    let mut rx = start(&f, &host, "/tree").await;
    let waiting = time::timeout(
        Duration::from_secs(8),
        rx.wait_for(|s| s.state == TransferJobState::WaitingForConflict && s.downloaded == 1),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    // A later observer must get the same snapshot while the worker is blocked.
    let restored = f.service.summaries().await.pop().unwrap();
    host.control(
        waiting.job_id.clone(),
        Some((waiting.conflict_id.unwrap(), decision)),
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
    host.acknowledge(done.job_id.clone()).await.unwrap();
    let saved = tokio::fs::read(tree.join("one.txt")).await.unwrap();
    let hidden = tokio::fs::read(tree.join(".hidden")).await.unwrap();
    drop(host);
    f.close().await;
    assert_eq!(hidden, b"hidden");
    assert_eq!((waiting.transferred_bytes, waiting.total_bytes), (6, 11));
    assert_eq!((restored.transferred_bytes, restored.total_bytes), (6, 11));
    let (state, bytes, total, expected) = match decision {
        TransferConflictDecision::Overwrite => {
            (TransferJobState::Completed, 11, 11, &b"one\0\xff"[..])
        }
        TransferConflictDecision::Skip => (TransferJobState::Completed, 6, 6, &b"original"[..]),
        TransferConflictDecision::Cancel => (TransferJobState::Cancelled, 6, 11, &b"original"[..]),
    };
    assert_eq!(
        (done.state, done.transferred_bytes, done.total_bytes),
        (state, bytes, total)
    );
    assert_eq!(saved, expected);
}

#[tokio::test]
async fn overwrite_keeps_planned_size_without_double_counting() {
    conflict(TransferConflictDecision::Overwrite).await;
}

#[tokio::test]
async fn skip_removes_only_the_skipped_bytes() {
    conflict(TransferConflictDecision::Skip).await;
}

#[tokio::test]
async fn cancel_keeps_original_and_partial_progress() {
    conflict(TransferConflictDecision::Cancel).await;
}

#[tokio::test]
async fn early_eof_reports_all_received_bytes_without_committing_a_file() {
    let f = Fixture::new().await;
    let host = f.native_host();
    let reading = CancellationToken::new();
    let release = CancellationToken::new();
    let path = "/tree/one.txt";
    {
        let mut fs = f.fs.lock().unwrap();
        fs.entries.get_mut(path).unwrap().bytes = vec![42; 1024 * 1024];
        fs.read_gate = Some((reading.clone(), release.clone()));
    }
    let rx = start(&f, &host, path).await;
    let id = rx.borrow().job_id.clone();
    time::timeout(Duration::from_secs(8), reading.cancelled())
        .await
        .unwrap();
    // Keep multiple reads and a short tail inside the usual reporting interval.
    f.fs.lock()
        .unwrap()
        .entries
        .get_mut(path)
        .unwrap()
        .bytes
        .truncate(131_079);
    release.cancel();
    let done = f.complete(&id, TransferConflictDecision::Cancel).await;
    host.acknowledge(id).await.unwrap();
    let leftovers = std::fs::read_dir(&f.directory).unwrap().any(|entry| {
        let name = entry.unwrap().file_name();
        let name = name.to_string_lossy();
        name == "one.txt" || name.ends_with(".part") || name.ends_with(".bak")
    });
    drop(host);
    f.close().await;
    assert_eq!(done.state, TransferJobState::Failed);
    assert_eq!((done.downloaded, done.failed), (0, 1));
    assert!(!leftovers);
    assert_eq!(
        (done.transferred_bytes, done.total_bytes),
        (131_079, 1_048_576)
    );
}

#[tokio::test]
async fn all_files_count_before_the_first_read_even_beyond_the_slot_limit() {
    let f = Fixture::new().await;
    let host = f.native_host();
    let reading = CancellationToken::new();
    let release = CancellationToken::new();
    let files = MAX_CONCURRENT_DOWNLOADS + 2;
    {
        let mut fs = f.fs.lock().unwrap();
        fs.read_gate = Some((reading.clone(), release.clone()));
        for i in 1..=files {
            fs.entries.insert(
                format!("/out/{i}"),
                Node {
                    mode: 0o100644,
                    bytes: vec![42; i],
                },
            );
        }
    }
    let mut rx = start(&f, &host, "/out").await;
    let queued = time::timeout(
        Duration::from_secs(8),
        rx.wait_for(|s| s.active_count as usize == MAX_CONCURRENT_DOWNLOADS && s.queued_count == 2),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    time::timeout(Duration::from_secs(8), reading.cancelled())
        .await
        .unwrap();
    release.cancel();
    let done = f
        .complete(&queued.job_id, TransferConflictDecision::Cancel)
        .await;
    host.acknowledge(queued.job_id).await.unwrap();
    drop(host);
    f.close().await;
    let total = (1..=files as u64).sum::<u64>();
    assert_eq!((queued.transferred_bytes, queued.total_bytes), (0, total));
    assert_eq!(
        (done.downloaded, done.transferred_bytes, done.total_bytes),
        (files as u32, total, total)
    );
}
