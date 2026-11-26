//! FsTTY startup policy; no terminal parsing, hook templates, transport or UI.
use std::time::{Duration, Instant};
const STARTUP_WAIT: Duration = Duration::from_secs(10);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NotApplicable,
    Unsupported,
    Waiting,
    Installing,
    Managed,
    Native,
    UserInput,
    Foreground,
    TimedOut,
    AckTimedOut,
    WriteFailed,
}
impl Status {
    /// Explicit user confirmation is distinct from automatic prompt detection.
    pub fn can_confirm(self) -> bool {
        matches!(
            self,
            Self::Waiting | Self::TimedOut | Self::UserInput | Self::Foreground
        )
    }
}
pub struct Bootstrap {
    status: Status,
    deadline: Instant,
}
impl Bootstrap {
    pub fn new(remote: bool, supported: bool, now: Instant) -> Self {
        Self {
            status: if !remote {
                Status::NotApplicable
            } else if supported {
                Status::Waiting
            } else {
                Status::Unsupported
            },
            deadline: now + STARTUP_WAIT,
        }
    }
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn pending(&self) -> bool {
        matches!(self.status, Status::Waiting | Status::Installing)
    }
    pub fn user_input(&mut self) {
        if self.status == Status::Waiting {
            self.status = Status::UserInput;
        }
    }
    pub fn confirm(&mut self, now: Instant) -> bool {
        if !self.status.can_confirm() {
            return false;
        }
        self.status = Status::Installing;
        self.deadline = now + STARTUP_WAIT;
        true
    }
    pub fn write_failed(&mut self) {
        self.status = Status::WriteFailed;
    }
    /// Reserve at most one installation. Busy/late prompts never revive a cancelled attempt.
    pub fn poll(
        &mut self,
        now: Instant,
        prompt: bool,
        native: bool,
        ack: bool,
        alternate: bool,
        queued_input: bool,
    ) -> bool {
        if native
            && !matches!(
                self.status,
                Status::NotApplicable
                    | Status::Installing
                    | Status::Managed
                    | Status::WriteFailed
                    | Status::AckTimedOut
            )
        {
            self.status = Status::Native;
            return false;
        }
        if self.pending() && now >= self.deadline {
            self.status = if self.status == Status::Installing {
                Status::AckTimedOut
            } else {
                Status::TimedOut
            };
            return false;
        }
        if self.status == Status::Installing && ack {
            self.status = Status::Managed;
            return false;
        }
        if self.status == Status::Waiting {
            if queued_input {
                self.user_input();
                return false;
            }
            if alternate {
                self.status = Status::Foreground;
                return false;
            }
        }
        if self.status == Status::Waiting && prompt {
            self.status = Status::Installing;
            self.deadline = now + STARTUP_WAIT;
            return true;
        }
        false
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prompt_installs_once_and_ack_completes() {
        let now = Instant::now();
        let mut b = Bootstrap::new(true, true, now);
        assert!(!b.poll(now, false, false, false, false, false));
        assert!(b.poll(now, true, false, false, false, false));
        assert!(!b.poll(now, true, false, false, false, false));
        b.poll(now, false, false, true, false, false);
        assert_eq!(b.status(), Status::Managed);
        assert!(!b.pending());
    }
    #[test]
    fn native_unknown_and_local_do_not_install() {
        let now = Instant::now();
        for (remote, supported, status) in [
            (false, true, Status::NotApplicable),
            (true, false, Status::Unsupported),
        ] {
            let mut b = Bootstrap::new(remote, supported, now);
            assert!(!b.poll(now, true, false, false, false, false));
            assert_eq!(b.status(), status);
        }
        let mut b = Bootstrap::new(true, true, now);
        assert!(!b.poll(now, true, true, false, false, false));
        assert_eq!(b.status(), Status::Native);
    }
    #[test]
    fn late_ack_does_not_revive_installation_and_native_capability_needs_no_shell_guess() {
        let now = Instant::now();
        let mut b = Bootstrap::new(true, true, now);
        assert!(b.poll(now, true, false, false, false, false));
        assert!(!b.poll(now + STARTUP_WAIT, false, false, true, false, false));
        assert_eq!(b.status(), Status::AckTimedOut);
        assert!(!b.confirm(now + STARTUP_WAIT));
        let mut b = Bootstrap::new(true, false, now);
        assert!(!b.poll(now, false, true, false, false, false));
        assert_eq!(b.status(), Status::Native);
    }
    #[test]
    fn explicit_confirmation_is_one_shot_and_never_revives_failed_or_unsupported_sessions() {
        let now = Instant::now();
        for status in [
            Status::Waiting,
            Status::TimedOut,
            Status::UserInput,
            Status::Foreground,
        ] {
            let mut b = Bootstrap {
                status,
                deadline: now,
            };
            assert!(b.confirm(now));
            assert!(!b.confirm(now));
            assert!(!b.poll(now, true, false, true, false, false));
            assert_eq!(b.status(), Status::Managed);
            assert!(!b.confirm(now));
        }
        for status in [
            Status::NotApplicable,
            Status::Unsupported,
            Status::Native,
            Status::Installing,
            Status::Managed,
            Status::WriteFailed,
            Status::AckTimedOut,
        ] {
            let mut b = Bootstrap {
                status,
                deadline: now,
            };
            assert!(!b.confirm(now));
            assert_eq!(b.status(), status);
        }
    }
    #[test]
    fn input_foreground_timeout_and_write_failure_are_terminal() {
        let now = Instant::now();
        for input in [true, false] {
            let mut b = Bootstrap::new(true, true, now);
            assert!(!b.poll(now, true, false, false, !input, input));
            assert_eq!(
                b.status(),
                if input {
                    Status::UserInput
                } else {
                    Status::Foreground
                }
            );
            assert!(!b.poll(now, true, false, false, false, false));
        }
        let mut b = Bootstrap::new(true, true, now);
        assert!(!b.poll(now + STARTUP_WAIT, true, false, false, false, false));
        assert_eq!(b.status(), Status::TimedOut);
        let mut b = Bootstrap::new(true, true, now);
        b.user_input();
        assert!(!b.poll(now, true, false, false, false, false));
        let mut b = Bootstrap::new(true, true, now);
        assert!(b.poll(now, true, false, false, false, false));
        b.write_failed();
        assert!(!b.poll(now, true, false, true, false, false));
        assert_eq!(b.status(), Status::WriteFailed);
    }
}
