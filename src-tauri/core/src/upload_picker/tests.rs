use super::*;
use crate::models::{AppError, TransferConflictDecision, TransferJobSummary};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::watch;
type DirectoryReply = tokio::sync::oneshot::Sender<Result<LocalUploadDirectory, AppError>>;
#[derive(Default)]
struct Fake {
    lists: Mutex<Vec<(String, DirectoryReply)>>,
    starts: Mutex<Vec<(Target, String, Vec<String>)>>,
    fail: AtomicBool,
    locations_gate:
        Mutex<Option<tokio::sync::oneshot::Receiver<Result<LocalUploadLocations, AppError>>>>,
    updates: Mutex<Option<watch::Sender<TransferJobSummary>>>,
}
impl Store for Fake {
    fn locations(&self) -> FutureResult<'_, LocalUploadLocations> {
        Box::pin(async {
            let gate = self.locations_gate.lock().unwrap().take();
            if let Some(gate) = gate {
                return gate.await.unwrap();
            }
            Ok(LocalUploadLocations {
                locations: vec![],
                initial_path: Some("/home".into()),
            })
        })
    }
    fn list(&self, path: String) -> FutureResult<'_, LocalUploadDirectory> {
        Box::pin(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            self.lists.lock().unwrap().push((path, tx));
            rx.await.unwrap()
        })
    }
}
impl crate::file_tasks::Store for Fake {
    fn acknowledge(&self, _: String) -> FutureResult<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn start(
        &self,
        t: Target,
        operation: crate::file_tasks::Operation,
    ) -> FutureResult<'_, watch::Receiver<TransferJobSummary>> {
        Box::pin(async move {
            let crate::file_tasks::Operation::Upload {
                directory: d,
                paths: p,
            } = operation
            else {
                return Err(AppError::Validation("unexpected fixture operation".into()));
            };
            self.starts.lock().unwrap().push((t.clone(), d, p));
            if self.fail.load(Ordering::Acquire) {
                return Err(AppError::Connection("fixture disconnected".into()));
            }
            let (tx, rx) = watch::channel(summary(&t));
            *self.updates.lock().unwrap() = Some(tx);
            Ok(rx)
        })
    }
    fn control(
        &self,
        _: String,
        _: Option<(String, TransferConflictDecision)>,
    ) -> FutureResult<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}
fn target() -> Target {
    Target {
        tab: uuid::Uuid::new_v4(),
        generation: 1,
        connection: "actual-connection".into(),
    }
}
fn entry(path: &str, folder: bool) -> LocalUploadEntry {
    LocalUploadEntry {
        name: path.rsplit('/').next().unwrap().into(),
        path: path.into(),
        kind: if folder {
            FileKind::Folder
        } else {
            FileKind::File
        },
        size: Some(5),
        modified_at: None,
    }
}
fn directory(path: &str) -> LocalUploadDirectory {
    LocalUploadDirectory {
        path: path.into(),
        parent: Some("/".into()),
        entries: vec![
            entry(&format!("{path}/folder"), true),
            entry(&format!("{path}/a"), false),
            entry(&format!("{path}/中文"), false),
        ],
        truncated: false,
    }
}
fn summary(t: &Target) -> TransferJobSummary {
    use crate::models::*;
    TransferJobSummary {
        details: Default::default(),
        job_id: "job".into(),
        runtime_id: t.tab.to_string(),
        connection_id: t.connection.clone(),
        direction: TransferJobDirection::Upload,
        file_name: "a".into(),
        batch_index: 1,
        batch_total: 1,
        transferred_bytes: 0,
        total_bytes: 5,
        state: TransferJobState::Running,
        message: None,
        uploaded: 0,
        downloaded: 0,
        active_count: 0,
        queued_count: 0,
        conflict_id: None,
        skipped: 0,
        failed: 0,
    }
}
async fn wait_for(mut f: impl FnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !f() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn ready() -> (Controller, Arc<Fake>, Target) {
    let f = Arc::new(Fake::default());
    let c = Controller::new(
        f.clone(),
        crate::file_tasks::Controller::new(f.clone(), tokio::runtime::Handle::current()),
        tokio::runtime::Handle::current(),
    );
    let t = target();
    assert!(c.open(t.clone(), "/remote-snapshot".into()));
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    f.lists
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Ok(directory("/home")))
        .unwrap();
    wait_for(|| !c.status().loading).await;
    (c, f, t)
}
fn pick(c: &Controller, path: &str, ctrl: bool, shift: bool) {
    assert!(c.select(path, c.status().row_token, ctrl, shift));
}
#[tokio::test]
async fn cross_directory_selection_ranges_remove_clear_and_parent_compaction() {
    let (c, f, _) = ready().await;
    pick(&c, "/home/a", false, false);
    pick(&c, "/home/中文", true, false);
    c.navigate("/other".into());
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    f.lists
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Ok(directory("/other")))
        .unwrap();
    wait_for(|| !c.status().loading).await;
    pick(&c, "/other/a", false, false);
    pick(&c, "/other/中文", false, true);
    assert_eq!(c.status().selected.len(), 4);
    c.remove(Some("/home/a"));
    assert_eq!(c.status().selected.len(), 3);
    c.remove(None);
    assert!(c.status().selected.is_empty());
    let entries = compact(vec![
        entry("/home/f/a", false),
        entry("/home/f", true),
        entry("/home/f", true),
        entry("/home/foobar", false),
    ]);
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|e| e.path == "/home/foobar"));
}
#[tokio::test]
async fn late_directory_and_close_do_not_replace_current_directory_or_last_location() {
    let (c, f, t) = ready().await;
    c.navigate("/old".into());
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    c.navigate("/new".into());
    wait_for(|| f.lists.lock().unwrap().len() == 2).await;
    let newer = f.lists.lock().unwrap().remove(1).1;
    newer.send(Ok(directory("/new"))).unwrap();
    wait_for(|| !c.status().loading).await;
    f.lists
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Ok(directory("/old")))
        .unwrap();
    tokio::task::yield_now().await;
    assert_eq!(c.status().directory.unwrap().path, "/new");
    c.navigate("/closed".into());
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    c.close();
    assert!(c.open(t, "/other-remote".into()));
    f.lists
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Ok(directory("/closed")))
        .unwrap();
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    assert_eq!(f.lists.lock().unwrap()[0].0, "/new");
}
#[tokio::test]
async fn failed_navigation_keeps_committed_rows_and_stale_selection_token_is_rejected() {
    let (c, f, _) = ready().await;
    let old = c.status().row_token;
    c.navigate("/denied".into());
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    f.lists
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Err(AppError::Validation("access denied".into())))
        .unwrap();
    wait_for(|| !c.status().loading).await;
    assert_eq!(c.status().directory.unwrap().path, "/home");
    assert!(c.status().error.unwrap().contains("access denied"));
    assert!(!c.select("/home/a", old, true, false));
}
#[tokio::test]
async fn read_failure_survives_selection_edits_until_retry_and_keeps_the_range_anchor() {
    let (c, f, _) = ready().await;
    pick(&c, "/home/a", false, false);
    assert!(c.navigate("/denied".into()));
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    f.lists
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Err(AppError::Validation("read denied".into())))
        .unwrap();
    wait_for(|| !c.status().loading).await;
    let failed = c.status();
    assert!(failed.error.as_deref().unwrap().contains("read denied"));
    pick(&c, "/home/中文", false, true);
    let edited = c.status_since(Some(failed.revision)).unwrap();
    assert_eq!(edited.error, failed.error);
    assert_eq!(edited.requested_path.as_deref(), Some("/denied"));
    assert_eq!(edited.selected.len(), 2);
    c.remove(Some("/home/中文"));
    assert_eq!(c.status().error, failed.error);
    assert!(c.navigate("/home".into()));
    finish_navigation(&c, &f, "/home").await;
    assert!(c.status().error.is_none());
    pick(&c, "/home/folder", false, true);
    assert_eq!(c.status().selected.len(), 2);
    assert!(c.navigate("/other".into()));
    finish_navigation(&c, &f, "/other").await;
    pick(&c, "/other/中文", false, true);
    assert_eq!(c.status().selected.len(), 3);
}

#[tokio::test]
async fn submission_uses_frozen_target_and_remote_and_failure_keeps_basket() {
    let (c, f, t) = ready().await;
    pick(&c, "/home/a", false, false);
    let mut other = t.clone();
    other.generation += 1;
    assert!(!c.submit(&other));
    assert!(!c.submit(&target()));
    f.fail.store(true, Ordering::Release);
    assert!(c.submit(&t));
    wait_for(|| !c.status().submitting).await;
    assert!(c.status().open);
    assert_eq!(c.status().selected.len(), 1);
    let starts = f.starts.lock().unwrap();
    assert_eq!(starts[0].0, t);
    assert_eq!(starts[0].1, "/remote-snapshot");
    assert_eq!(starts[0].2, ["/home/a"]);
}
#[tokio::test]
async fn job_observation_survives_picker_close_and_conflict_actions_require_fresh_identity() {
    let (c, f, t) = ready().await;
    pick(&c, "/home/a", true, false);
    assert!(c.submit(&t));
    wait_for(|| !c.status().submitting).await;
    assert!(!c.status().open);
    assert!(c.tasks.job(&t).is_some());
    assert!(!c.open(t.clone(), "/new".into()));
    assert!(!c.tasks.control(&t, "wrong", None, None));
    let mut j = summary(&t);
    j.state = crate::models::TransferJobState::WaitingForConflict;
    j.conflict_id = Some("conflict2".into());
    f.updates.lock().unwrap().as_ref().unwrap().send(j).unwrap();
    assert!(!c.tasks.control(
        &t,
        "job",
        Some("conflict1"),
        Some(TransferConflictDecision::Overwrite)
    ));
    assert!(c.tasks.control(
        &t,
        "job",
        Some("conflict2"),
        Some(TransferConflictDecision::Skip)
    ));
    wait_for(|| !c.tasks.job(&t).unwrap().1).await;
}
#[tokio::test]
async fn invalidate_rejects_old_picker_and_does_not_retarget_pending_navigation() {
    let (c, _, t) = ready().await;
    pick(&c, "/home/a", false, false);
    let mut next = t.clone();
    next.connection = "new-connection".into();
    c.invalidate(Some(&next));
    assert!(!c.status().open);
    assert!(c.status().selected.is_empty());
    assert!(!c.submit(&next));
    assert!(!c.submit(&t));
}

#[tokio::test]
async fn row_tokens_survive_selection_updates_but_not_directory_commits_and_links_are_not_selectable(
) {
    let (c, f, _) = ready().await;
    let token = c.status().row_token;
    let cached_directory = c.status().directory.unwrap();
    assert!(c.select("/home/a", token, true, false));
    assert!(
        Arc::ptr_eq(&cached_directory, c.status().directory.as_ref().unwrap()),
        "UI polling must share the cached directory snapshot"
    );
    assert!(c.select("/home/中文", token, true, false));
    assert_eq!(c.status().selected.len(), 2);
    c.navigate("/links".into());
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    let loading = c.status().row_token;
    let mut d = directory("/links");
    d.entries[0].kind = FileKind::Symlink;
    f.lists.lock().unwrap().remove(0).1.send(Ok(d)).unwrap();
    wait_for(|| !c.status().loading).await;
    assert_ne!(c.status().row_token, loading);
    assert!(!c.select("/links/a", token, true, false));
    assert!(!c.select("/links/folder", c.status().row_token, true, false));
}
#[tokio::test]
async fn root_limit_reports_error_and_preserves_existing_basket_instead_of_truncating_it() {
    let (c, f, _) = ready().await;
    c.navigate("/many".into());
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    let mut d = directory("/many");
    d.entries = (0..257)
        .map(|i| entry(&format!("/many/{i:04}"), false))
        .collect();
    f.lists
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Ok(d.clone()))
        .unwrap();
    wait_for(|| !c.status().loading).await;
    let token = c.status().row_token;
    for e in &d.entries[..256] {
        assert!(c.select(&e.path, token, true, false));
    }
    let before = c
        .status()
        .selected
        .iter()
        .map(|e| e.path.clone())
        .collect::<Vec<_>>();
    c.select(&d.entries[256].path, token, true, false);
    assert_eq!(
        c.status()
            .selected
            .iter()
            .map(|e| e.path.clone())
            .collect::<Vec<_>>(),
        before
    );
    assert!(c.status().error.unwrap().contains("256"));
}

#[tokio::test]
async fn delayed_locations_cannot_override_user_navigation_or_its_loading_state() {
    let f = Arc::new(Fake::default());
    let (tx, rx) = tokio::sync::oneshot::channel();
    *f.locations_gate.lock().unwrap() = Some(rx);
    let c = Controller::new(
        f.clone(),
        crate::file_tasks::Controller::new(f.clone(), tokio::runtime::Handle::current()),
        tokio::runtime::Handle::current(),
    );
    c.open(target(), "/frozen".into());
    wait_for(|| f.locations_gate.lock().unwrap().is_none()).await;
    c.navigate("/chosen".into());
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    tx.send(Ok(LocalUploadLocations {
        locations: vec![crate::models::LocalUploadLocation {
            label: "home".into(),
            path: "/default".into(),
        }],
        initial_path: Some("/default".into()),
    }))
    .unwrap();
    wait_for(|| !c.status().locations.is_empty()).await;
    assert!(c.status().loading);
    assert_eq!(f.lists.lock().unwrap().len(), 1);
    f.lists
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Ok(directory("/chosen")))
        .unwrap();
    wait_for(|| !c.status().loading).await;
    assert_eq!(c.status().directory.unwrap().path, "/chosen");
    assert_eq!(c.status().requested_path.as_deref(), Some("/chosen"));
    assert!(f.lists.lock().unwrap().is_empty());
}

#[tokio::test]
async fn bulk_and_range_limits_preserve_cross_directory_selection_and_anchor() {
    let (c, f, _) = ready().await;
    pick(&c, "/home/a", false, false);
    let old = c.status().row_token;
    c.navigate("/large".into());
    assert!(!c.select_all(c.status().row_token));
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    let mut d = directory("/large");
    d.entries = (0..10_000)
        .map(|i| entry(&format!("/large/{i:04}"), false))
        .collect();
    f.lists.lock().unwrap().remove(0).1.send(Ok(d)).unwrap();
    wait_for(|| !c.status().loading).await;
    assert!(!c.select_all(old));
    pick(&c, "/large/0001", true, false);
    let before = c.status();
    let token = before.row_token;
    assert!(c.status_since(Some(before.revision)).is_none());
    assert!(c.select_all(token));
    let rejected = c.status_since(Some(before.revision)).unwrap();
    assert_eq!(rejected.revision, before.revision + 1);
    assert_eq!(rejected.error, Some(limit_error()));
    assert_eq!(rejected.selected.len(), 2);
    pick(&c, "/large/9999", false, true);
    assert_eq!(c.status().selected.len(), 2);
    pick(&c, "/large/0003", false, true);
    let now = c.status();
    assert!(now.error.is_none());
    assert_eq!(
        now.selected
            .iter()
            .map(|e| e.path.as_str())
            .collect::<Vec<_>>(),
        ["/home/a", "/large/0001", "/large/0002", "/large/0003"]
    );
    assert!(c.select_all(token));
    c.remove(None);
    assert!(c.status().error.is_none());
    let weak = Arc::downgrade(now.directory.as_ref().unwrap());
    drop((before, rejected, now));
    assert!(c.close());
    assert!(weak.upgrade().is_none());
    assert!(!c.select_all(token));
}

#[tokio::test]
async fn bulk_selection_counts_only_distinct_eligible_roots() {
    let (c, f, _) = ready().await;
    pick(&c, "/home/folder", true, false);
    c.navigate("/home/folder2".into());
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    let mut d = directory("/home/folder2");
    d.entries = (1..MAX_UPLOAD_ROOTS)
        .map(|i| entry(&format!("/home/folder2/{i}"), i == 1))
        .collect();
    d.entries.push(entry("/home/folder2/1/child", false));
    d.entries.push(entry("/home/folder2/2", false));
    let mut link = entry("/home/folder2/link", false);
    link.kind = FileKind::Symlink;
    d.entries.push(link);
    f.lists.lock().unwrap().remove(0).1.send(Ok(d)).unwrap();
    wait_for(|| !c.status().loading).await;
    let token = c.status().row_token;
    for _ in 0..2 {
        assert!(c.select_all(token));
        let now = c.status();
        assert!(now.error.is_none());
        assert_eq!(now.selected.len(), MAX_UPLOAD_ROOTS);
        assert!(now.selected.iter().all(selectable));
        assert!(now.selected.iter().any(|e| e.path == "/home/folder2/1"));
    }
}

async fn finish_navigation(c: &Controller, f: &Fake, path: &str) {
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    let (requested, reply) = f.lists.lock().unwrap().remove(0);
    assert_eq!(requested, path);
    reply.send(Ok(directory(path))).unwrap();
    wait_for(|| !c.status().loading).await;
}

#[tokio::test]
async fn focus_seeds_a_range_without_changing_checks_or_replacing_an_existing_anchor() {
    let (c, f, target) = ready().await;
    pick(&c, "/home/a", true, false);
    assert!(c.navigate("/other".into()));
    finish_navigation(&c, &f, "/other").await;
    let before = c.status();
    let token = before.row_token;
    assert!(c.focus_only("/other/中文", token));
    assert!(c.focus_only("/other/a", token));
    assert!(c.status_since(Some(before.revision)).is_none());
    assert_eq!(c.status().selected.len(), 1);
    pick(&c, "/other/folder", false, true);
    assert_eq!(c.status().selected.len(), 4);
    pick(&c, "/other/a", false, true);
    assert_eq!(c.status().selected.len(), 3);
    assert!(c.submit(&target));
    wait_for(|| !f.starts.lock().unwrap().is_empty()).await;
    let (actual, remote, paths) = f.starts.lock().unwrap().remove(0);
    assert_eq!(actual, target);
    assert_eq!(remote, "/remote-snapshot");
    assert_eq!(paths, ["/home/a", "/other/a", "/other/中文"]);
}

#[tokio::test]
async fn rendered_directory_token_fences_input_during_and_after_a_refresh() {
    let (c, f, target) = ready().await;
    pick(&c, "/home/a", true, false);
    let shown = c.status();
    assert!(Arc::ptr_eq(
        &c.directory_for_input(shown.row_token).unwrap(),
        shown.directory.as_ref().unwrap(),
    ));
    assert!(c.navigate("/home".into()));
    let loading = c.status().row_token;
    assert!(c.directory_for_input(shown.row_token).is_none());
    assert!(c.directory_for_input(loading).is_none());
    finish_navigation(&c, &f, "/home").await;
    // The path and file names are identical but the UI has not caught up.
    assert!(c.directory_for_input(shown.row_token).is_none());
    assert!(c.directory_for_input(loading).is_none());
    assert!(!c.select_all(shown.row_token));
    assert!(!c.focus_only("/home/中文", shown.row_token));
    assert!(!c.enter_folder("/home/folder".into(), shown.row_token, false));
    let fresh = c.status();
    assert_eq!(fresh.selected.len(), 1);
    assert_eq!(fresh.selected[0].path, "/home/a");
    assert_eq!(
        c.directory_for_input(fresh.row_token)
            .unwrap()
            .parent
            .as_deref(),
        Some("/")
    );
    assert!(c.submit(&target));
    assert!(c.directory_for_input(fresh.row_token).is_none());
}

#[tokio::test]
async fn stale_focus_and_skipped_rows_cannot_seed_a_new_directory_range() {
    let (c, f, _) = ready().await;
    let old = c.status().row_token;
    assert!(c.navigate("/links".into()));
    assert!(!c.focus_only("/home/a", old));
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    let mut d = directory("/links");
    d.entries[0].kind = FileKind::Symlink;
    f.lists.lock().unwrap().remove(0).1.send(Ok(d)).unwrap();
    wait_for(|| !c.status().loading).await;
    let token = c.status().row_token;
    assert!(!c.focus_only("/links/a", old));
    assert!(!c.focus_only("/links/missing", token));
    assert!(!c.focus_only("/links/folder", token));
    pick(&c, "/links/中文", false, true);
    assert_eq!(c.status().selected.len(), 1);
    assert!(c.close());
    assert!(!c.focus_only("/links/a", token));
}

#[tokio::test]
async fn browsing_back_into_folder_keeps_child_and_sibling_in_upload_request() {
    let (c, f, t) = ready().await;
    let folder = "/home/folder";
    assert!(c.navigate(folder.into()));
    finish_navigation(&c, &f, folder).await;
    pick(&c, "/home/folder/中文", true, false);
    assert!(c.navigate("/home".into()));
    finish_navigation(&c, &f, "/home").await;
    pick(&c, "/home/a", true, false);
    let before = c.status();
    pick(&c, folder, false, false);
    assert_eq!(c.status().selected.len(), 1);
    assert_eq!(c.status().selected[0].path, folder);
    assert!(c.enter_folder(folder.into(), before.row_token, true));
    finish_navigation(&c, &f, folder).await;
    assert_eq!(
        c.status()
            .selected
            .iter()
            .map(|e| &e.path)
            .collect::<Vec<_>>(),
        before.selected.iter().map(|e| &e.path).collect::<Vec<_>>()
    );
    assert!(c.submit(&t));
    wait_for(|| !f.starts.lock().unwrap().is_empty()).await;
    assert_eq!(
        f.starts.lock().unwrap().as_slice(),
        &[(
            t,
            "/remote-snapshot".into(),
            vec!["/home/a".into(), "/home/folder/中文".into()]
        )]
    );
}

#[tokio::test]
async fn failed_folder_double_click_restores_checks_before_loading_and_keeps_them_on_error() {
    let (c, f, _) = ready().await;
    let token = c.status().row_token;
    pick(&c, "/home/a", true, false);
    pick(&c, "/home/folder", false, false);
    assert!(!c.enter_folder("/home/folder".into(), token - 1, true));
    assert_eq!(c.status().selected[0].path, "/home/folder");
    assert!(c.enter_folder("/home/folder".into(), token, true));
    assert!(c.status().loading);
    assert_eq!(c.status().selected[0].path, "/home/a");
    wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
    f.lists
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Err(AppError::Validation("access denied".into())))
        .unwrap();
    wait_for(|| !c.status().loading).await;
    let status = c.status();
    assert!(status.error.unwrap().contains("access denied"));
    assert_eq!(status.directory.unwrap().path, "/home");
    assert_eq!(status.selected.len(), 1);
    assert_eq!(status.selected[0].path, "/home/a");
}

#[tokio::test]
async fn later_selection_or_clear_cannot_resurrect_a_previous_folder_click() {
    for clear in [false, true] {
        let (c, f, _) = ready().await;
        let token = c.status().row_token;
        pick(&c, "/home/a", true, false);
        pick(&c, "/home/folder", false, false);
        if clear {
            c.remove(None);
        } else {
            pick(&c, "/home/中文", true, false);
        }
        assert!(c.enter_folder("/home/folder".into(), token, true));
        finish_navigation(&c, &f, "/home/folder").await;
        let selected = c.status().selected;
        if clear {
            assert!(selected.is_empty());
        } else {
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].path, "/home/中文");
        }
    }
}

#[tokio::test]
async fn double_click_browses_without_uploading_the_parent_but_enter_keeps_checks() {
    for double_click in [false, true] {
        let (c, f, _) = ready().await;
        let path = "/home/folder";
        let token = c.status().row_token;
        pick(&c, path, false, false);
        assert!(!c.enter_folder(path.into(), token - 1, true));
        assert!(!c.enter_folder("/home/a".into(), token, true));
        assert_eq!(c.status().selected.len(), 1);
        assert!(c.enter_folder(path.into(), token, double_click));
        assert!(!c.enter_folder(path.into(), token, true));
        wait_for(|| !f.lists.lock().unwrap().is_empty()).await;
        f.lists
            .lock()
            .unwrap()
            .remove(0)
            .1
            .send(Ok(directory(path)))
            .unwrap();
        wait_for(|| !c.status().loading).await;
        pick(&c, "/home/folder/a", true, false);
        let status = c.status();
        assert_eq!(status.selected.len(), 1);
        assert_eq!(
            status.selected[0].path,
            if double_click { "/home/folder/a" } else { path }
        );
    }
}
