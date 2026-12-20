//! Hold a real Windows file handle across the last SFTP read.
use super::*;
use fstty_core::{
    file_tasks::{Operation, Store},
    remote_browser::Target,
};
use std::os::windows::fs::OpenOptionsExt;
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

#[derive(Clone, Copy, PartialEq)]
enum Finish {
    Cancel,
    ShortRead,
    CommitDenied,
    ReplacePart,
}

async fn exercise(batch: bool, finish: Finish) {
    let f = Fixture::new().await;
    let host = f.native_host();
    let english = batch && finish == Finish::Cancel;
    if english {
        use fstty_core::general_settings::{Change, Store as Settings};
        Settings::save(&host, Change::Language(crate::models::Language::EnUs))
            .await
            .unwrap();
    }
    let reading = CancellationToken::new();
    let release = CancellationToken::new();
    f.fs.lock().unwrap().read_gate = Some((reading.clone(), release.clone()));
    let target = f.directory.join("one.txt");
    let remote = "/tree/one.txt";
    let op = if batch {
        Operation::DownloadBatch {
            remote_paths: vec![remote.into()],
            local_directory: f.directory.to_string_lossy().into_owned(),
        }
    } else {
        Operation::Download {
            remote_path: remote.into(),
            local_path: target.to_string_lossy().into_owned(),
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
    time::timeout(Duration::from_secs(5), reading.cancelled())
        .await
        .unwrap();
    let part = std::fs::read_dir(&f.directory)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "part"))
        .unwrap();
    let mut lock = None;
    let mut replaced = false;
    if finish == Finish::ReplacePart {
        if std::fs::rename(&part, f.directory.join("moved")).is_ok() {
            std::fs::write(&part, b"unrelated").unwrap();
            replaced = true;
        }
    } else {
        lock = Some(
            std::fs::File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(&part)
                .unwrap(),
        );
        match finish {
            Finish::Cancel => host.control(id.clone(), None).await.unwrap(),
            Finish::ShortRead => {
                f.fs.lock()
                    .unwrap()
                    .entries
                    .get_mut(remote)
                    .unwrap()
                    .bytes
                    .truncate(2)
            }
            Finish::CommitDenied => std::fs::create_dir(&target).unwrap(),
            Finish::ReplacePart => unreachable!(),
        }
    }
    release.cancel();
    let done = f.complete(&id, TransferConflictDecision::Cancel).await;
    let observed = time::timeout(
        Duration::from_secs(5),
        rx.wait_for(|j| j.state.is_terminal()),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    host.acknowledge(id).await.unwrap();
    drop(host);
    drop(lock);
    let data = std::fs::read(&target).ok();
    let exists = target.exists();
    let is_dir = target.is_dir();
    let leftover = part.exists();
    f.close().await;
    assert_eq!(observed.message, done.message);
    assert_eq!(observed.state, done.state);
    assert_eq!((done.active_count, done.queued_count), (0, 0));
    if finish == Finish::ReplacePart {
        assert!(!replaced);
        assert_eq!(data.unwrap(), b"one\0\xff");
        assert!(!leftover);
        assert_eq!(done.downloaded, 1);
        return;
    }
    assert_eq!(exists, finish == Finish::CommitDenied);
    assert_eq!(is_dir, finish == Finish::CommitDenied);
    assert!(leftover);
    assert_eq!(done.downloaded, 0);
    let message = done.message.unwrap_or_default();
    assert!(
        message.contains(part.file_name().unwrap().to_str().unwrap()),
        "{message}"
    );
    assert!(
        message.contains(if english {
            "Could not remove the partial download"
        } else {
            "清理未确认"
        }),
        "{message}"
    );
    if finish == Finish::Cancel {
        assert_eq!((done.state, done.failed), (TransferJobState::Cancelled, 0));
    } else {
        assert_eq!((done.state, done.failed), (TransferJobState::Failed, 1));
        let reason = if finish == Finish::ShortRead {
            "下载提前结束"
        } else {
            "本地目标不是普通文件"
        };
        assert!(message.contains(reason), "{message}");
    }
}

#[tokio::test]
async fn cancellation_reports_a_locked_partial_file() {
    exercise(false, Finish::Cancel).await;
}
#[tokio::test]
async fn batch_cancellation_reports_a_locked_partial_file() {
    exercise(true, Finish::Cancel).await;
}
#[tokio::test]
async fn short_read_preserves_the_reason_and_cleanup_path() {
    exercise(true, Finish::ShortRead).await;
}
#[tokio::test]
async fn commit_failure_preserves_the_reason_and_cleanup_path() {
    exercise(false, Finish::CommitDenied).await;
}
#[tokio::test]
async fn active_partial_file_cannot_be_swapped() {
    exercise(false, Finish::ReplacePart).await;
}
