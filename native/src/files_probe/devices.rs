//! Explicit acceptance only: real cache first, controlled metrics for gaps and unavailable states.
use super::*;
use fstty_core::{
    device_panel::{self, Store},
    file_tasks::FutureResult,
    models::{DeviceMetricSample, DeviceMetricsSnapshot, DeviceStatus},
    remote_browser::Target,
};
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize};
#[derive(Clone)]
pub(super) struct Fixture {
    port: Arc<Port>,
    hidden: Rc<std::cell::Cell<usize>>,
}
struct Port {
    host: NativeHost,
    mode: AtomicU8,
    calls: AtomicUsize,
    time: AtomicU64,
}
impl Fixture {
    pub fn new(host: NativeHost) -> Self {
        Self {
            port: Arc::new(Port {
                host,
                mode: AtomicU8::new(0),
                calls: AtomicUsize::new(0),
                time: AtomicU64::new(600_000),
            }),
            hidden: Default::default(),
        }
    }
    pub fn controller(&self, executor: tokio::runtime::Handle) -> device_panel::Controller {
        device_panel::Controller::new(self.port.clone(), executor)
    }
    pub fn advance(
        &self,
        ui: &NativeWindow,
        step: u8,
        other: uuid::Uuid,
        terminal: uuid::Uuid,
    ) -> Result<Option<(u8, u8)>, String> {
        let next = |s, d| Ok(Some((s, d)));
        match step {
            140 => {
                if !ui.get_device_available() {
                    return Ok(None);
                }
                check(
                    ui.get_device_os().contains("Ubuntu")
                        && !ui
                            .get_device_cpu_plot()
                            .iter()
                            .collect::<Vec<_>>()
                            .is_empty(),
                    "real cache metadata or CPU history missing",
                )?;
                if !crate::workspace_probe::capture(ui, "device-real") {
                    return Ok(None);
                }
                ui.invoke_files_toggle();
                next(141, 5)
            }
            141 => {
                check(!ui.get_files_open(), "right panel did not hide")?;
                self.hidden.set(self.port.calls.load(Ordering::Acquire));
                next(142, 12)
            }
            142 => {
                check(
                    self.hidden.get() == self.port.calls.load(Ordering::Acquire),
                    "hidden panel kept reading metrics cache",
                )?;
                self.port.mode.store(3, Ordering::Release);
                ui.invoke_files_toggle();
                next(143, 5)
            }
            143 => {
                if !ui.get_device_os().contains("Fixture") {
                    return Ok(None);
                }
                check(
                    ui.get_device_available()
                        && ui.get_device_cpu() == "90%"
                        && ui.get_device_upload() == "1.5 KB/s"
                        && ui.get_device_download() == "4.0 KB/s"
                        && ui.get_device_cpu_plot().iter().any(|p| !p.dot),
                    "controlled metrics or gapped chart missing",
                )?;
                ui.window().set_size(slint::LogicalSize::new(960., 640.));
                ui.set_files_width(300);
                next(144, 5)
            }
            144 => {
                if !crate::workspace_probe::capture(ui, "device-narrow") {
                    return Ok(None);
                }
                ui.invoke_select_tab(other.to_string().into());
                next(145, 5)
            }
            145 => {
                check(
                    !ui.get_files_open() && !ui.get_device_available(),
                    "device metrics leaked into dormant local tab",
                )?;
                self.hidden.set(self.port.calls.load(Ordering::Acquire));
                next(146, 12)
            }
            146 => {
                check(
                    self.hidden.get() == self.port.calls.load(Ordering::Acquire),
                    "local tab read SSH metrics",
                )?;
                ui.invoke_select_tab(terminal.to_string().into());
                next(147, 5)
            }
            147 => {
                check(
                    ui.get_device_available() && ui.get_device_cpu() == "90%",
                    "SSH cache did not reattach",
                )?;
                self.port.mode.store(4, Ordering::Release);
                ui.invoke_files_toggle();
                next(148, 4)
            }
            148 => {
                self.hidden.set(self.port.calls.load(Ordering::Acquire));
                ui.invoke_files_toggle();
                next(149, 5)
            }
            149 => {
                if self.port.calls.load(Ordering::Acquire) == self.hidden.get() {
                    return Ok(None);
                }
                check(
                    ui.get_device_available() && ui.get_device_cpu() == "90%",
                    "cache read failure cleared previous metrics",
                )?;
                self.port.mode.store(2, Ordering::Release);
                ui.invoke_files_toggle();
                next(150, 4)
            }
            150 => {
                ui.invoke_files_toggle();
                next(151, 5)
            }
            151 => {
                if ui.get_device_available() {
                    return Ok(None);
                }
                check(!ui.get_device_loading(), "unavailable result left spinner")?;
                if !crate::workspace_probe::capture(ui, "device-unavailable") {
                    return Ok(None);
                }
                self.port.mode.store(3, Ordering::Release);
                ui.invoke_files_toggle();
                next(152, 4)
            }
            152 => {
                ui.invoke_files_toggle();
                next(153, 5)
            }
            153 => {
                if !ui.get_device_available() {
                    return Ok(None);
                }
                ui.window().set_size(slint::LogicalSize::new(1440., 920.));
                ui.set_files_width(400);
                next(16, 4)
            }
            _ => Err(format!("unexpected device fixture step {step}")),
        }
    }
}
impl Store for Port {
    fn snapshot(&self, t: Target) -> FutureResult<'_, DeviceMetricsSnapshot> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::AcqRel);
            match self.mode.load(Ordering::Acquire) {
                0 => Store::snapshot(&self.host, t).await,
                4 => Err(fstty_core::models::AppError::Internal(
                    "fixture cache unavailable".into(),
                )),
                mode => {
                    let end = self.time.fetch_add(1, Ordering::AcqRel);
                    Ok(sample_snapshot(t, end, mode != 2))
                }
            }
        })
    }
}
pub(crate) fn sample_snapshot(t: Target, end: u64, available: bool) -> DeviceMetricsSnapshot {
    let samples = [(0, Some(30)), (1, None), (2, Some(70)), (3, Some(90))]
        .into_iter()
        .map(|(i, v)| DeviceMetricSample {
            sampled_at_ms: end - 600_000 + i * 200_000,
            cpu_percent: v,
            memory_percent: v,
            network_download_bytes_per_second: Some(4096.),
            network_upload_bytes_per_second: Some(1536.),
        })
        .collect();
    DeviceMetricsSnapshot {
        connection_id: t.connection,
        status: Some(DeviceStatus {
            session_id: "fixture".into(),
            available,
            os: Some("Fixture 中文长系统名称 / Windows compatible test environment".into()),
            architecture: Some("x86_64".into()),
            uptime_seconds: Some(1),
            cpu_percent: Some(90),
            cpu_cores: Some(16),
            memory_percent: Some(40),
            memory_used_gb: Some(3.2),
            memory_total_gb: Some(8.),
            disk_percent: Some(70),
            disk_used_gb: Some(5.),
            disk_total_gb: Some(20.),
            network_received_bytes: None,
            network_transmitted_bytes: None,
        }),
        history: samples,
        window_end_ms: end,
    }
}
