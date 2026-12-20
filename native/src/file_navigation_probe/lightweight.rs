//! Exercise the real window/tray loop with controlled remote jobs. No saved SSH targets.
use super::*;
mod picker;
use crate::{files_probe::upload, lifecycle, lifecycle_probe, TabView};
use fstty_backend::native::TrayEvent;
use fstty_core::{
    device_panel,
    file_tasks::{Controller, FutureResult, Operation},
    models::{DeviceMetricsSnapshot, PermissionPatch, TransferConflictDecision, TransferJobState},
    native_lifecycle::Phase,
};
use local_drop::Event;
use std::{cell::RefCell, rc::Weak, sync::atomic::AtomicUsize, time::Instant};

// A new window can expose the restored model before it has a renderable frame.
// Defer mutations until capture succeeds. Probe::check still bounds every retry.
fn capture_restored(ui: &NativeWindow, name: &str) -> bool {
    if crate::workspace_probe::capture(ui, name) {
        return true;
    }
    ui.window().request_redraw();
    false
}

struct Metrics {
    primary: Target,
    calls: AtomicUsize,
}
impl device_panel::Store for Metrics {
    fn snapshot(&self, target: Target) -> FutureResult<'_, DeviceMetricsSnapshot> {
        let n = self.calls.fetch_add(1, Ordering::AcqRel) + 1;
        let other = target != self.primary;
        let mut data =
            crate::files_probe::devices::sample_snapshot(target, 600_000 + n as u64, true);
        if other {
            let status = data.status.as_mut().unwrap();
            status.os = Some("BSD".into());
            status.architecture = None;
            status.cpu_percent = Some(12);
        }
        Box::pin(async move { Ok(data) })
    }
}
fn point(ui: &NativeWindow, x: f32, y: f32) {
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(x, y),
        });
}

pub(super) fn requested() -> bool {
    std::env::args().any(|s| {
        matches!(
            s.as_str(),
            "--smoke-file-lightweight" | "--smoke-file-lightweight-en"
        )
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Select,
    Panel,
    Columns,
    ModifiedColumn,
    ColumnsReady,
    Picker,
    Drop,
    Upload,
    WarmUp(Instant),
    Transferring,
    Idle,
    Conflict,
    Resume,
    Cancel,
    CancelWithNotice,
    Download,
    DownloadDone,
    EmptyDirectories,
    Permissions,
    Partial,
    OtherTab,
    Return,
    Verify,
    ShortName,
    Hover,
    Tooltip,
    Chooser,
    Starting,
    StartFailed,
    RetryChooser,
    RetryStarted,
    NarrowTransfer,
    JobHint(Instant),
    LongNotice,
    NoticeReady,
    NoticeScrolled,
    NoticeEnd,
    NoticeReplaced,
    CheckReset,
    Cleared,
    Finish,
    NextUpload,
    Handoff,
    Refreshed,
    Cleanup,
    CleanupRestored,
    Local,
    Done,
}
fn cleanup_notice(english: bool) -> String {
    let label = if english {
        "Could not remove the partial download"
    } else {
        "本地临时文件清理未确认"
    };
    format!(
        r"{label} C:\Downloads\中文目录\.fstty-62087914-ba45-47b5-8565-281c40ad149d.part (os error 32)"
    )
}

fn click(ui: &NativeWindow, position: slint::LogicalPosition) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let button = PointerEventButton::Left;
    point(ui, position.x, position.y);
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
}

fn notice_position(ui: &NativeWindow) -> slint::LogicalPosition {
    slint::LogicalPosition::new(ui.get_files_panel_x() + 42., ui.get_files_notice_y())
}

fn resize_column(ui: &NativeWindow, edge: f32, delta: f32, key: slint::platform::Key) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let selection = (ui.get_files_active(), ui.get_files_selected_count());
    let scroll = ui.get_files_scroll_y();
    let x = ui.get_files_view_x() + ui.get_files_scroll_x() + edge;
    let y = ui.get_files_view_y() + 12.;
    let button = PointerEventButton::Left;
    point(ui, x, y);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: slint::LogicalPosition::new(x, y),
        button,
    });
    point(ui, x + delta / 2., y);
    point(ui, x + delta, y);
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: slint::LogicalPosition::new(x + delta, y),
        button,
    });
    assert!(ui.get_files_controls_focused() && !ui.get_files_list_focused());
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    assert_eq!(
        selection,
        (ui.get_files_active(), ui.get_files_selected_count())
    );
    assert_eq!(scroll, ui.get_files_scroll_y());
    assert!(!ui.get_files_drag_held() && !ui.get_files_drag_active());
}

fn assert_columns(ui: &NativeWindow) {
    assert_eq!(ui.get_files_name_width(), 180);
    assert_eq!(ui.get_files_size_width(), 88);
    assert_eq!(ui.get_files_modified_width(), 168);
}

fn drag_horizontal_bar(ui: &NativeWindow) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let active = ui.get_files_active();
    let selected = ui.get_files_selected_count();
    let position = slint::LogicalPosition::new(
        ui.get_files_view_x() + 48.,
        ui.get_files_view_y() + ui.get_files_view_height() + 7.,
    );
    let button = PointerEventButton::Left;
    point(ui, position.x, position.y);
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    let position = slint::LogicalPosition::new(position.x + 60., position.y);
    point(ui, position.x, position.y);
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    assert!(ui.get_files_scroll_x() < -1., "horizontal bar did not move");
    assert_eq!(ui.get_files_scroll_y(), 0.);
    assert_eq!(ui.get_files_active(), active);
    assert_eq!(ui.get_files_selected_count(), selected);
    assert!(crate::workspace_probe::capture(ui, "horizontal-scroll"));
    ui.set_files_scroll_x(0.);
}

fn many_notices(ui: &NativeWindow) -> String {
    let notice = cleanup_notice(ui.get_settings_english());
    (1..=40)
        .map(|i| format!("{i:02}. {notice}"))
        .collect::<Vec<_>>()
        .join("\n")
}

struct State {
    step: Step,
    picker: picker::Probe,
    cleanup_notice: String,
    window: Option<slint::Weak<NativeWindow>>,
    views: Vec<Weak<RefCell<slint_term::TerminalBinding>>>,
    ids: Vec<String>,
    detached: usize,
    release: Option<oneshot::Sender<()>>,
    paused: Option<(Instant, usize)>,
}
struct Probe {
    started: Instant,
    state: RefCell<State>,
    terminals: Vec<TerminalHandle>,
    remote: Arc<Fixture>,
    port: upload::Fixture,
    tasks: Controller,
    devices: device_panel::Controller,
    metrics: Arc<Metrics>,
    target: Target,
}
impl Probe {
    fn check(&self, mode: &lifecycle::Runtime) {
        assert!(
            self.started.elapsed() < Duration::from_secs(60),
            "lightweight timeout {:?}, {:?}, {:?}",
            self.state.borrow().step,
            mode.phase(),
            mode.error()
        );
    }
    fn reads(&self) -> usize {
        self.remote
            .queries()
            .iter()
            .filter(|(t, p)| t == &self.target && p == "/home/A")
            .count()
    }
}
impl State {
    fn detach(
        &mut self,
        ui: &NativeWindow,
        mode: &lifecycle::Runtime,
        tabs: &RefCell<Vec<TabView>>,
        next: Step,
    ) {
        if next != Step::StartFailed {
            assert!(ui.get_files_job_visible() && ui.get_files_job_enabled());
        }
        assert!(!ui.get_files_upload_enabled());
        self.window = Some(ui.as_weak());
        self.views = tabs
            .borrow()
            .iter()
            .filter_map(|t| t.binding.as_ref().map(Rc::downgrade))
            .collect();
        assert!(!self.views.is_empty());
        ui.invoke_light_enter();
        assert_eq!(mode.phase(), Phase::Confirming);
        ui.invoke_light_confirm(false);
        self.step = next;
    }
    fn restored(&self, ui: &NativeWindow) {
        assert!(ui.get_files_open() && ui.get_files_job_visible());
        assert_eq!(ui.get_files_directory(), "/home/A");
        assert_eq!(ui.get_files_job_id().as_str(), self.ids.last().unwrap());
        assert!(ui.get_files_job_error().is_empty());
    }
}
impl lifecycle_probe::Observer for Probe {
    fn visible(
        &self,
        ui: &NativeWindow,
        mode: &lifecycle::Ui,
        tabs: &Rc<RefCell<Vec<TabView>>>,
        key: &crate::KeyHandler,
    ) {
        let mode = mode.runtime();
        self.check(mode);
        if mode.phase() != Phase::Normal || tabs.borrow().len() != 3 {
            return;
        }
        let mut s = self.state.borrow_mut();
        if s.window.is_some() {
            return;
        }
        let ready =
            ui.get_files_directory() == "/home/A" && !ui.get_files_busy() && ui.get_files_open();
        let active = ui.get_files_job_visible() && ui.get_files_job_enabled();
        if ready && ui.get_files_job_visible() {
            assert!(ui.get_files_job_fill_start().abs() < 0.01);
            assert!((ui.get_files_job_fill_ratio() - ui.get_files_job_progress()).abs() < 0.001);
        }
        let id = ui.get_files_job_id().to_string();
        match s.step {
            Step::Select if ui.get_light_enabled() => {
                ui.invoke_select_tab(self.terminals[0].id().to_string().into());
                s.step = Step::Panel;
            }
            Step::Panel if ui.get_files_available() => {
                if !ui.get_files_open() {
                    ui.invoke_files_toggle();
                }
                if ready && ui.get_files_upload_enabled() {
                    ui.set_files_width(360);
                    s.step = Step::Columns;
                }
            }
            Step::Columns if ready && ui.get_files_panel_width() <= 360. => {
                resize_column(ui, 140., 32., slint::platform::Key::RightArrow);
                assert_eq!(ui.get_files_name_width(), 180);
                resize_column(ui, 252., 24., slint::platform::Key::LeftArrow);
                assert_eq!(ui.get_files_size_width(), 88);
                ui.set_files_scroll_x(-146.);
                s.step = Step::ModifiedColumn;
            }
            Step::ModifiedColumn => {
                assert!(ui.get_files_scroll_x() < -100.);
                resize_column(ui, 400., 28., slint::platform::Key::RightArrow);
                assert_columns(ui);
                s.step = Step::ColumnsReady;
            }
            Step::ColumnsReady => {
                assert_columns(ui);
                assert!(crate::workspace_probe::capture(ui, "resized-columns"));
                ui.set_files_scroll_x(0.);
                ui.set_files_width(460);
                ui.invoke_files_upload();
                s.step = Step::Picker;
            }
            Step::Picker if ui.get_upload_open() => {
                ui.invoke_light_enter();
                assert_eq!(mode.phase(), Phase::Normal);
                if s.picker.advance(ui, key, &self.port) {
                    ui.invoke_upload_cancel();
                    assert!(!ui.get_upload_open());
                    assert_eq!(ui.get_upload_rows().row_count(), 0);
                    assert_eq!(ui.get_upload_basket().row_count(), 0);
                    s.step = Step::Drop;
                }
            }
            Step::Drop if !ui.get_upload_open() && ready && ui.get_files_upload_enabled() => {
                let paths = self.port.drag_paths();
                Event::Hover(paths.clone(), None).send(ui);
                assert!(ui.get_files_local_hover());
                ui.invoke_light_enter();
                assert_eq!(mode.phase(), Phase::Normal);
                for path in paths {
                    Event::Release(path, 0).send(ui);
                }
                s.step = Step::Upload;
            }
            Step::Upload if active => {
                assert_eq!(ui.get_files_job_readout(), "0%");
                s.ids.push(id);
                self.port.progress(0, 4_194_304, 0, 2);
                s.step = Step::WarmUp(Instant::now());
            }
            Step::WarmUp(start) if start.elapsed() >= Duration::from_millis(250) => {
                assert_eq!(ui.get_files_job_readout(), "0% · 0 B/s");
                self.port.progress(2_097_152, 4_194_304, 0, 2);
                s.step = Step::Transferring;
            }
            Step::Transferring if ui.get_files_job_progress() == 0.5 => {
                assert!(ui.get_files_job_state().ends_with("1 / 2"));
                let readout = ui.get_files_job_readout();
                assert!(
                    readout.starts_with("50% · ") && readout.ends_with("MB/s"),
                    "{readout}"
                );
                assert!(crate::workspace_probe::capture(ui, "live-transfer"));
                s.step = Step::Idle;
            }
            Step::Idle if ui.get_files_job_readout() == "50% · 0 B/s" => {
                self.port.conflict();
                s.step = Step::Conflict;
            }
            Step::Conflict if ui.get_files_job_waiting() && ui.get_light_enabled() => {
                assert_eq!(ui.get_files_job_readout(), "50%");
                assert_eq!(self.reads(), 1);
                s.detach(ui, mode, tabs, Step::Resume);
            }
            Step::Resume if ready && active && ui.get_files_job_waiting() => {
                s.restored(ui);
                assert_eq!(ui.get_files_job_readout(), "50%");
                assert_eq!(ui.get_files_job_conflict(), "fresh-drop");
                if !capture_restored(ui, "restored-conflict") {
                    return;
                }
                ui.invoke_files_job_action(id.clone().into(), "old".into(), 1);
                ui.invoke_files_job_action(id.into(), "fresh-drop".into(), 2);
                s.step = Step::Cancel;
            }
            Step::Cancel if active && !ui.get_files_job_waiting() => {
                assert_eq!(
                    self.port.commands(),
                    [(id, Some(TransferConflictDecision::Skip))]
                );
                self.remote.mutations.reset_delete();
                self.port.set_job(TransferJobState::Running, 1, None);
                self.port.notice(many_notices(ui));
                s.step = Step::CancelWithNotice;
            }
            Step::CancelWithNotice if active && ui.get_files_notice_range() > 500. => {
                let position = slint::LogicalPosition::new(
                    ui.get_files_panel_x() + ui.get_files_panel_width() - 44.,
                    ui.get_files_cancel_y(),
                );
                assert!(crate::workspace_probe::capture(ui, "upload-notices"));
                self.port.notice(String::new());
                click(ui, position);
                s.step = Step::Download;
            }
            Step::Download
                if ready
                    && ui.get_files_upload_enabled()
                    && ui.get_files_rows().row_count() == 3 =>
            {
                s.restored(ui);
                assert_eq!(self.reads(), 2);
                assert_eq!(ui.get_files_job_readout(), "50%");
                assert!(ui.get_files_job_counts().contains('1'));
                assert!(
                    ui.get_files_job_state().contains("保留")
                        || ui.get_files_job_state().contains("retained")
                );
                self.tasks
                    .begin(
                        self.target.clone(),
                        Operation::DownloadBatch {
                            remote_paths: vec!["/home/A/folder".into()],
                            local_directory: crate::ssh_probe::data_directory()
                                .unwrap()
                                .to_string_lossy()
                                .into_owned(),
                        },
                    )
                    .unwrap();
                s.step = Step::DownloadDone;
            }
            Step::DownloadDone if active && ui.get_light_enabled() && !s.ids.contains(&id) => {
                s.ids.push(id);
                self.port.progress(0, 0, 1, 4);
                s.step = Step::EmptyDirectories;
            }
            Step::EmptyDirectories if active && ui.get_files_job_progress() == 0.25 => {
                assert_eq!(ui.get_files_job_readout(), "25% · 0 B/s");
                s.detach(ui, mode, tabs, Step::Permissions);
            }
            Step::Permissions
                if ready && ui.get_files_upload_enabled() && ui.get_files_job_visible() =>
            {
                s.restored(ui);
                assert_eq!(self.reads(), 2);
                assert_eq!(ui.get_files_job_progress(), 1.);
                assert_eq!(ui.get_files_job_readout(), "100%");
                assert!(ui.get_files_job_counts().contains('4'));
                if !capture_restored(ui, "restored-download") {
                    return;
                }
                self.tasks
                    .begin(
                        self.target.clone(),
                        Operation::Permissions {
                            paths: vec!["/home/A/folder".into()],
                            recursive: true,
                            file_patch: PermissionPatch {
                                mask: 0o100,
                                value: 0o100,
                            },
                            directory_patch: PermissionPatch { mask: 0, value: 0 },
                        },
                    )
                    .unwrap();
                s.step = Step::Partial;
            }
            Step::Partial if active && ui.get_light_enabled() && !s.ids.contains(&id) => {
                s.ids.push(id);
                s.detach(ui, mode, tabs, Step::OtherTab);
            }
            Step::OtherTab
                if ready && ui.get_files_upload_enabled() && ui.get_files_job_visible() =>
            {
                s.restored(ui);
                assert_eq!(self.reads(), 3);
                assert_eq!(ui.get_files_job_readout(), "40%");
                assert!(ui.get_files_job_counts().contains("2 / 5"));
                assert!(
                    ui.get_files_job_state().contains("保留")
                        || ui.get_files_job_state().contains("retained")
                );
                if !capture_restored(ui, "restored-permissions") {
                    return;
                }
                ui.invoke_select_tab(self.terminals[1].id().to_string().into());
                s.step = Step::Return;
            }
            Step::Return
                if ui.get_files_directory() == "/home/B" && ui.get_device_os() == "BSD" =>
            {
                assert!(!ui.get_files_job_visible());
                assert!(!ui.get_files_job_enabled() && !ui.get_files_job_waiting());
                assert!(ui.get_files_job_id().is_empty() && ui.get_files_job_readout().is_empty());
                assert_eq!(ui.get_files_job_progress(), 0.);
                assert_eq!(ui.get_device_cpu(), "12%");
                point(ui, ui.get_device_os_x(), ui.get_device_os_y());
                s.step = Step::ShortName;
            }
            Step::ShortName => {
                assert!(!ui.get_device_os_tip_visible());
                point(ui, 0., 0.);
                ui.invoke_select_tab(self.terminals[0].id().to_string().into());
                s.step = Step::Verify;
            }
            Step::Verify if ready => {
                s.restored(ui);
                assert_eq!(s.detached, 3);
                assert_eq!(self.reads(), 3);
                self.port.assert_lightweight_jobs(&self.target, &s.ids[..2]);
                assert_eq!(
                    self.port.commands(),
                    [
                        (s.ids[0].clone(), Some(TransferConflictDecision::Skip)),
                        (s.ids[0].clone(), None)
                    ]
                );
                assert!(ui.get_device_os().contains("Fixture"));
                ui.set_files_width(300);
                s.step = Step::Hover;
            }
            Step::Hover if ui.get_files_panel_width() <= 300. => {
                point(ui, ui.get_device_os_x(), ui.get_device_os_y());
                s.step = Step::Tooltip;
            }
            Step::Tooltip => {
                assert!(
                    ui.get_device_os_tip_visible(),
                    "long OS text must be available on hover at {}, {}",
                    ui.get_device_os_x(),
                    ui.get_device_os_y()
                );
                assert!(crate::workspace_probe::capture(ui, "device-full-name"));
                point(ui, 0., 0.);
                assert!(!ui.get_device_os_tip_visible());
                s.release = Some(self.port.hold_next_download());
                upload::Fixture::select_folder(ui);
                s.step = Step::Chooser;
            }
            Step::Chooser if self.port.choose_directory(ui, 1) => {
                // Desktop completion and the next view tick can be separated.
                ui.invoke_light_enter();
                assert_eq!(mode.phase(), Phase::Normal);
                s.step = Step::Starting;
            }
            Step::Starting if self.port.download_count() == 2 && ui.get_light_enabled() => {
                s.detach(ui, mode, tabs, Step::StartFailed);
            }
            Step::StartFailed
                if ready
                    && ui
                        .get_app_notice_text()
                        .contains("fixture delayed download failed") =>
            {
                assert_eq!(ui.get_files_width(), 300);
                assert_columns(ui);
                assert!(ui.get_files_open());
                let (_, n) = s.paused.unwrap();
                if self
                    .devices
                    .status(&self.target)
                    .snapshot
                    .as_ref()
                    .is_none_or(|v| v.window_end_ms <= 600_000 + n as u64)
                {
                    return;
                }
                assert_eq!(s.detached, 4);
                assert_eq!(self.port.download_count(), 2);
                assert!(ui.get_files_upload_enabled());
                assert_eq!(ui.get_device_cpu(), "90%");
                assert!(ui.get_device_cpu_plot().iter().any(|p| !p.dot));
                if !capture_restored(ui, "restored-download-failure") {
                    return;
                }
                s.paused = None;
                ui.set_app_notice_text("".into());
                upload::Fixture::select_folder(ui);
                s.step = Step::RetryChooser;
            }
            Step::RetryChooser if self.port.choose_directory(ui, 2) => {
                assert!(!ui.get_app_notice_text().contains("fixture delayed"));
                s.step = Step::RetryStarted;
            }
            Step::RetryStarted if active && !s.ids.contains(&id) => {
                self.port.check_download_retry(&self.target, &s.ids);
                self.port.progress(1024, 4096, 1, 3);
                s.step = Step::NarrowTransfer;
            }
            Step::NarrowTransfer if ui.get_files_job_progress() == 0.25 => {
                assert_eq!(ui.get_files_job_readout(), "25% · 0 B/s");
                assert!(ui.get_files_job_state().ends_with("1 / 3"));
                let counts = ui.get_files_job_counts();
                assert!(counts.ends_with(if ui.get_settings_english() {
                    "\nActive 1 · Queued 1"
                } else {
                    "\n进行中 1 · 排队 1"
                }));
                assert!(!ui.get_files_upload_enabled());
                assert!(ui.get_files_panel_width() <= 300.);
                assert!(crate::workspace_probe::capture(ui, "narrow-transfer"));
                point(ui, ui.get_files_job_name_x(), ui.get_files_job_name_y());
                s.step = Step::JobHint(Instant::now());
            }
            Step::JobHint(since) if since.elapsed() >= Duration::from_millis(550) => {
                assert!(!ui.get_files_job_name().is_empty());
                assert_eq!(ui.get_files_hint(), ui.get_files_job_name());
                assert!(crate::workspace_probe::capture(ui, "job-name-hint"));
                point(ui, 2., 2.);
                ui.window().set_size(slint::LogicalSize::new(960., 640.));
                self.port.notice(many_notices(ui));
                s.step = Step::LongNotice;
            }
            Step::LongNotice if active && ui.get_files_job_error().starts_with("01. ") => {
                // Let Slint apply the changed viewport before testing notice input.
                s.step = Step::NoticeReady;
            }
            Step::NoticeReady => {
                use slint::platform::WindowEvent;
                let row = ui.get_files_active();
                assert_eq!(row, 1);
                let bottom = 24. + (row + 1) as f32 * 28. + ui.get_files_scroll_y();
                assert!(
                    (bottom - ui.get_files_view_height()).abs() < 1.,
                    "active download row must stay above the horizontal scrollbar"
                );
                // Scroll away from the active item deliberately. Notice wheel, End
                // and horizontal dragging must not bring that selection back.
                ui.set_files_scroll_y(0.);
                assert!(ui.get_files_hint().is_empty());
                assert!(crate::workspace_probe::capture(ui, "many-notices"));
                println!(
                    "File viewport with 40 notices: {} px, scroll range {}, cancel at {}, OS at {}",
                    ui.get_files_view_height(),
                    ui.get_files_notice_range(),
                    ui.get_files_cancel_y(),
                    ui.get_device_os_y()
                );
                assert!(
                    ui.get_files_view_height() >= 52.,
                    "header and first file must stay visible"
                );
                assert!(ui.get_device_os_y() <= 640.);
                assert!(ui.get_files_notice_y() < ui.get_files_cancel_y());
                assert!(ui.get_files_cancel_y() < ui.get_device_os_y() - 160.);
                assert!(ui.get_files_notice_range() > 500.);
                assert_eq!(ui.get_files_notice_offset(), 0.);
                let position = notice_position(ui);
                point(ui, position.x, position.y);
                ui.window().dispatch_event(WindowEvent::PointerScrolled {
                    position,
                    delta_x: 0.,
                    delta_y: -60.,
                });
                s.step = Step::NoticeScrolled;
            }
            Step::NoticeScrolled => {
                use slint::platform::WindowEvent;
                assert!(ui.get_files_notice_offset() > 0.);
                assert_eq!(ui.get_files_scroll_y(), 0.);
                click(ui, notice_position(ui));
                assert!(ui.get_files_controls_focused() && !ui.get_files_list_focused());
                ui.window().dispatch_event(WindowEvent::KeyPressed {
                    text: slint::platform::Key::End.into(),
                });
                ui.window().dispatch_event(WindowEvent::KeyReleased {
                    text: slint::platform::Key::End.into(),
                });
                s.step = Step::NoticeEnd;
            }
            Step::NoticeEnd => {
                assert!((ui.get_files_notice_offset() - ui.get_files_notice_range()).abs() < 1.);
                assert_eq!(ui.get_files_scroll_y(), 0.);
                assert!(crate::workspace_probe::capture(ui, "last-notice"));
                self.port.notice(format!(
                    "41. {}\n{}",
                    cleanup_notice(ui.get_settings_english()),
                    many_notices(ui)
                ));
                s.step = Step::NoticeReplaced;
            }
            Step::NoticeReplaced if ui.get_files_job_error().starts_with("41. ") => {
                // Property-change callbacks run after Slint updates the binding.
                s.step = Step::CheckReset;
            }
            Step::CheckReset => {
                assert!(ui.get_files_notice_range() > 500.);
                assert_eq!(ui.get_files_notice_offset(), 0.);
                assert!(crate::workspace_probe::capture(ui, "notice-reset"));
                drag_horizontal_bar(ui);
                self.port.notice(String::new());
                ui.window().set_size(slint::LogicalSize::new(1440., 920.));
                s.step = Step::Cleared;
            }
            Step::Cleared if ui.get_files_job_error().is_empty() => {
                self.port.set_job(TransferJobState::Completed, 3, None);
                s.step = Step::Finish;
            }
            Step::Finish if ui.get_files_upload_enabled() => {
                assert_eq!(ui.get_files_notice_offset(), 0.);
                assert_eq!(ui.get_files_job_progress(), 1.);
                assert!(!ui.get_app_notice_text().contains("fixture delayed"));
                assert_eq!(self.reads(), 3);
                s.ids.push(id);
                self.tasks
                    .begin(
                        self.target.clone(),
                        Operation::Upload {
                            directory: "/home/A".into(),
                            paths: self.port.drag_paths(),
                        },
                    )
                    .unwrap();
                s.step = Step::NextUpload;
            }
            Step::NextUpload
                if ready && active && ui.get_light_enabled() && !s.ids.contains(&id) =>
            {
                assert_eq!(ui.get_files_rows().row_count(), 3);
                s.ids.push(id);
                s.detach(ui, mode, tabs, Step::Handoff);
            }
            Step::Handoff if ready && active && ui.get_files_rows().row_count() == 4 => {
                s.restored(ui);
                assert!(!ui.get_files_job_state().contains('/'));
                assert_eq!(s.detached, 5);
                assert_eq!(self.reads(), 4);
                assert!(ui.get_files_rows().iter().any(|row| row.name == "a.txt"));
                assert_eq!(self.port.starts().len(), 2);
                assert_eq!(self.port.download_count(), 4);
                if !capture_restored(ui, "task-handoff") {
                    return;
                }
                // A release from the previous card must not cancel its successor.
                let old = &s.ids[s.ids.len() - 2];
                ui.invoke_files_job_action(old.as_str().into(), "".into(), 0);
                assert!(!self.tasks.job(&self.target).unwrap().1);
                self.port.set_job(TransferJobState::Completed, 1, None);
                s.step = Step::Refreshed;
            }
            Step::Refreshed if ready && ui.get_files_upload_enabled() => {
                assert_eq!(self.reads(), 4);
                assert_eq!(self.port.commands().len(), 2);
                assert_eq!(ui.get_files_job_readout(), "100%");
                println!("Detached upload to download: committed file visible, one refresh, stale cancel rejected.");
                self.tasks
                    .begin(
                        self.target.clone(),
                        Operation::Download {
                            remote_path: "/home/A/a.txt".into(),
                            local_path: crate::ssh_probe::data_directory()
                                .unwrap()
                                .join("cancel.txt")
                                .to_string_lossy()
                                .into_owned(),
                        },
                    )
                    .unwrap();
                s.step = Step::Cleanup;
            }
            Step::Cleanup if active && ui.get_light_enabled() && !s.ids.contains(&id) => {
                s.ids.push(id);
                s.cleanup_notice = cleanup_notice(ui.get_settings_english());
                s.detach(ui, mode, tabs, Step::CleanupRestored);
            }
            Step::CleanupRestored
                if ready && ui.get_files_upload_enabled() && ui.get_files_job_visible() =>
            {
                assert_eq!(ui.get_files_job_id().as_str(), s.ids.last().unwrap());
                assert_eq!(
                    ui.get_files_job_error().as_str(),
                    cleanup_notice(ui.get_settings_english())
                );
                assert!(!ui.get_files_job_enabled());
                assert!(ui
                    .get_files_job_state()
                    .contains(if ui.get_settings_english() {
                        "Cancelled"
                    } else {
                        "已取消"
                    }));
                assert_eq!(self.port.download_count(), 5);
                assert_eq!(self.reads(), 4);
                assert_eq!(s.detached, 6);
                if !capture_restored(ui, "restored-cancel-notice") {
                    return;
                }
                println!("Detached download: cleanup notice retained, no duplicate download.");
                ui.invoke_select_tab(self.terminals[2].id().to_string().into());
                s.step = Step::Local;
            }
            Step::Local if ui.get_active_tab() == 2 && !ui.get_files_available() => {
                assert!(!ui.get_files_open() && ui.get_files_requested());
                s.step = Step::Done;
                mode.exit();
            }
            _ => {}
        }
    }
    fn detached(&self, mode: &lifecycle::Runtime) {
        self.check(mode);
        if mode.phase() != Phase::Detached {
            return;
        }
        let mut s = self.state.borrow_mut();
        let cmd = &self.terminals[2];
        if let Some(window) = s.window.take() {
            assert!(window.upgrade().is_none());
            assert!(s.views.iter().all(|v| v.upgrade().is_none()));
            s.detached += 1;
            assert!(!self.tasks.available(&self.target));
            match s.step {
                Step::Resume => {
                    assert_eq!(
                        self.tasks.job(&self.target).unwrap().0.state,
                        TransferJobState::WaitingForConflict
                    );
                    cmd.try_input(TerminalInput::Write(
                        b"echo FSTTY_FILE_DETACHED_OK\r".to_vec(),
                    ))
                    .unwrap();
                }
                Step::Permissions => {
                    self.port.set_job(TransferJobState::Completed, 0, None);
                    self.port.progress(0, 0, 4, 4);
                }
                Step::CleanupRestored => self.port.cancel_download_with_notice(&s.cleanup_notice),
                Step::OtherTab => self.port.set_job(TransferJobState::Cancelled, 2, None),
                Step::Handoff => {
                    self.remote.mutations.commit_upload();
                    self.port.set_job(TransferJobState::Cancelled, 1, None);
                    self.tasks
                        .begin(
                            self.target.clone(),
                            Operation::Download {
                                remote_path: "/home/A/a.txt".into(),
                                local_path: crate::ssh_probe::data_directory()
                                    .unwrap()
                                    .join("handoff.txt")
                                    .to_string_lossy()
                                    .into_owned(),
                            },
                        )
                        .unwrap();
                }
                Step::StartFailed => {
                    s.paused = Some((Instant::now(), self.metrics.calls.load(Ordering::Acquire)));
                    s.release.take().unwrap().send(()).unwrap();
                }
                _ => panic!("unexpected detach {:?}", s.step),
            }
        }
        if s.step == Step::Handoff {
            let job = self.tasks.job(&self.target).unwrap().0;
            if job.direction != fstty_core::models::TransferJobDirection::Download {
                return;
            }
            assert_eq!(self.reads(), 3);
            if s.ids.last() != Some(&job.job_id) {
                s.ids.push(job.job_id);
            }
        }
        if let Some((since, n)) = s.paused {
            assert_eq!(self.metrics.calls.load(Ordering::Acquire), n);
            // Stay detached through an entire five-second device read interval.
            if since.elapsed() < Duration::from_millis(5250) || !self.tasks.available(&self.target)
            {
                return;
            }
        }
        if s.step != Step::Resume || lifecycle_probe::visible_text(cmd, "FSTTY_FILE_DETACHED_OK") {
            mode.signal(TrayEvent::Restore).unwrap();
            mode.signal(TrayEvent::Restore).unwrap();
        }
    }
}
pub(super) fn run(
    executor: &tokio::runtime::Runtime,
    app: &Workspace,
    choices: &mut Rc<catalogue::Runtime>,
    appearance: appearance::Runtime,
    shortcuts: fstty_core::shortcuts::Controller,
    remote: Arc<Fixture>,
    port: upload::Fixture,
) -> Result<(), Box<dyn std::error::Error>> {
    let host = remote.host.clone();
    executor.block_on(host.save_lightweight_preferences(false, false))?;
    let terminals = app.terminals();
    let target = terminals[0].file_connection().unwrap().target;
    let metrics = Arc::new(Metrics {
        primary: target.clone(),
        calls: AtomicUsize::new(0),
    });
    Rc::get_mut(choices)
        .ok_or("shared probe catalogue")?
        .devices = device_panel::Controller::new(metrics.clone(), executor.handle().clone());
    let mode = lifecycle::Runtime::new(
        host,
        app.clone(),
        appearance.clone(),
        shortcuts.clone(),
        choices.clone(),
        executor.handle().clone(),
    )?;
    let probe = Rc::new(Probe {
        started: Instant::now(),
        state: RefCell::new(State {
            step: Step::Select,
            picker: Default::default(),
            cleanup_notice: String::new(),
            window: None,
            views: vec![],
            ids: vec![],
            detached: 0,
            release: None,
            paused: None,
        }),
        target,
        devices: choices.devices.clone(),
        metrics,
        tasks: choices.files.tasks.clone(),
        terminals,
        remote,
        port,
    });
    lifecycle::run_windows(
        app,
        choices.clone(),
        appearance,
        shortcuts,
        mode,
        Some(probe.clone()),
    )?;
    assert_eq!(probe.state.borrow().step, Step::Done);
    executor.block_on(choices.layout.flush())?;
    let layout = probe.remote.host.native_layout()?;
    assert_eq!(layout.right_width, 300);
    assert!(!layout.right_collapsed);
    assert!(choices.sessions.status().groups.is_empty());
    Ok(())
}
