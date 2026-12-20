//! Presentation data stays local to the original job. No timers or extra worker subscriptions.
use crate::models::{TransferJobDirection, TransferJobState, TransferJobSummary};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

pub struct JobView {
    pub summary: TransferJobSummary,
    pub single_download: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub fraction: f32,
    /// None outside the data phase, Some(0) while waiting for a fresh sample.
    pub bytes_per_second: Option<u64>,
}

pub(super) fn fraction(j: &TransferJobSummary) -> f32 {
    if j.state == TransferJobState::Completed {
        return 1.;
    }
    let (done, total) = if j.direction == TransferJobDirection::Permissions || j.total_bytes == 0 {
        (
            u64::from(j.details.processed_items),
            u64::from(j.details.item_total),
        )
    } else {
        (j.transferred_bytes, j.total_bytes)
    };
    let progress = done.min(total) as f32 / total.max(1) as f32;
    // Rounding, empty files and pending local commits can all precede completion.
    if j.direction == TransferJobDirection::Download {
        progress.min(0.99)
    } else {
        progress
    }
}

const WINDOW: Duration = Duration::from_secs(1);
const STALE: Duration = Duration::from_millis(1500);
const MIN_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Default)]
pub(super) struct Rate {
    // The upload worker resets its byte counter at each file. Batch downloads
    // report an aggregate, even when the displayed file changes.
    upload: Option<(u32, String)>,
    samples: VecDeque<(Instant, u64)>,
    last_rate: u64,
}

impl Rate {
    pub(super) fn sample(&mut self, j: &TransferJobSummary, now: Instant) -> Option<u64> {
        if j.state != TransferJobState::Running
            || j.direction == TransferJobDirection::Permissions
            || j.details.phase.as_deref() == Some("scanning")
        {
            *self = Self::default();
            return None;
        }
        if j.direction == TransferJobDirection::Upload
            && !self
                .upload
                .as_ref()
                .is_some_and(|(i, name)| *i == j.batch_index && name == &j.file_name)
        {
            self.upload = Some((j.batch_index, j.file_name.clone()));
            self.samples.clear();
        }
        Some(self.update(now, j.transferred_bytes))
    }

    fn update(&mut self, now: Instant, bytes: u64) -> u64 {
        if let Some(&(last, previous)) = self.samples.back() {
            let elapsed = now.saturating_duration_since(last);
            if bytes < previous || elapsed >= STALE {
                // Never count unobserved bytes from a detached or background view.
                self.samples.clear();
            } else if bytes == previous || elapsed < MIN_INTERVAL {
                return self.last_rate;
            }
        }
        self.samples.push_back((now, bytes));
        // Retain one sample before the window boundary for infrequent updates.
        while self.samples.len() > 2 && now.duration_since(self.samples[1].0) >= WINDOW {
            self.samples.pop_front();
        }
        let (start, initial) = self.samples[0];
        self.last_rate = if start == now {
            0
        } else {
            ((bytes - initial) as f64 / now.duration_since(start).as_secs_f64()).round() as u64
        };
        self.last_rate
    }
}
