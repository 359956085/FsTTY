//! Native desktop lifecycle. No UI, transport, or window ownership in this state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Normal,
    Confirming,
    Preparing,
    Detached,
    Restoring,
    Exiting,
}
#[derive(Clone, Debug)]
pub struct State {
    pub phase: Phase,
    pub suppress: bool,
    pub error: Option<String>,
    token: u64,
    restore_queued: bool,
    exit_queued: bool,
}
impl State {
    pub fn new(active: bool, suppress: bool) -> Self {
        Self {
            phase: if active {
                Phase::Detached
            } else {
                Phase::Normal
            },
            suppress,
            error: None,
            token: 0,
            restore_queued: false,
            exit_queued: false,
        }
    }
    pub fn enter(&mut self) -> Option<u64> {
        if self.phase != Phase::Normal {
            return None;
        }
        self.error = None;
        if self.suppress {
            self.prepare(true)
        } else {
            self.phase = Phase::Confirming;
            None
        }
    }
    pub fn prepare(&mut self, suppress: bool) -> Option<u64> {
        if !matches!(self.phase, Phase::Normal | Phase::Confirming) {
            return None;
        }
        self.phase = Phase::Preparing;
        self.token += 1;
        self.suppress = suppress;
        self.restore_queued = false;
        self.exit_queued = false;
        Some(self.token)
    }
    pub fn cancel(&mut self) {
        if self.phase == Phase::Confirming {
            self.phase = Phase::Normal;
        }
    }
    pub fn prepared(&mut self, token: u64, result: Result<(), String>, confirmed_suppress: bool) {
        if self.phase != Phase::Preparing || token != self.token {
            return;
        }
        if let Err(e) = result {
            self.suppress = confirmed_suppress;
            self.error = Some(e);
            self.phase = if self.exit_queued {
                Phase::Exiting
            } else {
                Phase::Normal
            };
        } else {
            self.phase = if self.exit_queued {
                Phase::Exiting
            } else {
                Phase::Detached
            };
        }
    }
    pub fn restore(&mut self) -> Option<u64> {
        if self.phase == Phase::Preparing {
            self.restore_queued = true;
            return None;
        }
        if self.phase != Phase::Detached {
            return None;
        }
        self.restore_queued = false;
        self.phase = Phase::Restoring;
        self.exit_queued = false;
        self.token += 1;
        Some(self.token)
    }
    pub fn take_queued_restore(&mut self) -> bool {
        self.phase == Phase::Detached && self.restore_queued
    }
    pub fn restored(&mut self, token: u64, error: Option<String>) {
        if self.phase != Phase::Restoring || self.token != token {
            return;
        }
        self.error = error;
        self.phase = if self.exit_queued {
            Phase::Exiting
        } else {
            Phase::Normal
        };
    }
    pub fn retry_restore(&mut self) -> Option<u64> {
        if self.phase == Phase::Normal && self.error.is_some() {
            self.phase = Phase::Detached;
            self.restore()
        } else {
            None
        }
    }
    pub fn exit_pending(&self) -> bool {
        self.exit_queued
    }
    pub fn window_failed(&mut self, error: String) {
        if self.phase != Phase::Exiting {
            self.phase = Phase::Detached;
            self.error = Some(error);
        }
    }
    pub fn exit(&mut self) {
        if matches!(self.phase, Phase::Preparing | Phase::Restoring) {
            self.exit_queued = true;
        } else {
            self.token += 1;
            self.phase = Phase::Exiting;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancel_failure_and_retry_do_not_detach_or_change_confirmed_preference() {
        let mut s = State::new(false, false);
        assert_eq!(s.enter(), None);
        assert_eq!(s.phase, Phase::Confirming);
        s.cancel();
        assert_eq!(s.phase, Phase::Normal);
        s.enter();
        let t = s.prepare(true).unwrap();
        s.prepared(t, Err("disk".into()), false);
        assert_eq!(s.phase, Phase::Normal);
        assert!(!s.suppress);
        s.enter();
        let t = s.prepare(false).unwrap();
        s.prepared(t, Ok(()), false);
        assert_eq!(s.phase, Phase::Detached);
        let t = s.restore().unwrap();
        s.restored(t, None);
        assert_eq!(s.phase, Phase::Normal);
    }
    #[test]
    fn duplicate_and_late_callbacks_cannot_override_exit_or_new_transition() {
        let mut s = State::new(false, true);
        let t = s.enter().unwrap();
        assert_eq!(s.enter(), None);
        s.exit();
        s.prepared(t, Ok(()), true);
        assert_eq!(s.phase, Phase::Exiting);
        s.restored(t, None);
        assert_eq!(s.phase, Phase::Exiting);
        assert_eq!(s.restore(), None);
    }
    #[test]
    fn exit_waits_for_restore_io_and_late_completion_cannot_reopen() {
        let mut s = State::new(true, true);
        let t = s.restore().unwrap();
        s.exit();
        assert_eq!(s.phase, Phase::Restoring);
        assert!(s.exit_pending());
        s.restored(t, Some("disk".into()));
        assert_eq!(s.phase, Phase::Exiting);
        s.restored(t, None);
        assert_eq!(s.phase, Phase::Exiting);
    }
    #[test]
    fn restore_during_prepare_is_queued_once_and_restore_error_remains_reachable() {
        let mut s = State::new(false, true);
        let t = s.enter().unwrap();
        assert_eq!(s.restore(), None);
        s.prepared(t, Ok(()), true);
        assert!(s.take_queued_restore());
        let r = s.restore().unwrap();
        assert_eq!(s.restore(), None);
        s.restored(r, Some("cannot save".into()));
        assert_eq!(s.phase, Phase::Normal);
        s.window_failed("renderer".into());
        assert_eq!(s.phase, Phase::Detached);
    }
}
