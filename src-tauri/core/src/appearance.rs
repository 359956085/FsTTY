//! Application-owned optimistic appearance changes. Saving never owns a view.
use crate::models::{
    AppError, AppSettings, FontFamilyPreference, TerminalColorScheme, ThemePreference,
};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{watch, Notify},
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Appearance {
    pub theme: ThemePreference,
    pub font: FontFamilyPreference,
    pub size: u8,
    pub colors: TerminalColorScheme,
}
impl From<&AppSettings> for Appearance {
    fn from(settings: &AppSettings) -> Self {
        Self {
            theme: settings.theme,
            font: settings.font_family,
            size: settings.terminal_font_size,
            colors: settings.terminal_color_scheme,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Theme(ThemePreference),
    Font(FontFamilyPreference),
    Size(u8),
    Colors(TerminalColorScheme),
}
impl Change {
    fn field(self) -> usize {
        match self {
            Self::Theme(_) => 0,
            Self::Font(_) => 1,
            Self::Size(_) => 2,
            Self::Colors(_) => 3,
        }
    }
    fn apply(self, to: &mut Appearance) {
        match self {
            Self::Theme(v) => to.theme = v,
            Self::Font(v) => to.font = v,
            Self::Size(v) => to.size = v,
            Self::Colors(v) => to.colors = v,
        }
    }
    fn from_field(field: usize, value: Appearance) -> Self {
        match field {
            0 => Self::Theme(value.theme),
            1 => Self::Font(value.font),
            2 => Self::Size(value.size),
            _ => Self::Colors(value.colors),
        }
    }
}
pub type SaveFuture<'a> = Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>>;
pub trait AppearanceStore: Send + Sync + 'static {
    fn save(&self, change: Change) -> SaveFuture<'_>;
}
#[derive(Clone, Debug)]
pub struct Status {
    pub value: Appearance,
    pub saving: bool,
    pub error: Option<AppError>,
}
#[derive(Clone, Copy)]
struct Job {
    change: Change,
    revision: u64,
    due: Instant,
}
struct State {
    value: Appearance,
    confirmed: Appearance,
    pending: [Option<Job>; 4],
    revisions: [u64; 4],
    next: u64,
    in_flight: bool,
    stopping: bool,
    error: Option<(usize, AppError)>,
}
struct Inner {
    state: Mutex<State>,
    updates: watch::Sender<Status>,
    completion: watch::Sender<Option<Result<(), AppError>>>,
    wake: Notify,
}
impl Inner {
    fn publish(&self, state: &State) {
        self.updates.send_replace(Status {
            value: state.value,
            saving: state.in_flight || state.pending.iter().any(Option::is_some),
            error: state.error.as_ref().map(|(_, e)| e.clone()),
        });
    }
}
#[derive(Clone)]
pub struct AppearanceController(Arc<Inner>);
impl AppearanceController {
    pub fn new(
        initial: Appearance,
        store: Arc<dyn AppearanceStore>,
        executor: &tokio::runtime::Handle,
    ) -> Self {
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                value: initial,
                confirmed: initial,
                pending: [None; 4],
                revisions: [0; 4],
                next: 0,
                in_flight: false,
                stopping: false,
                error: None,
            }),
            updates: watch::channel(Status {
                value: initial,
                saving: false,
                error: None,
            })
            .0,
            completion: watch::channel(None).0,
            wake: Notify::new(),
        });
        let worker = inner.clone();
        executor.spawn(async move {
            let guard = WorkerGuard(worker.clone());
            run(worker, store).await;
            drop(guard);
        });
        Self(inner)
    }
    pub fn subscribe(&self) -> watch::Receiver<Status> {
        self.0.updates.subscribe()
    }
    pub fn status(&self) -> Status {
        self.0.updates.borrow().clone()
    }
    pub fn change(&self, change: Change, debounce_size: bool) -> Result<(), AppError> {
        if let Change::Size(size) = change {
            if !(8..=32).contains(&size) {
                return Err(AppError::Validation("终端字号必须为 8～32 的整数".into()));
            }
        }
        self.enqueue(|_| Some(change), debounce_size)
    }
    fn enqueue(
        &self,
        select: impl FnOnce(Appearance) -> Option<Change>,
        debounce_size: bool,
    ) -> Result<(), AppError> {
        let mut state = self.0.state.lock().unwrap();
        if state.stopping {
            return Err(AppError::Busy("设置保存服务已关闭".into()));
        }
        let Some(change) = select(state.value) else {
            return Ok(());
        };
        let field = change.field();
        state.next += 1;
        let revision = state.next;
        state.revisions[field] = revision;
        change.apply(&mut state.value);
        let delay = if debounce_size && matches!(change, Change::Size(_)) {
            Duration::from_millis(300)
        } else {
            Duration::ZERO
        };
        state.pending[field] = Some(Job {
            change,
            revision,
            due: Instant::now() + delay,
        });
        if state
            .error
            .as_ref()
            .is_some_and(|(failed, _)| *failed == field)
        {
            state.error = None;
        }
        self.0.publish(&state);
        drop(state);
        self.0.wake.notify_one();
        Ok(())
    }
    pub fn adjust_size(&self, steps: i32) -> Result<(), AppError> {
        self.enqueue(
            |value| {
                let size = (value.size as i32).saturating_add(steps).clamp(8, 32) as u8;
                (size != value.size).then_some(Change::Size(size))
            },
            true,
        )
    }
    fn promote(&self, stop: bool) {
        let mut state = self.0.state.lock().unwrap();
        state.stopping |= stop;
        for job in state.pending.iter_mut().flatten() {
            job.due = Instant::now();
        }
        drop(state);
        self.0.wake.notify_one();
    }
    pub async fn flush(&self) -> Result<(), AppError> {
        let mut updates = self.0.updates.subscribe();
        self.promote(false);
        loop {
            let status = updates.borrow_and_update().clone();
            if !status.saving {
                return status.error.map_or(Ok(()), Err);
            }
            updates
                .changed()
                .await
                .map_err(|_| AppError::Internal("设置保存任务中断".into()))?;
        }
    }
    pub async fn shutdown(&self) -> Result<(), AppError> {
        let mut completion = self.0.completion.subscribe();
        self.promote(true);
        loop {
            if let Some(result) = completion.borrow_and_update().clone() {
                return result;
            }
            completion
                .changed()
                .await
                .map_err(|_| AppError::Internal("设置保存任务中断".into()))?;
        }
    }
}
struct WorkerGuard(Arc<Inner>);
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let unfinished = self.0.completion.borrow().is_none();
        if unfinished {
            let error = AppError::Internal("设置保存任务中断".into());
            let mut state = self.0.state.lock().unwrap();
            state.stopping = true;
            state.pending = [None; 4];
            state.in_flight = false;
            state.value = state.confirmed;
            state.error = Some((0, error.clone()));
            self.0.publish(&state);
            self.0.completion.send_replace(Some(Err(error)));
        }
    }
}
async fn run(inner: Arc<Inner>, store: Arc<dyn AppearanceStore>) {
    loop {
        let (job, deadline) = {
            let mut state = inner.state.lock().unwrap();
            let now = Instant::now();
            let ready = state
                .pending
                .iter()
                .flatten()
                .filter(|job| job.due <= now)
                .min_by_key(|job| job.revision)
                .copied();
            if let Some(job) = ready {
                state.pending[job.change.field()] = None;
                state.in_flight = true;
                inner.publish(&state);
                (Some(job), None)
            } else if state.stopping && state.pending.iter().all(Option::is_none) {
                inner.completion.send_replace(Some(
                    state.error.as_ref().map_or(Ok(()), |(_, e)| Err(e.clone())),
                ));
                return;
            } else {
                (
                    None,
                    state.pending.iter().flatten().map(|job| job.due).min(),
                )
            }
        };
        if let Some(job) = job {
            let result = store.save(job.change).await;
            let mut state = inner.state.lock().unwrap();
            let field = job.change.field();
            state.in_flight = false;
            match result {
                Ok(()) => {
                    job.change.apply(&mut state.confirmed);
                    if state
                        .error
                        .as_ref()
                        .is_some_and(|(failed, _)| *failed == field)
                    {
                        state.error = None;
                    }
                }
                Err(error) => {
                    if state.revisions[field] == job.revision {
                        let restored = Change::from_field(field, state.confirmed);
                        restored.apply(&mut state.value);
                        state.error = Some((field, error));
                    }
                }
            }
            inner.publish(&state);
        } else if let Some(deadline) = deadline {
            tokio::select! {_=inner.wake.notified()=>{},_=tokio::time::sleep_until(deadline)=>{}}
        } else {
            inner.wake.notified().await;
        }
    }
}

#[cfg(test)]
mod tests;
