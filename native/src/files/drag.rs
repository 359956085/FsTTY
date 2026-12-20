//! UI hit testing only. FsTTY core owns the fenced gesture and accepted move.
use super::*;
use fstty_core::remote_browser::drag::{Frame, Gesture};
use slint::winit_030::WinitWindowAccessor;

pub(super) fn window_focused(ui: &NativeWindow) -> bool {
    ui.window().with_winit_window(|w| w.has_focus()) == Some(true)
}

#[derive(Default)]
pub(super) struct State {
    gesture: Option<Gesture>,
    zone_token: String,
    zones: Vec<(String, [f32; 4])>,
}
impl Ui {
    fn drag_frame(&self, ui: &NativeWindow) -> Option<Frame> {
        if !(self.runtime.drag_focused)(ui) || !self.download.borrow().idle() {
            return None;
        }
        let (c, b) = self.valid(ui)?;
        let revision = b.revision();
        if ui.get_files_busy()
            || b.revision() != self.state.borrow().revision?
            || !self.runtime.tasks.available(&c.target)
        {
            return None;
        }
        let selection = self
            .runtime
            .browsers
            .borrow()
            .get(&c.target.tab)?
            .selection
            .revision();
        Some(Frame {
            target: c.target,
            revision,
            token: self.state.borrow().token,
            selection,
            layout: [
                ui.get_files_view_x(),
                ui.get_files_view_y(),
                ui.get_files_view_width(),
                ui.get_files_view_height(),
                ui.get_files_scroll_x(),
                ui.get_files_scroll_y(),
                ui.get_files_crumb_view_x(),
                ui.get_files_crumb_view_y(),
                ui.get_files_crumb_view_width(),
                ui.get_files_crumb_view_height(),
                ui.get_files_crumb_offset(),
            ],
        })
    }
    fn drag_hit(&self, ui: &NativeWindow, frame: &Frame, point: [f32; 2]) -> Option<String> {
        let l = frame.layout;
        if inside(point, [l[6], l[7], l[8], l[9]]) {
            if self.drag.borrow().zone_token != frame.token.to_string() {
                return None;
            }
            return self
                .drag
                .borrow()
                .zones
                .iter()
                .find(|(_, r)| inside(point, *r))
                .map(|(p, _)| p.clone());
        }
        if !inside(point, [l[0], l[1] + 24., l[2], (l[3] - 24.).max(0.)]) {
            return None;
        }
        let index = ((point[1] - ui.get_files_rows_origin_y() - l[5]) / 28.).floor();
        if index < 0. {
            return None;
        }
        self.model
            .row_data(index as usize)
            .filter(|r| r.directory && !r.link)
            .map(|r| r.path.to_string())
    }
    pub(super) fn install_drag(&self, ui: &NativeWindow) {
        let this = self.clone();
        let w = ui.as_weak();
        ui.on_files_drag_zone(move |path, token, x, y, width, height| {
            if let Some(ui) = w.upgrade() {
                if token != ui.get_files_token()
                    || !ui
                        .get_files_breadcrumbs()
                        .iter()
                        .any(|c| c.path == path && c.token == token)
                {
                    return;
                }
                let mut s = this.drag.borrow_mut();
                if s.zone_token != token.as_str() {
                    s.zones.clear();
                    s.zone_token = token.to_string();
                }
                if let Some(v) = s.zones.iter_mut().find(|(p, _)| p == path.as_str()) {
                    v.1 = [x, y, width, height];
                } else {
                    s.zones.push((path.to_string(), [x, y, width, height]));
                }
            }
        });
        let this = self.clone();
        let w = ui.as_weak();
        ui.on_files_drag_begin(move |path, token, x, y| {
            w.upgrade()
                .is_some_and(|ui| this.drag_begin(&ui, path.as_str(), token.as_str(), [x, y]))
        });
        let this = self.clone();
        let w = ui.as_weak();
        ui.on_files_drag_motion(move |x, y| {
            w.upgrade().is_none_or(|ui| this.drag_motion(&ui, [x, y]))
        });
        let this = self.clone();
        let w = ui.as_weak();
        ui.on_files_drag_end(move |x, y| w.upgrade().is_none_or(|ui| this.drag_end(&ui, [x, y])));
        let this = self.clone();
        let w = ui.as_weak();
        ui.on_files_drag_cancel(move || {
            if let Some(ui) = w.upgrade() {
                this.cancel_drag(&ui);
            }
        });
    }
    fn drag_begin(&self, ui: &NativeWindow, path: &str, token: &str, point: [f32; 2]) -> bool {
        self.cancel_drag(ui);

        let Some(f) = self.drag_frame(ui) else {
            return false;
        };
        if token != f.token.to_string() {
            return false;
        }
        let Some(browser) = self.runtime.browsers.borrow().get(&f.target.tab).map(|b| {
            (
                b.control.status(),
                b.selection.len(),
                b.selection.contains(path),
            )
        }) else {
            return false;
        };
        let Some(source) = browser
            .0
            .directory
            .and_then(|d| d.entries.iter().find(|e| e.path == path).cloned())
        else {
            return false;
        };
        if Gesture::begin(f, source.clone(), point, browser.1, browser.2).is_none() {
            return false;
        }
        self.pick(ui, path, token, false, false, false);
        let Some(f) = self.drag_frame(ui) else {
            return false;
        };
        self.drag.borrow_mut().gesture = Gesture::begin(f, source, point, 1, true);
        ui.set_files_drag_held(true);
        true
    }
    fn drag_motion(&self, ui: &NativeWindow, point: [f32; 2]) -> bool {
        let Some(f) = self.drag_frame(ui) else {
            self.cancel_drag(ui);
            return true;
        };
        let hit = self.drag_hit(ui, &f, point);

        let result = self
            .drag
            .borrow_mut()
            .gesture
            .as_mut()
            .map(|g| g.motion(&f, point, hit.as_deref()))
            .unwrap_or(true);
        self.project_drag(ui);
        result
    }
    fn drag_end(&self, ui: &NativeWindow, point: [f32; 2]) -> bool {
        let Some(f) = self.drag_frame(ui) else {
            self.cancel_drag(ui);
            return true;
        };
        let hit = self.drag_hit(ui, &f, point);
        let gesture = self.drag.borrow_mut().gesture.take();
        ui.set_files_drag_held(false);
        let Some(g) = gesture else {
            self.project_drag(ui);
            return true;
        };
        let release = g.release(&f, point, hit.as_deref());
        self.project_drag(ui);
        if let Some(intent) = release.intent {
            let parent = intent
                .source
                .path
                .rsplit_once('/')
                .map(|(p, _)| if p.is_empty() { "/" } else { p })
                .unwrap_or("/")
                .to_string();
            if let Err(e) = self.runtime.edits.move_from_drop(
                intent.target,
                parent,
                intent.source,
                intent.destination,
            ) {
                ui.invoke_app_notice(e.to_string().into());
            }
            self.sync(ui);
        }
        release.suppress_click
    }
    pub(super) fn cancel_drag(&self, ui: &NativeWindow) {
        self.drag.borrow_mut().gesture = None;
        ui.set_files_drag_held(false);
        self.project_drag(ui);
    }
    fn project_drag(&self, ui: &NativeWindow) {
        let s = self.drag.borrow();
        let active = s.gesture.as_ref().is_some_and(|g| g.active());
        let dest = s
            .gesture
            .as_ref()
            .and_then(|g| g.destination())
            .unwrap_or("");
        ui.set_files_drag_active(active);
        ui.set_files_drag_target(dest.into());
        let english = ui.get_settings_english();
        let mut text = if active {
            if dest.is_empty() {
                if english {
                    "Cannot move here".into()
                } else {
                    "不能移动到此处".into()
                }
            } else {
                format!("{} {dest}", if english { "Move to" } else { "移动到" })
            }
        } else {
            String::new()
        };
        let edit = self.runtime.edits.status();
        if edit.background
            && edit.busy
            && edit.target.as_ref() == self.current(ui).as_ref().map(|c| &c.target)
        {
            text = if english {
                "Moving…"
            } else {
                "正在移动…"
            }
            .into();
        }
        ui.set_files_drag_feedback(text.into());
    }
    pub(super) fn sync_drag(&self, ui: &NativeWindow) {
        ui.invoke_observe_files_breadcrumbs();
        if self.drag.borrow().gesture.is_none() {
            self.project_drag(ui);
            return;
        }
        let valid = self.drag_frame(ui);
        let invalidate = self
            .drag
            .borrow()
            .gesture
            .as_ref()
            .is_some_and(|g| valid.as_ref().is_none_or(|f| !g.valid(f)));
        if invalidate {
            self.cancel_drag(ui);
        } else {
            self.project_drag(ui);
        }
    }
}
fn inside(p: [f32; 2], r: [f32; 4]) -> bool {
    p[0] >= r[0] && p[0] < r[0] + r[2] && p[1] >= r[1] && p[1] < r[1] + r[3]
}
