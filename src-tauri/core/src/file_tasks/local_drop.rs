//! A Windows file drag announces each root, then delivers each root separately.
//! Admit one complete batch only. No local file access before the actual drop.
use super::{Operation, Target, MAX_UPLOAD_ROOTS};
use std::path::Path;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Destination {
    pub target: Target,
    pub directory: String,
    pub revision: u64,
    pub view: u64,
}

#[derive(Default)]
pub struct Batch {
    destination: Option<Destination>,
    roots: Vec<String>,
    received: usize,
    invalid: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    InvalidPaths,
    Changed,
}

impl Batch {
    pub fn active(&self) -> bool {
        self.destination.is_some()
    }

    pub fn ready(&self) -> bool {
        self.active() && !self.invalid
    }

    pub fn hover(&mut self, current: Option<Destination>, path: &Path) {
        if self.received > 0 {
            self.cancel();
        }
        if self.roots.is_empty() && !self.invalid {
            self.destination = current;
        } else {
            self.validate(current.as_ref());
        }
        if self.invalid || !self.active() {
            self.invalid = true;
            return;
        }
        if let Some(path) = path.to_str().filter(|s| {
            self.roots.len() < MAX_UPLOAD_ROOTS
                && path.is_absolute()
                && s.len() <= 32 * 1024
                && !s.chars().any(char::is_control)
                && path.file_name().is_some()
        }) {
            self.roots.push(path.to_owned());
        } else {
            self.invalid = true;
        }
    }

    // Once invalidated, a later switch back cannot revive this drag.
    pub fn validate(&mut self, current: Option<&Destination>) {
        if self.active() && self.destination.as_ref() != current {
            self.destination = None;
            self.invalid = true;
        }
    }

    pub fn cancel(&mut self) {
        *self = Self::default();
    }

    pub fn deliver(
        &mut self,
        current: Option<&Destination>,
        path: &Path,
        inside: bool,
    ) -> Result<Option<(Target, Operation)>, Rejection> {
        if !inside || !self.active() {
            self.cancel();
            return Ok(None);
        }
        if self.destination.as_ref() != current {
            self.cancel();
            return Err(Rejection::Changed);
        }
        if self.invalid || self.roots.get(self.received).map(String::as_str) != path.to_str() {
            self.cancel();
            return Err(Rejection::InvalidPaths);
        }
        self.received += 1;
        if self.received < self.roots.len() {
            return Ok(None);
        }
        let batch = std::mem::take(self);
        let destination = batch.destination.ok_or(Rejection::Changed)?;
        Ok(Some((
            destination.target,
            Operation::Upload {
                directory: destination.directory,
                paths: batch.roots,
            },
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    fn destination() -> Destination {
        Destination {
            target: Target {
                tab: uuid::Uuid::new_v4(),
                generation: 4,
                connection: "ssh:A".into(),
            },
            directory: "/home/中文".into(),
            revision: 5,
            view: 8,
        }
    }
    fn paths() -> [PathBuf; 2] {
        let base = std::env::temp_dir();
        [base.join("目录 中文"), base.join("file.txt")]
    }
    fn hover(d: &Destination) -> Batch {
        let mut b = Batch::default();
        for p in paths() {
            b.hover(Some(d.clone()), &p);
        }
        b
    }
    #[test]
    fn one_mixed_upload_after_every_root_and_never_again() {
        let d = destination();
        let [a, b] = paths();
        let mut batch = hover(&d);
        assert!(batch.deliver(Some(&d), &a, true).unwrap().is_none());
        let (target, Operation::Upload { directory, paths }) =
            batch.deliver(Some(&d), &b, true).unwrap().unwrap()
        else {
            panic!()
        };
        assert_eq!(target, d.target);
        assert_eq!(directory, d.directory);
        assert_eq!(paths, [a.to_str().unwrap(), b.to_str().unwrap()]);
        assert!(!batch.active());
        assert!(batch.deliver(Some(&d), &b, true).unwrap().is_none());
    }
    #[test]
    fn switch_and_back_or_stale_connection_cannot_retarget() {
        let d = destination();
        for field in 0..6 {
            let mut other = d.clone();
            match field {
                0 => other.target.tab = uuid::Uuid::new_v4(),
                1 => other.target.connection.push('B'),
                2 => other.target.generation += 1,
                3 => other.directory.push_str("/other"),
                4 => other.revision += 1,
                _ => other.view += 1,
            }
            let mut batch = hover(&d);
            batch.validate(Some(&other));
            batch.validate(Some(&d));
            assert!(!batch.ready());
            assert!(matches!(
                hover(&d).deliver(Some(&other), &paths()[0], true),
                Err(Rejection::Changed)
            ));
            for p in paths() {
                assert!(batch.deliver(Some(&d), &p, true).unwrap().is_none());
            }
        }
    }
    #[test]
    fn outside_cancel_or_disconnected_while_receiving_discards_all() {
        let d = destination();
        let [a, b] = paths();
        for action in 0..3 {
            let mut batch = hover(&d);
            batch.deliver(Some(&d), &a, true).unwrap();
            match action {
                0 => batch.cancel(),
                1 => batch.validate(None),
                _ => assert!(batch.deliver(Some(&d), &b, false).unwrap().is_none()),
            }
            assert!(batch.deliver(Some(&d), &b, true).unwrap().is_none());
        }
    }
    #[test]
    fn mismatched_missing_and_unannounced_paths_fail_closed() {
        let d = destination();
        let [a, b] = paths();
        let mut batch = hover(&d);
        assert!(matches!(
            batch.deliver(Some(&d), &b, true),
            Err(Rejection::InvalidPaths)
        ));
        assert!(batch.deliver(Some(&d), &a, true).unwrap().is_none());
        batch.hover(None, &a);
        batch.hover(Some(d.clone()), &b);
        assert!(!batch.ready());
        batch.cancel();
        batch.hover(Some(d.clone()), &a);
        batch.hover(Some(d.clone()), Path::new("relative"));
        assert!(!batch.ready());
        assert!(matches!(
            batch.deliver(Some(&d), &a, true),
            Err(Rejection::InvalidPaths)
        ));
    }
    #[test]
    fn root_limit_rejects_whole_batch_no_partial_upload() {
        let d = destination();
        let mut batch = Batch::default();
        let [a, _] = paths();
        for _ in 0..MAX_UPLOAD_ROOTS {
            batch.hover(Some(d.clone()), &a);
        }
        assert!(batch.ready());
        batch.hover(Some(d.clone()), &a);
        assert!(!batch.ready());
        assert!(matches!(
            batch.deliver(Some(&d), &a, true),
            Err(Rejection::InvalidPaths)
        ));
        assert!(batch.deliver(Some(&d), &a, true).unwrap().is_none());
    }
}
