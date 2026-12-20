//! View-side reads of connection-owned metric caches. Never executes a remote command.
use crate::{file_tasks::FutureResult, models::DeviceMetricsSnapshot, remote_browser::Target};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::time::{Duration, Instant};
pub const HISTORY_MS: u64 = 600_000;
const POLL: Duration = Duration::from_secs(5);
const INITIAL: Duration = Duration::from_millis(250);
const DEADLINE: Duration = Duration::from_secs(10);
pub trait Store: Send + Sync + 'static {
    fn snapshot(&self, target: Target) -> FutureResult<'_, DeviceMetricsSnapshot>;
}
#[derive(Clone, Default)]
pub struct Status {
    pub revision: u64,
    pub loading: bool,
    pub snapshot: Option<Arc<DeviceMetricsSnapshot>>,
}
struct Entry {
    target: Target,
    status: Status,
    deadline: Instant,
    due: Instant,
    request: Option<u64>,
}
#[derive(Default)]
struct State {
    active: Option<Target>,
    entries: HashMap<uuid::Uuid, Entry>,
    sequence: u64,
}
#[derive(Clone)]
pub struct Controller {
    state: Arc<Mutex<State>>,
    store: Arc<dyn Store>,
    executor: tokio::runtime::Handle,
}
impl Controller {
    pub fn new(store: Arc<dyn Store>, executor: tokio::runtime::Handle) -> Self {
        Self {
            state: Default::default(),
            store,
            executor,
        }
    }
    pub fn pause(&self) {
        self.state.lock().unwrap().active = None;
    }
    pub fn status(&self, target: &Target) -> Status {
        self.state
            .lock()
            .unwrap()
            .entries
            .get(&target.tab)
            .filter(|e| e.target == *target)
            .map(|e| e.status.clone())
            .unwrap_or_default()
    }
    /// Called by the view timer. Hidden views stop cache reads; the backend sampler continues.
    pub fn tick(&self, active: Option<Target>, live: &[Target]) {
        let now = Instant::now();
        let mut s = self.state.lock().unwrap();
        s.entries.retain(|_, e| live.contains(&e.target));
        let active = active.filter(|t| live.contains(t));
        let switched = s.active != active;
        s.active = active.clone();
        let Some(target) = active else { return };
        let e = s
            .entries
            .entry(target.tab)
            .or_insert_with(|| entry(target.clone(), now));
        if e.target != target {
            *e = entry(target.clone(), now)
        }
        if switched {
            e.due = now
        }
        if e.status.loading && now >= e.deadline {
            e.status.loading = false;
            e.status.revision += 1
        }
        if e.request.is_some() || now < e.due {
            return;
        }
        s.sequence += 1;
        let request = s.sequence;
        let e = s.entries.get_mut(&target.tab).unwrap();
        e.request = Some(request);
        drop(s);
        let weak = Arc::downgrade(&self.state);
        let store = self.store.clone();
        self.executor.spawn(async move {
            let result = store.snapshot(target.clone()).await;
            let Some(state) = weak.upgrade() else { return };
            let mut s = state.lock().unwrap();
            let Some(e) = s
                .entries
                .get_mut(&target.tab)
                .filter(|e| e.target == target && e.request == Some(request))
            else {
                return;
            };
            e.request = None;
            let now = Instant::now();
            if let Ok(mut snapshot) = result {
                if snapshot.connection_id == target.connection
                    && e.status
                        .snapshot
                        .as_ref()
                        .is_none_or(|old| snapshot.window_end_ms >= old.window_end_ms)
                {
                    let has_result = snapshot.status.is_some() || !snapshot.history.is_empty();
                    if has_result || e.status.snapshot.is_none() {
                        let end = snapshot.window_end_ms;
                        snapshot.history.retain(|v| {
                            v.sampled_at_ms >= end.saturating_sub(HISTORY_MS)
                                && v.sampled_at_ms <= end
                        });
                        let excess = snapshot.history.len().saturating_sub(121);
                        snapshot.history.drain(..excess);
                        e.status.snapshot = Some(Arc::new(snapshot));
                        e.status.revision += 1;
                    }
                    if has_result && e.status.loading {
                        e.status.loading = false;
                        e.status.revision += 1;
                    }
                }
            }
            if now >= e.deadline && e.status.loading {
                e.status.loading = false;
                e.status.revision += 1;
            }
            e.due = now + if e.status.loading { INITIAL } else { POLL };
        });
    }
}
fn entry(target: Target, now: Instant) -> Entry {
    Entry {
        target,
        status: Status {
            revision: 1,
            loading: true,
            ..Default::default()
        },
        deadline: now + DEADLINE,
        due: now,
        request: None,
    }
}
/// Normalized segments retain gaps and the complete ten-minute time axis.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub dot: bool,
}
pub fn sparkline(snapshot: &DeviceMetricsSnapshot, memory: bool) -> Vec<Segment> {
    let end = snapshot.window_end_ms;
    let start = end.saturating_sub(HISTORY_MS);
    let mut prev = None;
    let mut out = Vec::new();
    let mut last_time = None;
    for sample in &snapshot.history {
        let t = sample.sampled_at_ms;
        if t < start || t > end || last_time.is_some_and(|old| t <= old) {
            continue;
        }
        last_time = Some(t);
        let value = if memory {
            sample.memory_percent
        } else {
            sample.cpu_percent
        };
        let Some(value) = value else {
            prev = None;
            continue;
        };
        let x = (HISTORY_MS.saturating_sub(end - t)) as f32 / HISTORY_MS as f32;
        let y = 1. - value.min(100) as f32 / 100.;
        if let Some((px, py)) = prev {
            out.push(Segment {
                x1: px,
                y1: py,
                x2: x,
                y2: y,
                dot: false,
            })
        } else {
            out.push(Segment {
                x1: x,
                y1: y,
                x2: x,
                y2: y,
                dot: true,
            })
        }
        prev = Some((x, y));
    }
    out
}
#[cfg(test)]
mod tests;
