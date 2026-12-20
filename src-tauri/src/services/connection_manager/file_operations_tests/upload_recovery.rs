//! Failure windows between backing up an old file and publishing its replacement.
use super::*;
use fstty_core::{
    file_tasks::{Operation, Store},
    remote_browser::Target,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fault {
    Commit,
    Restore,
    Occupied,
    Cleanup,
    CancelAfterRestoreFailure,
}

impl Fault {
    pub(super) fn reject_rename(self, fs: &mut MemoryFs, old: &str, new: &str) -> bool {
        if old.ends_with(".part") && self != Self::Cleanup {
            if self == Self::Occupied {
                fs.entries.insert(
                    new.into(),
                    Node {
                        mode: 0o100644,
                        bytes: b"arrived".to_vec(),
                    },
                );
            }
            return true;
        }
        if old.ends_with(".bak") {
            fs.restore_attempts += 1;
            return matches!(self, Self::Restore | Self::CancelAfterRestoreFailure);
        }
        false
    }
}

async fn exercise(fault: Fault) {
    let f = Fixture::new().await;
    let host = f.native_host();
    let file = f.directory.join("one.txt");
    tokio::fs::write(&file, b"replacement").await.unwrap();
    let removed = CancellationToken::new();
    let release = CancellationToken::new();
    {
        let mut fs = f.fs.lock().unwrap();
        fs.rename_fault = Some(fault);
        fs.deny_remove = fault == Fault::Cleanup;
        if fault == Fault::CancelAfterRestoreFailure {
            fs.remove_gate = Some((removed.clone(), release.clone()));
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
                directory: "/tree".into(),
                paths: vec![file.to_string_lossy().into_owned()],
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
    if fault == Fault::CancelAfterRestoreFailure {
        time::timeout(Duration::from_secs(5), removed.cancelled())
            .await
            .unwrap();
        host.control(id.clone(), None).await.unwrap();
        release.cancel();
    }
    let done = time::timeout(
        Duration::from_secs(5),
        rx.wait_for(|s| s.state.is_terminal()),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    let stored = f.service.summaries().await.pop().unwrap();
    host.acknowledge(id).await.unwrap();
    drop(host);
    let fs = f.fs.clone();
    f.close().await;
    let fs = fs.lock().unwrap();
    assert_eq!(done.message, stored.message);
    assert_eq!(
        (
            done.details.processed_items,
            done.active_count,
            done.queued_count
        ),
        (1, 0, 0)
    );
    assert!(!fs.entries.keys().any(|k| k.ends_with(".part")));
    let dest = "/tree/one.txt";
    let backups = fs
        .entries
        .iter()
        .filter(|(p, _)| p.ends_with(".bak"))
        .collect::<Vec<_>>();
    if fault == Fault::Commit {
        assert_eq!(
            (done.state, done.failed, done.uploaded),
            (TransferJobState::Failed, 1, 0)
        );
        assert!(backups.is_empty());
        assert_eq!(fs.entries[dest].bytes, b"one\0\xff");
        assert_eq!(fs.restore_attempts, 1);
        assert!(done.message.unwrap().contains("已恢复"));
        return;
    }
    assert_eq!(backups.len(), 1);
    let (backup, original) = backups[0];
    assert_eq!(original.bytes, b"one\0\xff");
    let msg = done.message.unwrap_or_default();
    assert!(msg.contains(backup) && msg.contains(dest), "{msg}");
    if fault == Fault::Cleanup {
        assert_eq!(
            (done.state, done.failed, done.uploaded),
            (TransferJobState::Completed, 0, 1)
        );
        assert_eq!(fs.entries[dest].bytes, b"replacement");
        assert!(msg.contains("清理未确认"));
    } else {
        assert_eq!(
            (done.state, done.failed, done.uploaded),
            (TransferJobState::Failed, 1, 0)
        );
        if fault == Fault::Occupied {
            assert_eq!(fs.entries[dest].bytes, b"arrived");
            assert_eq!(fs.restore_attempts, 0);
        } else {
            assert!(!fs.entries.contains_key(dest));
            assert_eq!(fs.restore_attempts, 1);
        }
        assert!(msg.contains("恢复未确认"));
    }
}

#[tokio::test]
async fn commit_failure_restores_the_original() {
    exercise(Fault::Commit).await;
}
#[tokio::test]
async fn failed_restore_reports_the_backup_path() {
    exercise(Fault::Restore).await;
}
#[tokio::test]
async fn recovery_does_not_rename_over_an_arriving_file() {
    exercise(Fault::Occupied).await;
}
#[tokio::test]
async fn committed_with_cleanup_warning_still_counts_as_uploaded() {
    exercise(Fault::Cleanup).await;
}
#[tokio::test]
async fn late_cancellation_cannot_hide_failed_recovery() {
    exercise(Fault::CancelAfterRestoreFailure).await;
}
