//! Explicit native-window fixture: real local enumeration and approved SSH browsing, fake upload/clipboard I/O.
use super::*;
use fstty_core::{
    models::*,
    remote_browser::Target,
    upload_picker::{FutureResult, Store},
};
use tokio::sync::watch;
#[derive(Clone)]
pub(crate) struct Fixture {
    port: Arc<Port>,
    root: String,
    chooser: Arc<super::Chooser>,
    with_download: bool,
}
struct Port {
    host: NativeHost,
    root: String,
    fail: AtomicBool,
    read_fail: AtomicBool,
    reverse_next_list: AtomicBool,
    download_gate: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    permission_ops: Mutex<Vec<(Target, fstty_core::file_tasks::Operation)>>,
    starts: Mutex<Vec<(Target, String, Vec<String>)>>,
    downloads: Mutex<Vec<(Target, fstty_core::file_tasks::Operation)>>,
    commands: Mutex<Vec<(String, Option<TransferConflictDecision>)>>,
    acks: Mutex<Vec<String>>,
    tx: Mutex<Option<watch::Sender<TransferJobSummary>>>,
}
fn stress_path(root: &str) -> String {
    std::path::Path::new(root)
        .join("picker-10000")
        .to_string_lossy()
        .into_owned()
}
impl Fixture {
    #[cfg(feature = "sdk-next")]
    pub(crate) fn stress_path(&self) -> String {
        stress_path(&self.root)
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn reverse_next_list(&self) {
        self.port.reverse_next_list.store(true, Ordering::Release);
    }
    pub(crate) fn for_drag(host: NativeHost, data: &std::path::Path) -> std::io::Result<Self> {
        Self::new(host, data, Default::default(), false)
    }
    pub(crate) fn drag_paths(&self) -> Vec<String> {
        ["目录中文", "a.txt"]
            .into_iter()
            .map(|name| {
                std::path::Path::new(&self.root)
                    .join(name)
                    .into_os_string()
                    .into_string()
                    .unwrap()
            })
            .collect()
    }
    pub(crate) fn starts(&self) -> Vec<(Target, String, Vec<String>)> {
        self.port.starts.lock().unwrap().clone()
    }
    pub(crate) fn fail_start(&self, value: bool) {
        self.port.fail.store(value, Ordering::Release);
    }
    pub(crate) fn conflict(&self) {
        self.set_job(TransferJobState::WaitingForConflict, 0, Some("fresh-drop"))
    }
    pub(crate) fn cancelled(&self) -> bool {
        let single = self.port.commands.lock().unwrap().len() == 1;
        single
            && self
                .port
                .tx
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|tx| tx.borrow().state == TransferJobState::Cancelled)
    }
    pub(super) fn new(
        host: NativeHost,
        data: &std::path::Path,
        chooser: Arc<super::Chooser>,
        with_download: bool,
    ) -> Result<Self, std::io::Error> {
        let root = data.join("upload-fixture");
        std::fs::create_dir_all(root.join("目录中文/empty"))?;
        for (name, bytes) in [
            ("a.txt", b"one\0\xff".as_slice()),
            (".hidden", b"hidden"),
            ("目录中文/child.txt", b"child"),
            (
                "a very long file name - 中文与空格 - 01234567890123456789.txt",
                b"long",
            ),
        ] {
            std::fs::write(root.join(name), bytes)?;
        }
        let root = root.to_string_lossy().into_owned();
        Ok(Self {
            root: root.clone(),
            chooser,
            with_download,
            port: Arc::new(Port {
                host,
                root,
                fail: AtomicBool::new(false),
                read_fail: AtomicBool::new(false),
                reverse_next_list: AtomicBool::new(false),
                download_gate: Default::default(),
                permission_ops: Default::default(),
                starts: Default::default(),
                downloads: Default::default(),
                commands: Default::default(),
                acks: Default::default(),
                tx: Default::default(),
            }),
        })
    }
    pub fn permissions_enabled(&self) -> bool {
        std::env::args().any(|a| {
            a == "--smoke-files-permissions"
                || a == "--smoke-files-permissions-en"
                || a == "--smoke-files-device"
                || a == "--smoke-files-device-en"
        })
    }
    pub fn permission_store(&self) -> Arc<dyn fstty_core::permission_editor::Store> {
        self.port.clone()
    }
    pub fn open_permission_theme(&self, ui: &NativeWindow) {
        remote_select(ui, ".cache", false);
        remote_select(ui, ".bashrc", true);
        permission_menu(ui);
    }
    pub fn task_store(&self) -> Arc<dyn fstty_core::file_tasks::Store> {
        self.port.clone()
    }
    pub fn store(&self) -> Arc<dyn Store> {
        self.port.clone()
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn desktop(&self) -> Arc<dyn fstty_core::desktop_actions::Platform> {
        Arc::new(super::Desktop {
            clipboard: Default::default(),
            chooser: self.chooser.clone(),
        })
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn hold_next_download(&self) -> tokio::sync::oneshot::Sender<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        *self.port.download_gate.lock().unwrap() = Some(rx);
        tx
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn select_folder(ui: &NativeWindow) {
        remote_select(ui, "folder", false);
        download_menu(ui);
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn choose_directory(&self, ui: &NativeWindow, n: usize) -> bool {
        if self.chooser.len() < n {
            return false;
        }
        assert_eq!(self.chooser.len(), n);
        assert!(
            matches!(self.chooser.last(),fstty_core::desktop_actions::Request::TransferDestination{owner,suggested_name:None,..} if owner == crate::window_owner(ui))
        );
        self.chooser
            .reply(Ok(
                fstty_core::desktop_actions::Outcome::TransferDestination(Some(self.root.clone())),
            ))
            .unwrap();
        true
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn download_count(&self) -> usize {
        self.port.downloads.lock().unwrap().len()
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn check_download_retry(&self, target: &Target, acknowledged: &[String]) {
        assert_eq!(*self.port.acks.lock().unwrap(), acknowledged);
        let ops = self.port.downloads.lock().unwrap();
        assert_eq!(ops.len(), 3);
        for (t, op) in &ops[1..] {
            assert_eq!(t, target);
            assert!(
                matches!(op, fstty_core::file_tasks::Operation::DownloadBatch {remote_paths,local_directory} if remote_paths == &["/home/A/folder"] && local_directory == &self.root)
            );
        }
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn commands(&self) -> Vec<(String, Option<TransferConflictDecision>)> {
        self.port.commands.lock().unwrap().clone()
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn assert_lightweight_jobs(&self, target: &Target, acknowledged: &[String]) {
        assert_eq!(*self.port.acks.lock().unwrap(), acknowledged);
        assert_eq!(
            self.starts(),
            vec![(target.clone(), "/home/A".into(), self.drag_paths())]
        );
        for records in [&self.port.downloads, &self.port.permission_ops] {
            let ops = records.lock().unwrap();
            assert_eq!(ops.len(), 1);
            assert_eq!(&ops[0].0, target);
        }
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn progress(&self, bytes: u64, total: u64, processed: u32, items: u32) {
        let tx = self.port.tx.lock().unwrap();
        tx.as_ref().unwrap().send_modify(|j| {
            j.details.phase = Some("transferring".into());
            j.details.item_total = items;
            j.details.processed_items = processed;
            j.transferred_bytes = bytes;
            j.total_bytes = total;
            j.details.total_directories = Some(if total == 0 { items } else { 0 });
            j.details.total_files = Some(if total == 0 { 0 } else { items });
            if total == 0 {
                j.details.completed_directories = processed;
                j.batch_total = 0;
                j.active_count = 0;
                j.queued_count = 0;
            } else {
                j.batch_total = items;
                j.active_count = 1;
                j.queued_count = items - processed - 1;
                if j.direction == TransferJobDirection::Download {
                    j.downloaded = processed;
                    j.batch_index = processed;
                } else {
                    j.uploaded = processed;
                    j.batch_index = processed + 1;
                }
            }
        });
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn notice(&self, message: String) {
        let tx = self.port.tx.lock().unwrap();
        tx.as_ref().unwrap().send_modify(|job| {
            job.message = (!message.is_empty()).then_some(message);
        });
    }
    #[cfg(feature = "sdk-next")]
    pub(crate) fn cancel_download_with_notice(&self, notice: &str) {
        let tx = self.port.tx.lock().unwrap();
        tx.as_ref().unwrap().send_modify(|j| {
            assert_eq!(j.direction, TransferJobDirection::Download);
            j.state = TransferJobState::Cancelled;
            j.active_count = 0;
            j.queued_count = 0;
            j.message = Some(notice.into());
        });
    }
    pub(crate) fn set_job(&self, state: TransferJobState, uploaded: u32, conflict: Option<&str>) {
        let tx = self.port.tx.lock().unwrap();
        let tx = tx.as_ref().unwrap();
        let mut j = tx.borrow().clone();
        j.state = state;
        j.details.phase = Some("transferring".into());
        if j.direction == TransferJobDirection::Download {
            j.downloaded = uploaded;
            j.active_count = 1;
            j.queued_count = 2;
        } else if j.direction == TransferJobDirection::Permissions {
            j.details.processed_items = uploaded;
            j.details.item_total = 5;
            j.details.changed_permissions = uploaded;
            j.details.phase = Some("applying".into());
        } else {
            j.uploaded = uploaded;
        }
        j.conflict_id = conflict.map(str::to_owned);
        j.details.total_files = Some(3);
        j.details.total_directories = Some(2);
        j.details.completed_directories = 1;
        j.transferred_bytes = if state == TransferJobState::Completed {
            10
        } else {
            5
        };
        j.total_bytes = 10;
        tx.send(j).unwrap();
    }
    pub fn advance(
        &self,
        ui: &NativeWindow,
        keyboard: &KeyHandler,
        step: u8,
        home: &str,
        other: uuid::Uuid,
        terminal: uuid::Uuid,
    ) -> Result<Option<(u8, u8)>, String> {
        let next = |s, d| Ok(Some((s, d)));
        let ready = || {
            !ui.get_upload_loading()
                && !ui.get_upload_busy()
                && !ui.get_upload_rows().iter().collect::<Vec<_>>().is_empty()
        };
        match step {
            50 => {
                ui.invoke_files_upload();
                check(
                    ui.get_upload_open() && ui.get_upload_remote().as_str() == home,
                    "upload did not freeze remote destination",
                )?;
                next(51, 5)
            }
            51 => {
                if !ready() {
                    return Ok(None);
                }
                check(
                    ui.get_upload_rows().iter().any(|r| r.name.contains("中文")),
                    "real local directory rows missing Chinese name",
                )?;
                pointer(ui, "目录中文", true);
                pointer(ui, "a.txt", true);
                check(
                    ui.get_upload_basket().row_count() == 2,
                    "mixed folder/file selection failed",
                )?;
                let r = find(ui, "目录中文");
                ui.invoke_upload_enter(r.path, r.token, false);
                next(52, 5)
            }
            52 => {
                if !ready() || !ui.get_upload_directory().ends_with("目录中文") {
                    return Ok(None);
                }
                pick(ui, "child.txt");
                check(
                    ui.get_upload_basket().row_count() == 2,
                    "child was not deduplicated against folder",
                )?;
                let parent = ui
                    .get_upload_basket()
                    .iter()
                    .find(|r| r.directory)
                    .ok_or("selected folder missing")?;
                ui.invoke_upload_remove(parent.path);
                pick(ui, "child.txt");
                check(
                    ui.get_upload_basket().row_count() == 2,
                    "cross-directory basket did not keep child and original file",
                )?;
                let missing = std::path::Path::new(&self.root)
                    .join("missing")
                    .to_string_lossy()
                    .into_owned();
                ui.set_upload_path(missing.clone().into());
                ui.invoke_upload_navigate(missing.into());
                next(53, 4)
            }
            53 => {
                if ui.get_upload_loading() {
                    return Ok(None);
                }
                check(
                    !ui.get_upload_error().is_empty()
                        && ui.get_upload_directory().ends_with("目录中文")
                        && ui.get_upload_path().ends_with("missing")
                        && ui.get_upload_basket().row_count() == 2,
                    "failed local path lost committed rows, draft or basket",
                )?;
                ui.invoke_upload_navigate(self.root.clone().into());
                next(54, 5)
            }
            54 => {
                if !ready() || ui.get_upload_directory().ends_with("目录中文") {
                    return Ok(None);
                }
                check(
                    keyboard(ui, "Escape", Modifiers::default(), false, false),
                    "picker Escape not consumed",
                )?;
                check(
                    !ui.get_upload_open() && ui.get_files_list_focused(),
                    "picker cancel did not restore file list focus",
                )?;
                ui.invoke_files_upload();
                next(70, 5)
            }
            70 => {
                if !ready() {
                    return Ok(None);
                }
                pointer(ui, "目录中文", false);
                check(
                    ui.get_upload_basket().row_count() == 1,
                    "Slint row pointer did not select folder",
                )?;
                pointer(ui, "目录中文", false);
                next(71, 5)
            }
            71 => {
                if !ready() || !ui.get_upload_directory().ends_with("目录中文") {
                    return Ok(None);
                }
                check(
                    ui.get_upload_basket().row_count() == 0,
                    "double click left entire directory selected",
                )?;
                check(
                    keyboard(
                        ui,
                        "ArrowUp",
                        Modifiers {
                            alt: true,
                            ..Default::default()
                        },
                        false,
                        false,
                    ),
                    "picker Alt+Up not consumed",
                )?;
                next(55, 5)
            }
            55 => {
                if !ready() {
                    return Ok(None);
                }
                check(
                    !ui.get_upload_directory().ends_with("目录中文"),
                    "reopened picker lost last accepted directory",
                )?;
                pick(ui, "a.txt");
                ui.invoke_select_tab(other.to_string().into());
                ui.invoke_upload_submit();
                next(75, 4)
            }
            75 => {
                check(
                    !ui.get_upload_open() && self.port.starts.lock().unwrap().is_empty(),
                    "changed connection submitted old picker selection",
                )?;
                ui.invoke_select_tab(terminal.to_string().into());
                next(76, 4)
            }
            76 => {
                ui.invoke_files_upload();
                next(77, 4)
            }
            77 => {
                if !ready() {
                    return Ok(None);
                }
                check(
                    ui.get_upload_basket().row_count() == 0,
                    "cancelled picker retained old submission basket",
                )?;
                pick(ui, "目录中文");
                pick(ui, "a.txt");
                self.port.fail.store(true, Ordering::Release);
                ui.invoke_upload_submit();
                next(56, 4)
            }
            56 => {
                if ui.get_upload_busy() {
                    return Ok(None);
                }
                check(
                    ui.get_upload_open()
                        && ui.get_upload_error().contains("fixture submit failed")
                        && ui.get_upload_basket().row_count() == 2,
                    "failed submit did not keep mixed selection",
                )?;
                if !crate::workspace_probe::capture(ui, "upload-picker-wide") {
                    return Ok(None);
                }
                ui.window().set_size(slint::LogicalSize::new(960., 640.));
                next(57, 8)
            }
            57 => {
                if !crate::workspace_probe::capture(ui, "upload-picker-narrow") {
                    return Ok(None);
                }
                ui.window().set_size(slint::LogicalSize::new(1440., 920.));
                self.port.fail.store(false, Ordering::Release);
                ui.invoke_upload_submit();
                next(58, 6)
            }
            58 => {
                if ui.get_upload_open() || !ui.get_files_job_visible() {
                    return Ok(None);
                }
                let starts = self.port.starts.lock().unwrap();
                check(
                    starts.len() == 2
                        && starts[1].0.tab == terminal
                        && starts[1].1 == home
                        && starts[1].2.len() == 2,
                    "upload did not use frozen target and compact selection",
                )?;
                drop(starts);
                self.set_job(
                    TransferJobState::WaitingForConflict,
                    0,
                    Some("fresh-conflict"),
                );
                next(59, 5)
            }
            59 => {
                if !ui.get_files_job_waiting() {
                    return Ok(None);
                }
                if !crate::workspace_probe::capture(ui, "upload-conflict") {
                    return Ok(None);
                }
                ui.invoke_files_job_action(ui.get_files_job_id(), "old-conflict".into(), 1);
                check(
                    self.port.commands.lock().unwrap().is_empty(),
                    "stale conflict decision accepted",
                )?;
                ui.invoke_files_job_action(ui.get_files_job_id(), ui.get_files_job_conflict(), 2);
                next(60, 5)
            }
            60 => {
                if ui.get_files_job_waiting() {
                    return Ok(None);
                }
                check(
                    self.port.commands.lock().unwrap().len() == 1,
                    "fresh skip not dispatched",
                )?;
                ui.invoke_select_tab(other.to_string().into());
                next(61, 4)
            }
            61 => {
                check(
                    !ui.get_files_job_visible(),
                    "upload card leaked into another terminal",
                )?;
                self.set_job(TransferJobState::Running, 2, None);
                ui.invoke_select_tab(terminal.to_string().into());
                next(62, 4)
            }
            62 => {
                check(
                    ui.get_files_job_visible() && ui.get_files_job_counts().contains('2'),
                    "background upload progress not reattached",
                )?;
                ui.invoke_files_job_action(ui.get_files_job_id(), ui.get_files_job_conflict(), 0);
                next(63, 5)
            }
            63 => {
                if ui.get_files_job_enabled() {
                    return Ok(None);
                }
                check(
                    ui.get_files_job_state().contains("保留")
                        || ui.get_files_job_state().contains("retained"),
                    "cancel summary missing retained-items scope",
                )?;
                ui.invoke_files_upload();
                next(64, 5)
            }
            64 => {
                if !ready() {
                    return Ok(None);
                }
                pick(ui, "a.txt");
                ui.invoke_upload_submit();
                next(65, 5)
            }
            65 => {
                if ui.get_upload_open() {
                    return Ok(None);
                }
                check(
                    self.port.acks.lock().unwrap().len() == 1,
                    "previous terminal job was not acknowledged before new upload",
                )?;
                self.set_job(TransferJobState::Completed, 3, None);
                next(66, 5)
            }
            66 => {
                if !crate::workspace_probe::capture(ui, "upload-completed") {
                    return Ok(None);
                }
                check(
                    ui.get_files_job_totals().contains('3')
                        && ui.get_files_job_totals().contains('2'),
                    "file and folder totals missing",
                )?;
                next(if self.with_download { 90 } else { 16 }, 4)
            }
            90 => {
                remote_select(ui, ".bashrc", false);
                download_menu(ui);
                next(91, 3)
            }
            91 => {
                if self.chooser.len() != 1 {
                    return Ok(None);
                }
                check(
                    matches!(self.chooser.last(),fstty_core::desktop_actions::Request::TransferDestination{owner,suggested_name:Some(ref name),..} if owner==crate::window_owner(ui)&&name==".bashrc"),
                    "single file chooser did not receive the real owner and suggested name",
                )?;
                self.chooser.reply(Ok(
                    fstty_core::desktop_actions::Outcome::TransferDestination(None),
                ))?;
                next(92, 4)
            }
            92 => {
                check(
                    self.port.downloads.lock().unwrap().is_empty() && ui.get_files_list_focused(),
                    "cancelled chooser started I/O or lost file list focus",
                )?;
                remote_select(ui, ".cache", false);
                remote_select(ui, ".bashrc", true);
                download_menu(ui);
                next(93, 3)
            }
            93 => {
                if self.chooser.len() != 2 {
                    return Ok(None);
                }
                check(
                    matches!(
                        self.chooser.last(),
                        fstty_core::desktop_actions::Request::TransferDestination {
                            suggested_name: None,
                            ..
                        }
                    ),
                    "mixed roots did not request a destination directory",
                )?;
                ui.invoke_select_tab(other.to_string().into());
                self.chooser.reply(Ok(
                    fstty_core::desktop_actions::Outcome::TransferDestination(Some(
                        self.root.clone(),
                    )),
                ))?;
                next(94, 4)
            }
            94 => {
                check(
                    self.port.downloads.lock().unwrap().is_empty(),
                    "late destination started transfer on a changed tab",
                )?;
                ui.invoke_select_tab(terminal.to_string().into());
                next(95, 4)
            }
            95 => {
                remote_select(ui, ".bashrc", false);
                download_menu(ui);
                next(96, 3)
            }
            96 => {
                if self.chooser.len() != 3 {
                    return Ok(None);
                }
                self.chooser
                    .reply(Err(AppError::Internal("fixture destination failed".into())))?;
                next(97, 4)
            }
            97 => {
                check(
                    self.port.downloads.lock().unwrap().is_empty()
                        && ui
                            .get_app_notice_text()
                            .contains("fixture destination failed"),
                    "destination failure did not remain retryable",
                )?;
                download_menu(ui);
                next(98, 3)
            }
            98 => {
                if self.chooser.len() != 4 {
                    return Ok(None);
                }
                self.chooser
                    .reply(Ok(fstty_core::desktop_actions::Outcome::Copied))?;
                next(99, 4)
            }
            99 => {
                check(
                    self.port.downloads.lock().unwrap().is_empty(),
                    "unexpected destination result started transfer",
                )?;
                download_menu(ui);
                next(100, 3)
            }
            100 => {
                if self.chooser.len() != 5 {
                    return Ok(None);
                }
                remote_select(ui, ".cache", false);
                self.chooser.reply(Ok(
                    fstty_core::desktop_actions::Outcome::TransferDestination(Some(
                        std::path::Path::new(&self.root)
                            .join("saved 中文.bin")
                            .to_string_lossy()
                            .into_owned(),
                    )),
                ))?;
                next(101, 4)
            }
            101 => {
                if self.port.downloads.lock().unwrap().len() != 1 {
                    return Ok(None);
                }
                let records = self.port.downloads.lock().unwrap();
                check(
                    records[0].0.tab == terminal
                        && matches!(&records[0].1,fstty_core::file_tasks::Operation::Download{remote_path,..} if remote_path.ends_with("/.bashrc")),
                    "changed selection replaced frozen single-file source",
                )?;
                drop(records);
                check(
                    (ui.get_files_job_state().contains("下载")
                        || ui.get_files_job_state().contains("Downloading"))
                        && ui.get_files_job_totals().contains('1')
                        && ui.get_files_job_totals().contains('0'),
                    "single download state or known counts missing",
                )?;
                self.set_job(
                    TransferJobState::WaitingForConflict,
                    0,
                    Some("download-fresh"),
                );
                next(102, 4)
            }
            102 => {
                if !ui.get_files_job_waiting() {
                    return Ok(None);
                }
                let n = self.port.commands.lock().unwrap().len();
                ui.invoke_files_job_action(ui.get_files_job_id(), "old-conflict".into(), 1);
                check(
                    self.port.commands.lock().unwrap().len() == n,
                    "stale download conflict accepted",
                )?;
                ui.invoke_files_job_action(ui.get_files_job_id(), ui.get_files_job_conflict(), 1);
                next(103, 4)
            }
            103 => {
                if ui.get_files_job_waiting() {
                    return Ok(None);
                }
                self.set_job(TransferJobState::Completed, 1, None);
                next(104, 4)
            }
            104 => {
                remote_select(ui, ".cache", false);
                remote_select(ui, ".bashrc", true);
                download_menu(ui);
                next(105, 3)
            }
            105 => {
                if self.chooser.len() != 6 {
                    return Ok(None);
                }
                self.chooser.reply(Ok(
                    fstty_core::desktop_actions::Outcome::TransferDestination(Some(
                        self.root.clone(),
                    )),
                ))?;
                next(106, 4)
            }
            106 => {
                if self.port.downloads.lock().unwrap().len() != 2 {
                    return Ok(None);
                }
                check(
                    matches!(&self.port.downloads.lock().unwrap()[1].1,fstty_core::file_tasks::Operation::DownloadBatch{remote_paths,..} if remote_paths.len()==2),
                    "mixed download roots not frozen",
                )?;
                self.set_job(TransferJobState::Running, 2, None);
                next(107, 4)
            }
            107 => {
                check(
                    ui.get_files_job_counts().contains('2')
                        && (ui.get_files_job_counts().contains("Queued")
                            || ui.get_files_job_counts().contains("排队")),
                    "batch progress or queue counts missing",
                )?;
                if !crate::workspace_probe::capture(ui, "download-batch-wide") {
                    return Ok(None);
                }
                ui.window().set_size(slint::LogicalSize::new(960., 640.));
                next(108, 8)
            }
            108 => {
                if !crate::workspace_probe::capture(ui, "download-batch-narrow") {
                    return Ok(None);
                }
                ui.window().set_size(slint::LogicalSize::new(1440., 920.));
                ui.invoke_select_tab(other.to_string().into());
                next(109, 4)
            }
            109 => {
                check(
                    !ui.get_files_job_visible(),
                    "download card leaked into another tab",
                )?;
                self.set_job(TransferJobState::Running, 3, None);
                ui.invoke_select_tab(terminal.to_string().into());
                next(110, 4)
            }
            110 => {
                check(
                    ui.get_files_job_counts().contains('3'),
                    "download did not reattach latest background state",
                )?;
                ui.invoke_files_job_action(ui.get_files_job_id(), ui.get_files_job_conflict(), 0);
                next(111, 4)
            }
            111 => {
                if ui.get_files_job_enabled() {
                    return Ok(None);
                }
                check(
                    ui.get_files_job_counts().contains('3')
                        && (ui.get_files_job_state().contains("保留")
                            || ui.get_files_job_state().contains("retained")),
                    "download cancellation lost completed-item counts",
                )?;
                if !crate::workspace_probe::capture(ui, "download-cancelled") {
                    return Ok(None);
                }
                next(if self.permissions_enabled() { 120 } else { 16 }, 4)
            }

            120 => {
                remote_select(ui, ".bashrc", false);
                remote_select(ui, ".bash_history", true);
                permission_menu(ui);
                next(121, 5)
            }
            121 => {
                if ui.get_permission_loading() {
                    return Ok(None);
                }
                check(
                    ui.get_permission_open() && !ui.get_permission_can_apply(),
                    "permission initial state changed",
                )?;
                check(
                    ui.get_permission_file_bits().iter().any(|b| b.state < 0),
                    "mixed permission bit missing",
                )?;
                ui.invoke_permission_octal(false, "888".into());
                next(122, 3)
            }
            122 => {
                check(
                    ui.get_permission_file_invalid() && !ui.get_permission_can_apply(),
                    "invalid octal accepted",
                )?;
                ui.invoke_permission_octal(false, "640".into());
                next(123, 3)
            }
            123 => {
                check(
                    ui.get_permission_can_apply(),
                    "valid permission draft rejected",
                )?;
                if !crate::workspace_probe::capture(ui, "permissions-mixed") {
                    return Ok(None);
                }
                check(
                    keyboard(ui, "Escape", Modifiers::default(), false, false),
                    "permission Escape was not consumed",
                )?;
                check(
                    !ui.get_permission_open() && ui.get_files_list_focused(),
                    "permission cancel focus not restored",
                )?;
                self.port.read_fail.store(true, Ordering::Release);
                permission_menu(ui);
                next(124, 5)
            }
            124 => {
                if ui.get_permission_loading() {
                    return Ok(None);
                }
                check(
                    !ui.get_permission_error().is_empty() && !ui.get_permission_can_apply(),
                    "permission read failure lost",
                )?;
                self.port.read_fail.store(false, Ordering::Release);
                ui.invoke_permission_retry();
                next(125, 5)
            }
            125 => {
                if ui.get_permission_loading() {
                    return Ok(None);
                }
                check(
                    ui.get_permission_error().is_empty(),
                    "permission read retry failed",
                )?;
                ui.invoke_permission_octal(false, "600".into());
                ui.invoke_select_tab(other.to_string().into());
                next(126, 4)
            }
            126 => {
                check(
                    !ui.get_permission_open()
                        && self.port.permission_ops.lock().unwrap().is_empty(),
                    "stale permission modal submitted",
                )?;
                ui.invoke_select_tab(terminal.to_string().into());
                next(127, 4)
            }
            127 => {
                self.open_permission_theme(ui);
                next(128, 5)
            }
            128 => {
                if ui.get_permission_loading() {
                    return Ok(None);
                }
                check(
                    ui.get_permission_has_directories(),
                    "directory permissions missing",
                )?;
                ui.invoke_permission_octal(true, "700".into());
                ui.invoke_permission_recurse(true);
                next(129, 3)
            }
            129 => {
                check(
                    !ui.get_permission_can_apply()
                        && ui.get_permission_file_octal().is_empty()
                        && ui.get_permission_directory_octal().is_empty(),
                    "recursion did not reset patches",
                )?;
                ui.invoke_permission_octal(false, "640".into());
                ui.invoke_permission_octal(true, "750".into());
                next(130, 3)
            }
            130 => {
                if !crate::workspace_probe::capture(ui, "permissions-recursive") {
                    return Ok(None);
                }
                self.port.fail.store(true, Ordering::Release);
                ui.invoke_permission_submit();
                next(131, 5)
            }
            131 => {
                if ui.get_permission_busy() {
                    return Ok(None);
                }
                check(
                    ui.get_permission_open()
                        && !ui.get_permission_error().is_empty()
                        && ui.get_permission_file_octal() == "640",
                    "permission submit failure lost draft",
                )?;
                self.port.fail.store(false, Ordering::Release);
                ui.invoke_permission_submit();
                next(132, 5)
            }
            132 => {
                if ui.get_permission_open() {
                    return Ok(None);
                }
                check(
                    !ui.get_files_upload_enabled(),
                    "permission job did not exclude upload",
                )?;
                let calls = self.port.permission_ops.lock().unwrap();
                match &calls.last().unwrap().1 {
                    fstty_core::file_tasks::Operation::Permissions {
                        paths,
                        recursive,
                        file_patch,
                        directory_patch,
                    } => check(
                        paths.len() == 2
                            && *recursive
                            && file_patch.value == 0o640
                            && directory_patch.value == 0o750,
                        "permission request classification wrong",
                    )?,
                    _ => return Err("permission operation missing".into()),
                };
                drop(calls);
                self.set_job(TransferJobState::Running, 2, None);
                next(133, 4)
            }
            133 => {
                check(
                    ui.get_files_job_state().contains("权限")
                        || ui.get_files_job_state().contains("permissions"),
                    "permission job mislabeled upload",
                )?;
                ui.invoke_select_tab(other.to_string().into());
                self.set_job(TransferJobState::Running, 3, None);
                next(134, 4)
            }
            134 => {
                check(
                    !ui.get_files_job_visible(),
                    "permission job leaked to local tab",
                )?;
                ui.invoke_select_tab(terminal.to_string().into());
                ui.window().set_size(slint::LogicalSize::new(960., 640.));
                next(135, 5)
            }
            135 => {
                check(
                    ui.get_files_job_counts().contains('3'),
                    "permission reattach lost latest state",
                )?;
                if !crate::workspace_probe::capture(ui, "permissions-task-narrow") {
                    return Ok(None);
                }
                ui.invoke_files_job_action(ui.get_files_job_id(), "".into(), 0);
                next(136, 5)
            }
            136 => {
                if ui.get_files_job_enabled() {
                    return Ok(None);
                }
                check(
                    ui.get_files_job_state().contains("保留")
                        || ui.get_files_job_state().contains("retained"),
                    "permission cancellation result missing",
                )?;
                if !crate::workspace_probe::capture(ui, "permissions-cancelled") {
                    return Ok(None);
                }
                ui.window().set_size(slint::LogicalSize::new(1440., 920.));
                next(
                    if std::env::args()
                        .any(|a| a == "--smoke-files-device" || a == "--smoke-files-device-en")
                    {
                        140
                    } else {
                        16
                    },
                    4,
                )
            }
            _ => Err(format!("unexpected upload fixture step {step}")),
        }
    }
}
fn find(ui: &NativeWindow, name: &str) -> crate::FileRow {
    ui.get_upload_rows()
        .iter()
        .find(|r| r.name == name)
        .unwrap()
}
fn pick(ui: &NativeWindow, name: &str) {
    let r = find(ui, name);
    ui.invoke_upload_select(r.path, r.token, true, false);
}
impl Store for Port {
    fn locations(&self) -> FutureResult<'_, LocalUploadLocations> {
        Box::pin(async {
            Ok(LocalUploadLocations {
                initial_path: Some(self.root.clone()),
                locations: vec![LocalUploadLocation {
                    label: "home".into(),
                    path: self.root.clone(),
                }],
            })
        })
    }
    fn list(&self, path: String) -> FutureResult<'_, LocalUploadDirectory> {
        if path == stress_path(&self.root) {
            let parent = self.root.clone();
            let reversed = self.reverse_next_list.swap(false, Ordering::AcqRel);
            return Box::pin(async move {
                let mut entries: Vec<_> = (0..10_000)
                    .map(|i| {
                        let name = if i == 5002 {
                            format!("本地文件-{i:05}-验收资料-01234567890123456789012345678901234567890123456789-最终版.txt")
                        } else {
                            format!("本地文件-{i:05}.txt")
                        };
                        LocalUploadEntry {
                            path: std::path::Path::new(&path)
                                .join(&name)
                                .to_string_lossy()
                                .into_owned(),
                            name,
                            kind: FileKind::File,
                            size: Some(i),
                            modified_at: None,
                        }
                    })
                    .collect();
                if reversed {
                    entries.reverse();
                }
                Ok(LocalUploadDirectory {
                    path,
                    parent: Some(parent),
                    entries,
                    truncated: true,
                })
            });
        }
        Store::list(&self.host, path)
    }
}
impl fstty_core::file_tasks::Store for Port {
    fn acknowledge(&self, id: String) -> FutureResult<'_, ()> {
        Box::pin(async move {
            self.acks.lock().unwrap().push(id);
            Ok(())
        })
    }

    fn start(
        &self,
        target: Target,
        operation: fstty_core::file_tasks::Operation,
    ) -> FutureResult<'_, watch::Receiver<TransferJobSummary>> {
        Box::pin(async move {
            let direction = match &operation {
                fstty_core::file_tasks::Operation::Upload { .. } => TransferJobDirection::Upload,
                fstty_core::file_tasks::Operation::Permissions { .. } => {
                    TransferJobDirection::Permissions
                }
                _ => TransferJobDirection::Download,
            };
            let single = matches!(
                operation,
                fstty_core::file_tasks::Operation::Download { .. }
            );
            match operation {
                fstty_core::file_tasks::Operation::Upload {
                    directory: remote,
                    paths,
                } => self
                    .starts
                    .lock()
                    .unwrap()
                    .push((target.clone(), remote, paths)),
                op @ fstty_core::file_tasks::Operation::Permissions { .. } => self
                    .permission_ops
                    .lock()
                    .unwrap()
                    .push((target.clone(), op)),
                op => self.downloads.lock().unwrap().push((target.clone(), op)),
            };
            if direction == TransferJobDirection::Download {
                let gate = self.download_gate.lock().unwrap().take();
                if let Some(gate) = gate {
                    gate.await.unwrap();
                    return Err(AppError::Connection(
                        "fixture delayed download failed".into(),
                    ));
                }
            }
            if self.fail.load(Ordering::Acquire) {
                return Err(AppError::Connection("fixture submit failed".into()));
            }
            let j = TransferJobSummary {
                details: Default::default(),
                job_id: uuid::Uuid::new_v4().to_string(),
                runtime_id: target.tab.to_string(),
                connection_id: target.connection,
                direction,
                file_name: "目录中文/a very long active file name - 0123456789.txt".into(),
                batch_index: 1,
                batch_total: if single { 1 } else { 2 },
                transferred_bytes: 0,
                total_bytes: 0,
                state: TransferJobState::Running,
                message: None,
                uploaded: 0,
                downloaded: 0,
                active_count: 0,
                queued_count: 0,
                conflict_id: None,
                skipped: 0,
                failed: 0,
            };
            let mut j = j;
            if !single {
                j.details.phase = Some("scanning".into());
            }
            let (tx, rx) = watch::channel(j);
            *self.tx.lock().unwrap() = Some(tx);
            Ok(rx)
        })
    }
    fn control(
        &self,
        id: String,
        decision: Option<(String, TransferConflictDecision)>,
    ) -> FutureResult<'_, ()> {
        Box::pin(async move {
            let tx = self.tx.lock().unwrap();
            let tx = tx.as_ref().unwrap();
            let mut j = tx.borrow().clone();
            assert_eq!(j.job_id, id);
            let decision = decision.map(|(token, d)| {
                assert_eq!(j.conflict_id.as_ref(), Some(&token));
                d
            });
            self.commands.lock().unwrap().push((id, decision));
            j.state = if decision.is_some() {
                TransferJobState::Running
            } else {
                TransferJobState::Cancelled
            };
            j.conflict_id = None;
            tx.send(j).unwrap();
            Ok(())
        })
    }
}

pub(crate) fn pointer(ui: &NativeWindow, name: &str, checkbox: bool) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let index = ui
        .get_upload_rows()
        .iter()
        .position(|r| r.name == name)
        .unwrap();
    let position = slint::LogicalPosition::new(
        ui.get_upload_rows_x() + if checkbox { 14. } else { 60. },
        ui.get_upload_rows_y() + index as f32 * 32. + 16.,
    );
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

fn remote_select(ui: &NativeWindow, name: &str, ctrl: bool) {
    let row = ui.get_files_rows().iter().find(|r| r.name == name).unwrap();
    ui.invoke_focus_files_list();
    ui.invoke_files_select(row.path, row.token, ctrl, false);
}
fn download_menu(ui: &NativeWindow) {
    let row = ui.get_files_rows().iter().find(|r| r.selected).unwrap();
    ui.invoke_files_context(row.path, row.token, ui.get_files_panel_x() + 16., 190.);
    let action = ui
        .get_file_menu_items()
        .iter()
        .find(|r| r.action == 9)
        .expect("download menu item missing");
    ui.invoke_file_menu_action(action.action, action.token);
}

impl fstty_core::permission_editor::Store for Port {
    fn read(&self, _: Target, paths: Vec<String>) -> FutureResult<'_, Vec<RemotePermissionEntry>> {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            if self.read_fail.load(Ordering::Acquire) {
                return Err(AppError::Sftp("fixture permission read denied".into()));
            }
            Ok(paths
                .into_iter()
                .enumerate()
                .map(|(i, p)| {
                    let folder = p.ends_with("/.cache");
                    RemotePermissionEntry {
                        name: p.clone(),
                        path: p,
                        kind: if folder {
                            FileKind::Folder
                        } else {
                            FileKind::File
                        },
                        mode: Some(if folder {
                            0o42755
                        } else if i % 2 == 0 {
                            0o100644
                        } else {
                            0o100600
                        }),
                        size: 0,
                        owner: "1000".into(),
                        group: "100".into(),
                    }
                })
                .collect())
        })
    }
}
fn permission_menu(ui: &NativeWindow) {
    let r = ui.get_files_rows().iter().find(|r| r.selected).unwrap();
    ui.invoke_files_context(r.path, r.token, ui.get_files_panel_x() + 16., 190.);
    let a = ui
        .get_file_menu_items()
        .iter()
        .find(|r| r.action == 10)
        .expect("permission action missing");
    ui.invoke_file_menu_action(a.action, a.token);
}
