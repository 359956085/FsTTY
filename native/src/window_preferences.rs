//! Window geometry is app-owned, independent of catalogue/settings files and terminal sessions.
use crate::NativeWindow;
use fstty_backend::native::NativeHost;
use fstty_core::{
    appearance::SaveFuture,
    committed::{Controller, Store},
    models::AppError,
    window_preferences::{Bounds, Preferences},
};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
struct Backend(NativeHost);
impl Store<Preferences> for Backend {
    fn save(&self, p: Preferences) -> SaveFuture<'_> {
        Box::pin(self.0.save_window_preferences(p))
    }
}
struct State {
    draft: Preferences,
    pending: Option<(Preferences, Instant)>,
    stopping: bool,
}
#[derive(Clone)]
pub struct Runtime {
    control: Controller<Preferences>,
    state: Arc<Mutex<State>>,
    load_error: Option<AppError>,
    executor: tokio::runtime::Handle,
}
impl Runtime {
    pub fn new(host: NativeHost, executor: tokio::runtime::Handle) -> Self {
        let (value, error) = match host.window_preferences() {
            Ok(v) => (v, None),
            Err(e) => (Preferences::default(), Some(e)),
        };
        Self {
            control: Controller::new(value.clone(), Arc::new(Backend(host)), executor.clone()),
            state: Arc::new(Mutex::new(State {
                draft: value,
                pending: None,
                stopping: false,
            })),
            load_error: error,
            executor,
        }
    }
    pub fn error(&self) -> Option<AppError> {
        self.load_error
            .clone()
            .or_else(|| self.control.status().error)
    }
    pub fn saved(&self) -> Preferences {
        self.control.status().value
    }
    pub fn apply(&self, ui: &NativeWindow) {
        use slint::winit_030::WinitWindowAccessor;
        use slint::ComponentHandle;
        let p = self.saved();
        let Some(r) = p.normal else {
            ui.window().set_maximized(p.maximized);
            return;
        };
        let scale = ui.window().scale_factor();
        let current = ui
            .window()
            .with_winit_window(|w| w.current_monitor().map(|m| m.size()))
            .flatten();
        let width = current
            .map_or(r.width as f32, |s| {
                (r.width as f32).min(s.width as f32 / scale)
            })
            .max(960.);
        let height = current
            .map_or(r.height as f32, |s| {
                (r.height as f32).min(s.height as f32 / scale - 48.)
            })
            .max(640.);
        ui.window().set_size(slint::LogicalSize::new(width, height));
        let physical = Bounds {
            width: (width * scale).round() as u32,
            height: (height * scale).round() as u32,
            ..r
        };
        set_visible_position(ui, physical);
        ui.window().set_maximized(p.maximized);
    }
    pub fn observe(&self, ui: &NativeWindow, force: bool) {
        use slint::ComponentHandle;
        if ui.window().is_minimized() {
            return;
        }
        let maximized = ui.window().is_maximized();
        let bounds = if !maximized {
            let size = ui.window().size();
            let pos = ui.window().position();
            let scale = ui.window().scale_factor();
            Some(Bounds {
                width: (size.width as f32 / scale).round().clamp(960., 8192.) as u32,
                height: (size.height as f32 / scale).round().clamp(640., 8192.) as u32,
                x: pos.x,
                y: pos.y,
            })
        } else {
            None
        };
        {
            let mut s = self.state.lock().unwrap();
            if s.stopping {
                return;
            }
            let mut next = s.draft.clone();
            if let Some(r) = bounds {
                next.normal = Some(r);
            }
            next.maximized = maximized;
            if next != s.draft {
                s.draft = next.clone();
                s.pending = Some((next, Instant::now() + Duration::from_millis(500)));
            }
            if force {
                if let Some((_, due)) = &mut s.pending {
                    *due = Instant::now();
                }
            }
        }
        let _ = self.submit(false);
    }
    fn submit(&self, force: bool) -> Result<bool, AppError> {
        let mut s = self.state.lock().unwrap();
        if self.control.status().saving {
            return Ok(false);
        }
        let Some((next, due)) = &s.pending else {
            return Ok(false);
        };
        if !force && Instant::now() < *due {
            return Ok(false);
        }
        self.control.save(next.clone())?;
        s.pending = None;
        Ok(true)
    }
    pub async fn flush(&self) -> Result<(), AppError> {
        loop {
            let previous = self.control.wait().await;
            let started = self.submit(true)?;
            if !started
                && !self.control.status().saving
                && self.state.lock().unwrap().pending.is_none()
            {
                return previous;
            }
        }
    }
    pub fn finish(&self, ui: &NativeWindow) {
        self.observe(ui, true);
        let this = self.clone();
        self.executor.spawn(async move {
            let _ = this.flush().await;
        });
    }
    pub async fn shutdown(&self) -> Result<(), AppError> {
        self.state.lock().unwrap().stopping = true;
        let result = self.flush().await;
        self.control.shutdown().await?;
        result
    }
}

pub fn set_visible_position(ui: &NativeWindow, r: Bounds) {
    use slint::{winit_030::WinitWindowAccessor, ComponentHandle};
    let monitors = ui
        .window()
        .with_winit_window(|w| {
            w.available_monitors()
                .map(|m| {
                    let pos = m.position();
                    let size = m.size();
                    Bounds {
                        x: pos.x,
                        y: pos.y,
                        width: size.width,
                        height: size.height,
                    }
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if fstty_core::window_preferences::visible(r, &monitors) {
        ui.window()
            .set_position(slint::PhysicalPosition::new(r.x, r.y));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Fake {
        gate: tokio::sync::Semaphore,
        calls: Mutex<Vec<Preferences>>,
        fail: std::sync::atomic::AtomicBool,
    }
    impl Store<Preferences> for Fake {
        fn save(&self, p: Preferences) -> SaveFuture<'_> {
            Box::pin(async move {
                self.calls.lock().unwrap().push(p);
                self.gate.acquire().await.unwrap().forget();
                if self.fail.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    Err(AppError::Persistence("fixture".into()))
                } else {
                    Ok(())
                }
            })
        }
    }
    #[tokio::test]
    async fn latest_resize_survives_old_failure_and_shutdown_drains_it() {
        let store = Arc::new(Fake {
            gate: tokio::sync::Semaphore::new(0),
            calls: Mutex::new(vec![]),
            fail: true.into(),
        });
        let c = Controller::new(
            Preferences::default(),
            store.clone(),
            tokio::runtime::Handle::current(),
        );
        let runtime = Runtime {
            control: c,
            state: Arc::new(Mutex::new(State {
                draft: Preferences::default(),
                pending: None,
                stopping: false,
            })),
            load_error: None,
            executor: tokio::runtime::Handle::current(),
        };
        let mut one = Preferences::default();
        one.normal = Some(Bounds {
            width: 1100,
            height: 740,
            x: 10,
            y: 20,
        });
        runtime.state.lock().unwrap().pending = Some((one, Instant::now()));
        runtime.submit(true).unwrap();
        let mut two = Preferences::default();
        two.normal = Some(Bounds {
            width: 1300,
            height: 800,
            x: 30,
            y: 40,
        });
        runtime.state.lock().unwrap().pending = Some((two.clone(), Instant::now()));
        let r = runtime.clone();
        let task = tokio::spawn(async move { r.shutdown().await });
        store.gate.add_permits(2);
        task.await.unwrap().unwrap();
        assert_eq!(runtime.saved(), two);
        assert_eq!(store.calls.lock().unwrap().len(), 2);
    }
}
