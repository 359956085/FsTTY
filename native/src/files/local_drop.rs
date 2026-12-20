//! Winit exposes one event per path without coordinates. Observe it at the
//! application boundary, leaving the terminal SDK's per-window filter intact.
use super::*;
use fstty_core::file_tasks::local_drop::{Destination, Rejection};
use slint::winit_030::{
    winit::{
        event::WindowEvent,
        event_loop::ActiveEventLoop,
        window::{Window, WindowId},
    },
    CustomApplicationHandler, EventResult, WinitWindowAccessor,
};
use std::rc::Weak;

pub(crate) struct Handler;
pub(crate) struct Site {
    window: slint::Weak<NativeWindow>,
    files: Ui,
}

// One workspace window per UI thread. The backend outlives it across lightweight mode.
// Only show_window owns the registration, so it cannot retain a hidden view or drag.
thread_local! {
    static SITE: RefCell<Weak<Site>> = const { RefCell::new(Weak::new()) };
}

pub(crate) fn attach(ui: &NativeWindow, files: Ui) -> Rc<Site> {
    let site = Rc::new(Site {
        window: ui.as_weak(),
        files,
    });
    SITE.with(|s| s.replace(Rc::downgrade(&site)));
    site
}

impl CustomApplicationHandler for Handler {
    fn window_event(
        &mut self,
        _: &ActiveEventLoop,
        _: WindowId,
        _: Option<&Window>,
        window: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        if matches!(
            event,
            WindowEvent::HoveredFile(_)
                | WindowEvent::HoveredFileCancelled
                | WindowEvent::DroppedFile(_)
        ) {
            if let Some(window) = window {
                dispatch(window, event, cursor(window));
            }
        }
        EventResult::Propagate
    }
}

pub(crate) fn dispatch(window: &slint::Window, event: &WindowEvent, point: Option<[f32; 2]>) {
    let Some(site) = SITE.with(|s| s.borrow().upgrade()) else {
        return;
    };
    let Some(ui) = site.window.upgrade() else {
        return;
    };
    if std::ptr::eq(ui.window(), window) {
        site.files.local_event(&ui, event, point);
    }
}

#[cfg(windows)]
fn cursor(window: &slint::Window) -> Option<[f32; 2]> {
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(p: *mut Point) -> i32;
    }
    let mut point = Point { x: 0, y: 0 };
    // SAFETY: a writable, correctly sized Win32 POINT lives across this synchronous call.
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return None;
    }
    let origin = window
        .with_winit_window(|w| w.inner_position().ok())
        .flatten()?;
    logical(
        [point.x, point.y],
        [origin.x, origin.y],
        window.scale_factor(),
    )
}
#[cfg(not(windows))]
fn cursor(_: &slint::Window) -> Option<[f32; 2]> {
    None
}

#[cfg(any(windows, test))]
fn logical(point: [i32; 2], origin: [i32; 2], scale: f32) -> Option<[f32; 2]> {
    (scale.is_finite() && scale > 0.).then(|| {
        std::array::from_fn(|i| (i64::from(point[i]) - i64::from(origin[i])) as f32 / scale)
    })
}

fn hit(ui: &NativeWindow, p: Option<[f32; 2]>) -> bool {
    p.is_some_and(|[x, y]| {
        let left = ui.get_files_panel_x();
        let top = ui.get_files_panel_y();
        x >= left
            && y >= top
            && x < left + ui.get_files_panel_width()
            && y < top + ui.get_files_panel_height()
    })
}

impl Ui {
    fn destination(&self, ui: &NativeWindow) -> Option<Destination> {
        // Explorer may retain keyboard focus throughout an external drag.
        if !ui.get_files_enabled()
            || !ui.get_files_upload_enabled()
            || ui.get_files_drag_held()
            || ui.get_files_busy()
            || !ui.get_files_error().is_empty()
            || ui.get_files_directory().is_empty()
            || !self.download.borrow().idle()
            || self.desktop.status().busy
        {
            return None;
        }
        let (c, b) = self.valid(ui)?;
        let state = self.state.borrow();
        let revision = state.revision?;
        if b.revision() != revision || !self.runtime.tasks.available(&c.target) {
            return None;
        }
        Some(Destination {
            target: c.target,
            directory: ui.get_files_directory().to_string(),
            revision,
            view: state.token,
        })
    }

    fn local_event(&self, ui: &NativeWindow, event: &WindowEvent, point: Option<[f32; 2]>) {
        let inside = hit(ui, point);
        let mut batch = self.local_batch.borrow_mut();
        match event {
            WindowEvent::HoveredFile(path) => batch.hover(self.destination(ui), path),
            WindowEvent::HoveredFileCancelled => batch.cancel(),
            WindowEvent::DroppedFile(path) => {
                let result = batch.deliver(self.destination(ui).as_ref(), path, inside);
                drop(batch);
                ui.set_files_local_hover(false);
                match result {
                    Ok(Some((target, op))) => match self.runtime.tasks.begin(target.clone(), op) {
                        Ok(start) => {
                            self.runtime.task_starts.borrow_mut().push((target, start));
                            ui.set_files_upload_enabled(false);
                        }
                        Err(e) => ui.invoke_app_notice(e.to_string().into()),
                    },
                    Err(error) => {
                        let message = match (error, ui.get_settings_english()) {
                            (Rejection::Changed, true) => "Upload destination changed. Drop again.",
                            (Rejection::Changed, false) => "上传目标已变化，请重新拖入。",
                            (Rejection::InvalidPaths, true) => {
                                "Invalid or mismatched paths. Drop up to 256 files or folders."
                            }
                            (Rejection::InvalidPaths, false) => {
                                "拖入路径无效或不一致，单次最多 256 个文件或文件夹。"
                            }
                        };
                        ui.invoke_app_notice(message.into());
                    }
                    Ok(None) => {}
                }
                return;
            }
            _ => return,
        }
        ui.set_files_local_hover(inside && batch.ready());
    }

    pub(super) fn sync_local_drop(&self, ui: &NativeWindow) {
        // No cursor polling or directory snapshots on idle frames.
        let mut batch = self.local_batch.borrow_mut();
        if batch.active() {
            batch.validate(self.destination(ui).as_ref());
            ui.set_files_local_hover(batch.ready() && hit(ui, cursor(ui.window())));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn convert_client_point_at_current_dpi_on_negative_monitor() {
        for factor in [1., 1.25, 1.5, 2.] {
            assert_eq!(
                logical([-1750, 50], [-1900, -100], factor),
                Some([150. / factor; 2])
            );
        }
        for invalid in [0., -1., f32::NAN, f32::INFINITY] {
            assert_eq!(logical([1, 2], [3, 4], invalid), None);
        }
    }
}
