//! Exercise native downloads over loopback SSH, including loss without a GUI disconnect.
use super::*;
use crate::native::NativeHost;
use fstty_core::{
    file_tasks::{Operation, Store},
    remote_browser::Target,
};
use tokio_util::sync::CancellationToken;

async fn overwriting(host: &NativeHost, f: &Fixture) -> (String, PathBuf) {
    let path = f.directory.join("keep.bin");
    tokio::fs::write(&path, b"original").await.unwrap();
    let mut rx = Store::start(
        host,
        Target {
            tab: Uuid::new_v4(),
            generation: 1,
            connection: f.connection.clone(),
        },
        Operation::Download {
            remote_path: "/tree/one.txt".into(),
            local_path: path.to_string_lossy().into_owned(),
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
    Store::control(
        host,
        conflict.job_id.clone(),
        Some((
            conflict.conflict_id.unwrap(),
            TransferConflictDecision::Overwrite,
        )),
    )
    .await
    .unwrap();
    (conflict.job_id, path)
}

async fn assert_failed(host: &NativeHost, f: &Fixture, id: String, path: PathBuf) {
    let result = f.complete(&id, TransferConflictDecision::Cancel).await;
    Store::acknowledge(host, id).await.unwrap();
    let bytes = tokio::fs::read(path).await.unwrap();
    let debris = std::fs::read_dir(&f.directory).unwrap().any(|e| {
        let name = e.unwrap().file_name();
        let name = name.to_string_lossy();
        name.ends_with(".part") || name.ends_with(".bak")
    });
    assert_eq!(
        (
            result.state,
            result.failed,
            result.downloaded,
            bytes.len(),
            debris
        ),
        (TransferJobState::Failed, 1, 0, b"original".len(), false)
    );
    assert_eq!(bytes, b"original");
    assert!(result.message.is_some());
}

#[tokio::test]
async fn early_eof_never_commits_a_partial_file() {
    let f = Fixture::new().await;
    let host = f.native_host();
    let reading = CancellationToken::new();
    let release = CancellationToken::new();
    f.fs.lock().unwrap().read_gate = Some((reading.clone(), release.clone()));
    let (id, path) = overwriting(&host, &f).await;
    time::timeout(Duration::from_secs(5), reading.cancelled())
        .await
        .unwrap();
    // A regular file shrank after LSTAT. The SFTP server returns clean EOF.
    f.fs.lock()
        .unwrap()
        .entries
        .get_mut("/tree/one.txt")
        .unwrap()
        .bytes
        .truncate(2);
    release.cancel();
    assert_failed(&host, &f, id, path).await;
    drop(host);
    f.close().await;
}

#[tokio::test]
async fn tcp_loss_after_partial_write_does_not_abort_a_second_connection() {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let a = Fixture::connect(None, Some(tx)).await;
    let breaker = rx.await.unwrap();
    let b = Fixture::connect(Some(a.manager.clone()), None).await;
    let host = a.native_host();
    let reading = CancellationToken::new();
    let release = CancellationToken::new();
    {
        let mut fs = a.fs.lock().unwrap();
        fs.entries.get_mut("/tree/one.txt").unwrap().bytes = vec![42; 512 * 1024];
        fs.read_gate_at = 128 * 1024;
        fs.read_gate = Some((reading.clone(), release.clone()));
    }
    let other_reading = CancellationToken::new();
    let other_release = CancellationToken::new();
    b.fs.lock().unwrap().read_gate = Some((other_reading.clone(), other_release.clone()));
    let (id, path) = overwriting(&host, &a).await;
    let (other_id, other_path) = overwriting(&host, &b).await;
    time::timeout(Duration::from_secs(5), async {
        reading.cancelled().await;
        other_reading.cancelled().await;
    })
    .await
    .unwrap();
    assert!(std::fs::read_dir(&a.directory).unwrap().any(|e| {
        let e = e.unwrap();
        e.file_name().to_string_lossy().ends_with(".part")
            && std::fs::File::open(e.path())
                .unwrap()
                .metadata()
                .unwrap()
                .len()
                > 0
    }));
    breaker.shutdown(std::net::Shutdown::Both).unwrap();
    drop(breaker);
    release.cancel();
    assert_eq!(tokio::fs::read(&other_path).await.unwrap(), b"original");
    other_release.cancel();
    let done = b
        .complete(&other_id, TransferConflictDecision::Cancel)
        .await;
    assert_eq!(
        (done.state, done.downloaded, done.failed),
        (TransferJobState::Completed, 1, 0)
    );
    assert_eq!(tokio::fs::read(other_path).await.unwrap(), b"one\0\xff");
    // Let B make progress while A has an outstanding, unanswered SFTP read.
    assert_failed(&host, &a, id, path).await;
    a.manager.disconnect(&a.connection).await.unwrap();
    Store::acknowledge(&host, other_id).await.unwrap();
    let directory = host
        .read_remote_directory(&b.connection, "/tree")
        .await
        .unwrap();
    assert_eq!(directory.entries.len(), 4);
    assert!(a.service.summaries().await.is_empty());
    drop(host);
    b.close().await;
    a.close().await;
}
