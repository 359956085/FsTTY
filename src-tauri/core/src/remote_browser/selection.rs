//! Directory-scoped stable-path selection. No UI indices or transport ownership.
use crate::models::FileEntry;
use std::collections::{BTreeSet, HashSet};
#[derive(Clone, Default)]
pub struct Selection {
    paths: BTreeSet<String>,
    active: Option<String>,
    anchor: Option<String>,
    revision: u64,
}
impl Selection {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn contains(&self, path: &str) -> bool {
        self.paths.contains(path)
    }
    pub fn len(&self) -> usize {
        self.paths.len()
    }
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }
    pub fn clear(&mut self) {
        self.paths.clear();
        self.active = None;
        self.anchor = None;
        self.revision += 1;
    }
    pub fn reconcile(&mut self, entries: &[FileEntry]) {
        let available = entries
            .iter()
            .map(|e| e.path.as_str())
            .collect::<HashSet<_>>();
        let before = (self.paths.clone(), self.active.clone(), self.anchor.clone());
        self.paths.retain(|p| available.contains(p.as_str()));
        if self
            .active
            .as_deref()
            .is_some_and(|p| !available.contains(p))
        {
            self.active = self.paths.iter().next().cloned();
        }
        if self
            .anchor
            .as_deref()
            .is_some_and(|p| !available.contains(p))
        {
            self.anchor = None;
        }
        if before != (self.paths.clone(), self.active.clone(), self.anchor.clone()) {
            self.revision += 1;
        }
    }
    pub fn click(&mut self, entries: &[FileEntry], path: &str, ctrl: bool, shift: bool) -> bool {
        let Some(index) = entries.iter().position(|e| e.path == path) else {
            return false;
        };
        let anchor = self
            .anchor
            .as_ref()
            .and_then(|p| entries.iter().position(|e| &e.path == p));
        if let Some(anchor) = anchor.filter(|_| shift) {
            if !ctrl {
                self.paths.clear();
            }
            self.paths.extend(
                entries[anchor.min(index)..=anchor.max(index)]
                    .iter()
                    .map(|e| e.path.clone()),
            );
        } else {
            self.anchor = Some(path.into());
            if ctrl {
                if !self.paths.remove(path) {
                    self.paths.insert(path.into());
                }
            } else {
                self.paths.clear();
                self.paths.insert(path.into());
            }
        }
        self.active = Some(path.into());
        self.revision += 1;
        true
    }
    pub fn focus(&mut self, entries: &[FileEntry], path: &str, ctrl: bool, shift: bool) -> bool {
        if ctrl && !shift {
            if !entries.iter().any(|e| e.path == path) {
                return false;
            }
            self.active = Some(path.into());
            if self.anchor.is_none() {
                self.anchor = Some(path.into());
            }
            self.revision += 1;
            true
        } else {
            self.click(entries, path, ctrl, shift)
        }
    }
    pub fn context(&mut self, entries: &[FileEntry], path: &str) -> bool {
        if !entries.iter().any(|e| e.path == path) {
            return false;
        }
        if self.contains(path) {
            self.active = Some(path.into());
            self.revision += 1;
            true
        } else {
            self.click(entries, path, false, false)
        }
    }
    pub fn all(&mut self, entries: &[FileEntry]) {
        self.paths = entries.iter().map(|e| e.path.clone()).collect();
        if !self.active.as_ref().is_some_and(|p| self.paths.contains(p)) {
            self.active = entries.first().map(|e| e.path.clone());
        }
        self.anchor = self.active.clone();
        self.revision += 1;
    }
    /// Snapshot in displayed order, with duplicate paths removed, for future batch operations.
    pub fn snapshot(&self, entries: &[FileEntry]) -> Vec<FileEntry> {
        let mut seen = HashSet::new();
        entries
            .iter()
            .filter(|e| self.contains(&e.path) && seen.insert(e.path.as_str()))
            .cloned()
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::FileKind;
    fn rows() -> Vec<FileEntry> {
        ["z-folder", "中文", ".hidden", "a-file", "linked"]
            .iter()
            .map(|n| FileEntry {
                name: (*n).into(),
                path: format!("/root/{n}"),
                kind: FileKind::File,
                size: None,
                modified_at: None,
                owner: String::new(),
                group: String::new(),
                permissions: String::new(),
            })
            .collect()
    }
    fn selected(s: &Selection, r: &[FileEntry]) -> Vec<String> {
        s.snapshot(r).iter().map(|e| e.name.clone()).collect()
    }
    #[test]
    fn plain_and_control_click_toggle_without_losing_active_focus() {
        let r = rows();
        let mut s = Selection::default();
        s.click(&r, &r[0].path, false, false);
        s.click(&r, &r[2].path, true, false);
        assert_eq!(selected(&s, &r), ["z-folder", ".hidden"]);
        s.click(&r, &r[0].path, true, false);
        assert_eq!(s.active(), Some(r[0].path.as_str()));
        assert_eq!(selected(&s, &r), [".hidden"]);
        s.click(&r, &r[1].path, false, false);
        assert_eq!(selected(&s, &r), ["中文"]);
    }
    #[test]
    fn shift_ranges_expand_shrink_and_reverse_in_displayed_order() {
        let r = rows();
        let mut s = Selection::default();
        s.click(&r, &r[2].path, false, false);
        s.click(&r, &r[4].path, false, true);
        assert_eq!(selected(&s, &r), [".hidden", "a-file", "linked"]);
        s.click(&r, &r[3].path, false, true);
        assert_eq!(selected(&s, &r), [".hidden", "a-file"]);
        s.click(&r, &r[0].path, false, true);
        assert_eq!(selected(&s, &r), ["z-folder", "中文", ".hidden"]);
    }
    #[test]
    fn control_shift_unions_a_range_and_control_arrow_moves_only_focus() {
        let r = rows();
        let mut s = Selection::default();
        s.click(&r, &r[0].path, false, false);
        s.click(&r, &r[3].path, true, false);
        s.click(&r, &r[4].path, true, true);
        assert_eq!(selected(&s, &r), ["z-folder", "a-file", "linked"]);
        s.focus(&r, &r[1].path, true, false);
        assert_eq!(selected(&s, &r), ["z-folder", "a-file", "linked"]);
        assert_eq!(s.active(), Some(r[1].path.as_str()));
    }
    #[test]
    fn context_keeps_a_batch_but_unselected_context_replaces_it() {
        let r = rows();
        let mut s = Selection::default();
        s.all(&r);
        s.context(&r, &r[2].path);
        assert_eq!(s.len(), 5);
        s.click(&r, &r[4].path, true, false);
        s.context(&r, &r[4].path);
        assert_eq!(selected(&s, &r), ["linked"]);
    }
    #[test]
    fn refresh_prunes_missing_paths_and_repairs_anchor_without_selecting_new_files() {
        let r = rows();
        let mut s = Selection::default();
        s.click(&r, &r[1].path, false, false);
        s.click(&r, &r[3].path, true, false);
        let remaining = vec![r[1].clone(), r[2].clone()];
        s.reconcile(&remaining);
        assert_eq!(selected(&s, &remaining), ["中文"]);
        s.click(&remaining, &r[2].path, false, true);
        assert_eq!(selected(&s, &remaining), [".hidden"]);
    }
    #[test]
    fn duplicate_paths_are_unique_and_clear_invalidates_selection() {
        let mut r = rows();
        r.push(r[0].clone());
        let mut s = Selection::default();
        s.all(&r);
        assert_eq!(s.len(), 5);
        assert_eq!(s.snapshot(&r).len(), 5);
        let revision = s.revision();
        s.clear();
        assert!(s.is_empty());
        assert!(s.active().is_none());
        assert!(s.revision() > revision);
    }
    #[test]
    fn stale_missing_path_never_changes_selection() {
        let r = rows();
        let mut s = Selection::default();
        s.all(&r);
        let n = s.revision();
        assert!(!s.click(&r, "/other/path", false, false));
        assert!(!s.context(&r, "/other/path"));
        assert_eq!(s.revision(), n);
    }
}
