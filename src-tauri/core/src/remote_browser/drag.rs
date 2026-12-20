//! One pointer gesture, fenced by the frozen browser/selection/layout. No I/O or SDK.
use super::Target;
use crate::{
    file_edit::move_target,
    models::{FileEntry, FileKind},
};
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub target: Target,
    pub revision: u64,
    pub token: u64,
    pub selection: u64,
    pub layout: [f32; 11],
}
#[derive(Clone, Debug)]
pub struct Intent {
    pub target: Target,
    pub source: FileEntry,
    pub destination: String,
}
pub struct Release {
    pub suppress_click: bool,
    pub intent: Option<Intent>,
}
pub struct Gesture {
    frame: Frame,
    source: FileEntry,
    start: [f32; 2],
    active: bool,
    invalid: bool,
    destination: Option<String>,
}
impl Gesture {
    pub fn begin(
        frame: Frame,
        source: FileEntry,
        start: [f32; 2],
        selected: usize,
        contains: bool,
    ) -> Option<Self> {
        if !matches!(source.kind, FileKind::File | FileKind::Folder)
            || selected > 1 && contains
            || !start.iter().all(|v| v.is_finite())
            || !frame.layout.iter().all(|v| v.is_finite())
        {
            return None;
        }
        Some(Self {
            frame,
            source,
            start,
            active: false,
            invalid: false,
            destination: None,
        })
    }
    pub fn valid(&self, f: &Frame) -> bool {
        !self.invalid && &self.frame == f
    }
    pub fn motion(&mut self, f: &Frame, point: [f32; 2], candidate: Option<&str>) -> bool {
        if !self.valid(f) || !point.iter().all(|v| v.is_finite()) {
            self.invalid = true;
            self.destination = None;
            return true;
        }
        let dx = point[0] - self.start[0];
        let dy = point[1] - self.start[1];
        self.active |= dx * dx + dy * dy >= 36.;
        self.destination = if self.active {
            candidate.and_then(|p| move_target(&self.source.path, p).ok().map(|v| v.0))
        } else {
            None
        };
        self.active
    }
    pub fn active(&self) -> bool {
        self.active && !self.invalid
    }
    pub fn destination(&self) -> Option<&str> {
        self.destination.as_deref()
    }
    pub fn release(mut self, f: &Frame, point: [f32; 2], candidate: Option<&str>) -> Release {
        self.motion(f, point, candidate);
        Release {
            suppress_click: self.active || self.invalid,
            intent: if self.active && !self.invalid {
                self.destination.map(|destination| Intent {
                    target: self.frame.target,
                    source: self.source,
                    destination,
                })
            } else {
                None
            },
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn source(kind: FileKind) -> FileEntry {
        FileEntry {
            name: "中文".into(),
            path: "/tree/中文".into(),
            kind,
            size: None,
            modified_at: None,
            owner: String::new(),
            group: String::new(),
            permissions: String::new(),
        }
    }
    fn frame() -> Frame {
        Frame {
            target: Target {
                tab: uuid::Uuid::nil(),
                generation: 1,
                connection: "one".into(),
            },
            revision: 1,
            token: 1,
            selection: 1,
            layout: [0.; 11],
        }
    }
    fn begin() -> Gesture {
        Gesture::begin(frame(), source(FileKind::Folder), [10., 10.], 1, true).unwrap()
    }
    #[test]
    fn ordinary_click_and_subthreshold_movement_do_not_move_or_suppress() {
        let r = begin().release(&frame(), [13., 14.], Some("/out"));
        assert!(!r.suppress_click && r.intent.is_none());
    }
    #[test]
    fn threshold_is_sticky_and_release_uses_latest_target() {
        let mut g = begin();
        assert!(g.motion(&frame(), [16., 10.], Some("/first")));
        assert!(g.motion(&frame(), [10., 10.], Some("/second")));
        let r = g.release(&frame(), [10., 10.], Some("/out"));
        assert!(r.suppress_click);
        assert_eq!(r.intent.unwrap().destination, "/out");
    }
    #[test]
    fn invalid_drop_suppresses_click_and_never_moves() {
        for dest in [
            None,
            Some("/tree"),
            Some("/tree/中文"),
            Some("/tree/中文/sub"),
            Some("relative"),
        ] {
            let r = begin().release(&frame(), [30., 30.], dest);
            assert!(r.suppress_click && r.intent.is_none());
        }
    }
    #[test]
    fn every_identity_revision_and_geometry_change_invalidates_the_gesture() {
        for n in 0..7 {
            let mut f = frame();
            match n {
                0 => f.target.connection = "other".into(),
                1 => f.target.generation += 1,
                2 => f.target.tab = uuid::Uuid::new_v4(),
                3 => f.revision += 1,
                4 => f.token += 1,
                5 => f.selection += 1,
                _ => f.layout[0] += 1.,
            };
            let r = begin().release(&f, [30., 30.], Some("/out"));
            assert!(r.suppress_click && r.intent.is_none());
        }
    }
    #[test]
    fn invalidation_is_permanent_even_if_old_frame_returns() {
        let mut g = begin();
        let mut f = frame();
        f.token += 1;
        assert!(g.motion(&f, [30., 30.], Some("/out")));
        let r = g.release(&frame(), [30., 30.], Some("/out"));
        assert!(r.suppress_click && r.intent.is_none());
    }
    #[test]
    fn links_special_files_and_selected_multiple_sources_do_not_arm() {
        for kind in [FileKind::Symlink, FileKind::Other] {
            assert!(Gesture::begin(frame(), source(kind), [0., 0.], 1, true).is_none());
        }
        assert!(Gesture::begin(frame(), source(FileKind::File), [0., 0.], 2, true).is_none());
        assert!(Gesture::begin(frame(), source(FileKind::File), [0., 0.], 2, false).is_some());
    }
    #[test]
    fn nonfinite_input_fails_closed() {
        let r = begin().release(&frame(), [f32::NAN, 30.], Some("/out"));
        assert!(r.suppress_click && r.intent.is_none());
        let mut f = frame();
        f.layout[0] = f32::INFINITY;
        assert!(Gesture::begin(f, source(FileKind::File), [0., 0.], 1, true).is_none());
    }
}
