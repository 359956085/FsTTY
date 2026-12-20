//! Native task handoff with a real local file and loopback SSH/SFTP.
use super::*;
use fstty_core::{
    file_tasks::{Controller, Operation, Store},
    remote_browser::Target,
};
use tokio_util::sync::CancellationToken;

const MIB: usize = 1024 * 1024;

fn target(f: &Fixture) -> Target {
    Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    }
}

// Stop the server's first write acknowledgement. The source is larger than
// the in-flight SFTP write window, so the client still has bytes left to read.
async fn paused_upload(
    f: &Fixture,
    tasks: &Controller,
    t: &Target,
    name: &str,
    siblings: &[&Path],
) -> (String, CancellationToken) {
    let path = f.directory.join(name);
    tokio::fs::write(&path, vec![42; 2 * MIB]).await.unwrap();
    let paths = siblings
        .iter()
        .copied()
        .chain([path.as_path()])
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let overwrite =
        f.fs.lock()
            .unwrap()
            .entries
            .contains_key(&format!("/tree/{name}"));
    let started = CancellationToken::new();
    let release = CancellationToken::new();
    f.fs.lock().unwrap().write_gate = Some((started.clone(), release.clone()));
    let job = tasks
        .begin(
            t.clone(),
            Operation::Upload {
                directory: "/tree".into(),
                paths,
            },
        )
        .unwrap()
        .wait()
        .await
        .unwrap();
    time::timeout(Duration::from_secs(10), async {
        if overwrite {
            loop {
                let (s, _, _) = tasks.job(t).unwrap();
                if s.state == TransferJobState::WaitingForConflict {
                    assert!(tasks.control(
                        t,
                        &s.job_id,
                        s.conflict_id.as_deref(),
                        Some(TransferConflictDecision::Overwrite)
                    ));
                    break;
                }
                assert!(!s.state.is_terminal(), "{s:?}");
                time::sleep(Duration::from_millis(5)).await;
            }
        }
        started.cancelled().await;
    })
    .await
    .unwrap();
    tokio::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .await
        .unwrap()
        .set_len(MIB as u64)
        .await
        .unwrap();
    (job.job_id, release)
}

fn assert_clean(fs: &SharedFs) {
    let fs = fs.lock().unwrap();
    assert_eq!(fs.entries["/tree/one.txt"].bytes.as_slice(), b"one\0\xff");
    assert!(!fs
        .entries
        .keys()
        .any(|p| p.ends_with(".part") || p.ends_with(".bak")));
}

#[tokio::test]
async fn short_upload_cannot_replace_original_and_next_download_reads_it() {
    let f = Fixture::new().await;
    let host = Arc::new(f.native_host());
    let tasks = Controller::new(host.clone(), tokio::runtime::Handle::current());
    let t = target(&f);
    let (id, release) = paused_upload(&f, &tasks, &t, "one.txt", &[]).await;
    release.cancel();
    let result = f.complete(&id, TransferConflictDecision::Cancel).await;
    let dest = f.directory.join("check.bin");
    let next = tasks
        .begin(
            t.clone(),
            Operation::Download {
                remote_path: "/tree/one.txt".into(),
                local_path: dest.to_string_lossy().into_owned(),
            },
        )
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert!(tasks.take_remote_refresh(&t));
    assert!(!tasks.take_remote_refresh(&t));
    assert!(!tasks.control(&t, &id, None, None));
    let downloaded = f
        .complete(&next.job_id, TransferConflictDecision::Cancel)
        .await;
    host.acknowledge(next.job_id).await.unwrap();
    let bytes = tokio::fs::read(dest).await.unwrap();
    assert!(f.service.summaries().await.is_empty());
    drop(tasks);
    drop(host);
    let fs = f.fs.clone();
    f.close().await;
    assert_eq!(
        (
            result.state,
            result.failed,
            result.uploaded,
            downloaded.downloaded,
            bytes.len()
        ),
        (TransferJobState::Failed, 1, 0, 1, 5)
    );
    assert_eq!(
        (result.transferred_bytes, result.total_bytes),
        (MIB as u64, 2 * MIB as u64)
    );
    assert!(result.message.unwrap().contains("1048576 / 2097152"));
    assert_eq!(bytes, b"one\0\xff");
    assert_clean(&fs);
}

#[tokio::test]
async fn short_new_upload_is_not_published_and_batch_keeps_empty_sibling() {
    let f = Fixture::new().await;
    let host = Arc::new(f.native_host());
    let tasks = Controller::new(host.clone(), tokio::runtime::Handle::current());
    let t = target(&f);
    let empty = f.directory.join("empty.bin");
    tokio::fs::write(&empty, b"").await.unwrap();
    let (id, release) = paused_upload(&f, &tasks, &t, "short.bin", &[&empty]).await;
    release.cancel();
    let result = f.complete(&id, TransferConflictDecision::Cancel).await;
    host.acknowledge(id).await.unwrap();
    assert_clean(&f.fs);
    let published = f.fs.lock().unwrap().entries.contains_key("/tree/short.bin");
    assert!(f.fs.lock().unwrap().entries["/tree/empty.bin"]
        .bytes
        .is_empty());
    drop(tasks);
    drop(host);
    f.close().await;
    assert_eq!(
        (
            result.uploaded,
            result.failed,
            result.details.processed_items,
            published
        ),
        (1, 1, 2, false)
    );
}

#[tokio::test]
async fn cancellation_during_short_upload_stays_cancelled_and_cleans_temp() {
    let f = Fixture::new().await;
    let host = Arc::new(f.native_host());
    let tasks = Controller::new(host.clone(), tokio::runtime::Handle::current());
    let t = target(&f);
    let (id, release) = paused_upload(&f, &tasks, &t, "one.txt", &[]).await;
    host.control(id.clone(), None).await.unwrap();
    release.cancel();
    let result = f.complete(&id, TransferConflictDecision::Cancel).await;
    host.acknowledge(id).await.unwrap();
    assert_eq!(
        (result.state, result.failed, result.uploaded),
        (TransferJobState::Cancelled, 0, 0)
    );
    assert_clean(&f.fs);
    drop(tasks);
    drop(host);
    f.close().await;
}

#[tokio::test]
async fn short_upload_reports_unconfirmed_cleanup_when_remove_is_denied() {
    let f = Fixture::new().await;
    let host = Arc::new(f.native_host());
    let tasks = Controller::new(host.clone(), tokio::runtime::Handle::current());
    let (id, release) = paused_upload(&f, &tasks, &target(&f), "one.txt", &[]).await;
    f.fs.lock().unwrap().deny_remove = true;
    release.cancel();
    let result = f.complete(&id, TransferConflictDecision::Cancel).await;
    host.acknowledge(id).await.unwrap();
    drop(tasks);
    drop(host);
    let fs = f.fs.clone();
    f.close().await;
    assert_eq!(result.state, TransferJobState::Failed);
    assert!(result.message.unwrap().contains("远程临时文件清理未确认"));
    let fs = fs.lock().unwrap();
    assert_eq!(fs.entries["/tree/one.txt"].bytes.as_slice(), b"one\0\xff");
    assert_eq!(
        fs.entries.keys().filter(|p| p.ends_with(".part")).count(),
        1
    );
    assert!(!fs.entries.keys().any(|p| p.ends_with(".bak")));
}
