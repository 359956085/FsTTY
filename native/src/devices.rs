//! Read-only metric presentation. The SSH connection owns sampling and its history.
use crate::{runtime::Workspace, MetricSegment, NativeWindow, TabView};
use fstty_core::{
    device_panel::{self, Controller},
    models::DeviceStatus,
};
use slint::VecModel;
use std::{cell::RefCell, rc::Rc};
pub struct Ui {
    pub controller: Controller,
    workspace: Workspace,
    tabs: Rc<RefCell<Vec<TabView>>>,
    shown: Option<(fstty_core::remote_browser::Target, u64, bool)>,
}
impl Ui {
    pub fn new(
        controller: Controller,
        workspace: Workspace,
        tabs: Rc<RefCell<Vec<TabView>>>,
    ) -> Self {
        Self {
            controller,
            workspace,
            tabs,
            shown: None,
        }
    }
    pub fn sync(&mut self, ui: &NativeWindow) {
        let terminals = self.workspace.terminals();
        let live = terminals
            .iter()
            .filter_map(|t| t.file_connection().map(|c| c.target))
            .collect::<Vec<_>>();
        let current = self
            .tabs
            .borrow()
            .get(ui.get_active_tab() as usize)
            .filter(|t| terminals.iter().any(|v| v.same_instance(&t.terminal)))
            .and_then(|t| t.terminal.file_connection())
            .map(|c| c.target);
        let active = current
            .clone()
            .filter(|_| ui.get_files_open() && !ui.get_settings_open());
        self.controller.tick(active, &live);
        let Some(target) = current else {
            self.shown = None;
            ui.set_device_available(false);
            return;
        };
        let status = self.controller.status(&target);
        let english = ui.get_settings_english();
        if self.shown.as_ref() == Some(&(target.clone(), status.revision, english)) {
            return;
        }
        self.shown = Some((target, status.revision, english));
        let snapshot = status.snapshot.as_deref();
        let device = snapshot
            .and_then(|s| s.status.as_ref())
            .filter(|d| d.available);
        ui.set_device_available(device.is_some());
        ui.set_device_loading(status.loading);
        if let Some(d) = device {
            ui.set_device_cpu(percent(d.cpu_percent).into());
            ui.set_device_memory(percent(d.memory_percent).into());
            ui.set_device_disk(percent(d.disk_percent).into());
            ui.set_device_disk_ratio(d.disk_percent.unwrap_or(0).min(100) as f32 / 100.);
            ui.set_device_cores(
                d.cpu_cores
                    .map_or_else(
                        || "--".into(),
                        |c| {
                            if english {
                                format!("{c} cores")
                            } else {
                                format!("{c} 核")
                            }
                        },
                    )
                    .into(),
            );
            ui.set_device_memory_capacity(capacity(d.memory_used_gb, d.memory_total_gb).into());
            ui.set_device_disk_capacity(capacity(d.disk_used_gb, d.disk_total_gb).into());
            ui.set_device_os(os(d).into());
        } else {
            ui.set_device_os("--".into());
        }
        let latest = snapshot.and_then(|s| s.history.last());
        ui.set_device_upload(rate(latest.and_then(|s| s.network_upload_bytes_per_second)).into());
        ui.set_device_download(
            rate(latest.and_then(|s| s.network_download_bytes_per_second)).into(),
        );
        for memory in [false, true] {
            let segments = snapshot
                .map(|s| device_panel::sparkline(s, memory))
                .unwrap_or_default()
                .into_iter()
                .map(|p| MetricSegment {
                    x1: p.x1,
                    y1: p.y1,
                    x2: p.x2,
                    y2: p.y2,
                    dot: p.dot,
                })
                .collect::<Vec<_>>();
            let model = Rc::new(VecModel::from(segments)).into();
            if memory {
                ui.set_device_memory_plot(model)
            } else {
                ui.set_device_cpu_plot(model)
            }
        }
    }
}
fn percent(v: Option<u8>) -> String {
    v.map_or_else(|| "--".into(), |v| format!("{}%", v.min(100)))
}
fn capacity(used: Option<f64>, total: Option<f64>) -> String {
    match (used, total) {
        (Some(u), Some(t)) if u.is_finite() && t.is_finite() && u >= 0. && t >= 0. => {
            format!("{u:.1} / {t:.1} GB")
        }
        _ => "--".into(),
    }
}
fn rate(v: Option<f64>) -> String {
    let Some(mut v) = v.filter(|v| v.is_finite() && *v >= 0.) else {
        return "--".into();
    };
    let units = ["B/s", "KB/s", "MB/s", "GB/s"];
    let mut i = 0;
    while v >= 1024. && i < 3 {
        v /= 1024.;
        i += 1
    }
    if i == 0 {
        format!("{:.0} {}", v.round(), units[i])
    } else {
        format!("{v:.1} {}", units[i])
    }
}
fn os(d: &DeviceStatus) -> String {
    let name = d.os.as_deref().unwrap_or("--");
    match d.architecture.as_deref() {
        Some(arch) => format!("{name} ({arch})"),
        None => name.into(),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_invalid_values_and_units_are_readable() {
        assert_eq!(percent(None), "--");
        assert_eq!(percent(Some(255)), "100%");
        assert_eq!(capacity(Some(f64::NAN), Some(1.)), "--");
        assert_eq!(capacity(Some(0.), Some(2.)), "0.0 / 2.0 GB");
        assert_eq!(rate(None), "--");
        assert_eq!(rate(Some(-1.)), "--");
        assert_eq!(rate(Some(f64::INFINITY)), "--");
        assert_eq!(rate(Some(0.)), "0 B/s");
        assert_eq!(rate(Some(1536.)), "1.5 KB/s");
        assert_eq!(rate(Some(1024. * 1024.)), "1.0 MB/s");
    }
}
