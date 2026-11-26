//! Framework-independent list navigation, drop resolution and mouse gesture lifetime.
use super::{Catalogue, Row};
use crate::session_editor::Action;
#[derive(Clone, Debug)]
pub struct GroupInfo {
    pub name: String,
    pub count: usize,
    pub editable: bool,
    pub keys: Vec<String>,
}
#[derive(Clone, Copy, Debug)]
pub enum Direction {
    Up,
    Down,
    Home,
    End,
    Left,
    Right,
}
#[derive(Debug)]
pub struct Navigation {
    pub key: String,
    pub fold: Option<bool>,
}
impl Catalogue {
    pub fn group(&self, key: &str, visible: &[Row]) -> Option<GroupInfo> {
        if !visible.iter().any(|r| r.header && r.key == key) {
            return None;
        }
        let g = self
            .groups
            .iter()
            .find(|g| g.key == key && g.key != "quick:group")?;
        Some(GroupInfo {
            name: g.name.clone(),
            count: g.entries.len(),
            editable: g.name != "未分组",
            keys: g.entries.iter().map(|e| e.key.clone()).collect(),
        })
    }
    pub fn navigation(&self, rows: &[Row], key: &str, direction: Direction) -> Option<Navigation> {
        if rows.is_empty() {
            return None;
        }
        let index = rows.iter().position(|r| r.key == key);
        let current = index.unwrap_or(0);
        let row = &rows[current];
        let selected = match direction {
            Direction::Home => 0,
            Direction::End => rows.len() - 1,
            Direction::Up => current.saturating_sub(1),
            Direction::Down => index.map_or(0, |i| (i + 1).min(rows.len() - 1)),
            Direction::Left if row.header => {
                return Some(Navigation {
                    key: row.key.clone(),
                    fold: (!row.collapsed).then_some(true),
                })
            }
            Direction::Right if row.header => {
                if row.collapsed {
                    return Some(Navigation {
                        key: row.key.clone(),
                        fold: Some(false),
                    });
                }
                if rows.get(current + 1).is_some_and(|r| !r.header) {
                    current + 1
                } else {
                    current
                }
            }
            Direction::Left => rows[..=current]
                .iter()
                .rposition(|r| r.header)
                .unwrap_or(current),
            Direction::Right => current,
        };
        Some(Navigation {
            key: rows[selected].key.clone(),
            fold: None,
        })
    }
    pub fn draggable(&self, key: &str, rows: &[Row]) -> bool {
        rows.iter().any(|r| r.key == key) && !key.starts_with("quick:")
    }
    pub fn drop_action(
        &self,
        source: &str,
        target: &str,
        after: bool,
        rows: &[Row],
    ) -> Option<Action> {
        if !self.draggable(source, rows) || !self.draggable(target, rows) {
            return None;
        }
        let source_group = self.groups.iter().position(|g| g.key == source);
        let target_group = self.groups.iter().position(|g| g.key == target);
        if let Some(from) = source_group {
            let to = target_group?;
            let mut index = to + usize::from(after);
            if index > from {
                index -= 1;
            }
            if from == index {
                return None;
            }
            return Some(Action::ReorderGroup {
                group: self.groups[from].name.clone(),
                index,
            });
        }
        let (from_group, from) = self.groups.iter().enumerate().find_map(|(g, group)| {
            group
                .entries
                .iter()
                .position(|e| e.key == source)
                .map(|i| (g, i))
        })?;
        let (to_group, mut index) = if let Some(group) = target_group {
            (group, self.groups[group].entries.len())
        } else {
            self.groups.iter().enumerate().find_map(|(g, group)| {
                group
                    .entries
                    .iter()
                    .position(|e| e.key == target)
                    .map(|i| (g, i + usize::from(after)))
            })?
        };
        if from_group == to_group && index > from {
            index -= 1;
        }
        if from_group == to_group && from == index {
            return None;
        }
        Some(Action::ReorderSession {
            key: source.into(),
            group: self.groups[to_group].name.clone(),
            index,
        })
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub content_y: f32,
    pub header: f32,
    pub entry: f32,
    pub gap: f32,
}
impl Geometry {
    pub fn row(&self, rows: &[Row], key: &str) -> Option<(f32, f32)> {
        let mut y = self.content_y;
        for row in rows {
            let height = if row.header { self.header } else { self.entry };
            if row.key == key {
                return Some((y, height));
            }
            y += height + self.gap;
        }
        None
    }
    pub fn hit(&self, rows: &[Row], x: f32, y: f32) -> Option<(String, bool)> {
        if ![
            self.x,
            self.y,
            self.width,
            self.height,
            self.content_y,
            self.header,
            self.entry,
            self.gap,
            x,
            y,
        ]
        .iter()
        .all(|v| v.is_finite())
            || x < self.x
            || x >= self.x + self.width
            || y < self.y
            || y >= self.y + self.height
        {
            return None;
        }
        let mut top = self.content_y;
        for row in rows {
            let height = if row.header { self.header } else { self.entry };
            if y >= top && y < top + height {
                return Some((row.key.clone(), y >= top + height / 2.));
            }
            top += height + self.gap;
        }
        None
    }
}
#[derive(Default)]
pub struct Gesture {
    press: Option<Press>,
    suppress: bool,
}
struct Press {
    key: String,
    x: f32,
    y: f32,
    epoch: u64,
    dragging: bool,
}
impl Gesture {
    pub fn begin(&mut self, key: String, x: f32, y: f32, epoch: u64, allowed: bool) {
        self.cancel();
        self.suppress = false;
        if allowed && x.is_finite() && y.is_finite() {
            self.press = Some(Press {
                key,
                x,
                y,
                epoch,
                dragging: false,
            });
        }
    }
    pub fn motion(&mut self, x: f32, y: f32, epoch: u64) -> Option<&str> {
        if self.press.as_ref()?.epoch != epoch || !x.is_finite() || !y.is_finite() {
            self.cancel();
            return None;
        }
        let p = self.press.as_mut()?;
        if (x - p.x).hypot(y - p.y) >= 5. {
            p.dragging = true;
            self.suppress = true;
        }
        if p.dragging {
            Some(&p.key)
        } else {
            None
        }
    }
    pub fn source(&self) -> Option<&str> {
        self.press
            .as_ref()
            .filter(|p| p.dragging)
            .map(|p| p.key.as_str())
    }
    pub fn release(&mut self, epoch: u64) -> Option<String> {
        let p = self.press.take()?;
        (p.dragging && p.epoch == epoch).then_some(p.key)
    }
    pub fn cancel(&mut self) {
        self.press = None;
    }
    pub fn clear_suppression(&mut self) {
        self.suppress = false;
    }
    pub fn suppressed(&self) -> bool {
        self.suppress
    }
    pub fn active(&self) -> bool {
        self.press.is_some()
    }
}
#[cfg(test)]
mod tests;
