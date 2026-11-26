//! Native workspace presentation; no UI framework, connection, or credential ownership.
use crate::{
    font_input::Modifiers,
    models::{AppError, LocalSession, LocalShell, WorkspaceSession, WorkspaceSessionGroup},
};
pub mod interaction;
pub mod preferences;
#[derive(Clone, Debug)]
pub enum Target {
    Ssh(String),
    Local(LocalSession),
    Quick(LocalShell, bool),
}
#[derive(Clone, Debug)]
struct Entry {
    key: String,
    name: String,
    description: String,
    tags: Vec<String>,
    target: Target,
    source: Option<WorkspaceSession>,
}
struct Group {
    key: String,
    name: String,
    entries: Vec<Entry>,
}
pub struct Catalogue {
    groups: Vec<Group>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: String,
    pub name: String,
    pub description: String,
    pub header: bool,
    pub collapsed: bool,
    pub favorite: bool,
    pub count: usize,
}
impl Catalogue {
    pub fn new(groups: Vec<WorkspaceSessionGroup>) -> Result<Self, AppError> {
        let mut seen = std::collections::HashSet::new();
        let mut result = Vec::new();
        for group in groups {
            let mut entries = Vec::new();
            for session in group.sessions {
                let source = Some(session.clone());
                let (key, name, description, tags, target) = match session {
                    WorkspaceSession::Ssh(s) => (
                        format!("ssh:{}", s.id),
                        s.name,
                        format!("{}@{}:{}", s.username, s.host, s.port),
                        s.tags,
                        Target::Ssh(s.id),
                    ),
                    WorkspaceSession::Local(s) => (
                        format!("local:{}", s.id),
                        s.name.clone(),
                        s.starting_directory.clone(),
                        s.tags.clone(),
                        Target::Local(s),
                    ),
                };
                if !seen.insert(key.clone()) {
                    return Err(AppError::Internal("会话列表包含重复标识".into()));
                }
                entries.push(Entry {
                    key,
                    name,
                    description,
                    tags,
                    target,
                    source,
                });
            }
            result.push(Group {
                key: format!("group:{}", group.name),
                name: group.name,
                entries,
            });
        }
        result.push(Group {
            key: "quick:group".into(),
            name: String::new(),
            entries: [
                ("cmd", "CMD", LocalShell::Cmd, false),
                ("powershell", "PowerShell", LocalShell::Powershell, false),
                ("git-bash", "Git Bash", LocalShell::GitBash, false),
                ("admin-cmd", "CMD", LocalShell::Cmd, true),
            ]
            .into_iter()
            .map(|(id, name, shell, admin)| Entry {
                key: format!("quick:{id}"),
                name: name.into(),
                description: String::new(),
                tags: vec![],
                target: Target::Quick(shell, admin),
                source: None,
            })
            .collect(),
        });
        Ok(Self { groups: result })
    }
    pub fn rows(
        &self,
        query: &str,
        favorites: bool,
        prefs: &preferences::Preferences,
        english: bool,
    ) -> Vec<Row> {
        let query = query.trim().to_lowercase();
        let mut rows = Vec::new();
        for group in &self.groups {
            let entries = group
                .entries
                .iter()
                .filter_map(|e| {
                    let favorite = prefs.favorites.contains(&e.key);
                    let description = match &e.target {
                        Target::Local(s) => {
                            local_description(s.run_as_admin, &s.starting_directory, english)
                        }
                        Target::Quick(_, admin) => local_description(*admin, "", english),
                        _ => e.description.clone(),
                    };
                    let name = if e.key == "quick:admin-cmd" {
                        if english {
                            "Administrator CMD"
                        } else {
                            "管理员 CMD"
                        }
                        .into()
                    } else {
                        e.name.clone()
                    };
                    let haystack =
                        format!("{name} {description} {}", e.tags.join(" ")).to_lowercase();
                    if (favorites && !favorite) || !haystack.contains(&query) {
                        return None;
                    }
                    Some(Row {
                        key: e.key.clone(),
                        name,
                        description,
                        header: false,
                        collapsed: false,
                        favorite,
                        count: 0,
                    })
                })
                .collect::<Vec<_>>();
            if entries.is_empty() {
                continue;
            }
            let collapsed = prefs.collapsed_groups.contains(&group.key);
            let name = if group.key == "quick:group" {
                if english {
                    "Quick start"
                } else {
                    "快速启动"
                }
            } else if group.name.is_empty() || group.name == "未分组" {
                if english {
                    "Ungrouped"
                } else {
                    "未分组"
                }
            } else {
                &group.name
            };
            rows.push(Row {
                key: group.key.clone(),
                name: name.into(),
                description: String::new(),
                header: true,
                collapsed,
                favorite: false,
                count: entries.len(),
            });
            if !collapsed {
                rows.extend(entries);
            }
        }
        rows
    }
    pub fn prune_preferences(&self, prefs: &preferences::Preferences) -> preferences::Preferences {
        let entries = self
            .groups
            .iter()
            .flat_map(|g| &g.entries)
            .map(|e| e.key.as_str())
            .collect::<std::collections::HashSet<_>>();
        let groups = self
            .groups
            .iter()
            .filter(|g| !g.entries.is_empty())
            .map(|g| g.key.as_str())
            .collect::<std::collections::HashSet<_>>();
        prefs.filtered(|key| entries.contains(key), |key| groups.contains(key))
    }
    pub fn source(&self, key: &str, visible: &[Row]) -> Option<WorkspaceSession> {
        self.target(key, visible)?;
        self.groups
            .iter()
            .flat_map(|g| &g.entries)
            .find(|e| e.key == key)?
            .source
            .clone()
    }
    /// Resolve against the currently displayed rows, never a stale filtered index.
    pub fn target(&self, key: &str, visible: &[Row]) -> Option<Target> {
        if !visible.iter().any(|row| !row.header && row.key == key) {
            return None;
        }
        self.groups
            .iter()
            .flat_map(|g| &g.entries)
            .find(|e| e.key == key)
            .map(|e| e.target.clone())
    }
}
fn local_description(admin: bool, path: &str, english: bool) -> String {
    let label = match (admin, english) {
        (true, true) => "Administrator",
        (true, false) => "管理员权限",
        (false, true) => "Standard",
        (false, false) => "普通权限",
    };
    if path.is_empty() {
        label.into()
    } else {
        format!("{label} · {path}")
    }
}
#[derive(Default)]
pub struct LaunchKeyGate {
    held: Option<String>,
}
impl LaunchKeyGate {
    pub fn reset(&mut self) {
        self.held = None;
    }
    /// (consumed, launch). Consume held repeats after focus moves into the new terminal.
    pub fn key(
        &mut self,
        code: &str,
        m: Modifiers,
        repeat: bool,
        composing: bool,
        list_focused: bool,
    ) -> (bool, bool) {
        if repeat && self.held.as_deref() == Some(code) {
            return (true, false);
        }
        if !repeat {
            self.reset();
        }
        if !list_focused
            || m.ctrl
            || m.alt
            || m.meta
            || !matches!(code, "Enter" | "NumpadEnter" | "Space")
        {
            return (false, false);
        }
        if repeat || composing {
            return (true, false);
        }
        self.held = Some(code.into());
        (true, true)
    }
}
#[cfg(test)]
mod tests;
