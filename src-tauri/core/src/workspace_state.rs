//! Native layout and tab references only. Never stores credentials or starts a host.
use crate::models::{AppError, LocalShell};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::Path,
};
pub const FILE_NAME: &str = "native-layout.v1.json";
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum Source {
    Ssh(String),
    Local(String),
    Quick(LocalShell),
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub id: String,
    pub source: Source,
    #[serde(default)]
    pub run_as_admin: bool,
    /// Display-only history. Never a command, connection target or file operation path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_directory: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileColumns {
    pub name: u32,
    pub size: u32,
    pub modified: u32,
}
impl Default for FileColumns {
    fn default() -> Self {
        Self {
            name: 140,
            size: 72,
            modified: 132,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preferences {
    pub version: u32,
    #[serde(default = "default_width")]
    pub left_width: u32,
    #[serde(default)]
    pub left_collapsed: bool,
    #[serde(default = "default_right_width")]
    pub right_width: u32,
    #[serde(default = "default_right_collapsed")]
    pub right_collapsed: bool,
    #[serde(default)]
    pub file_columns: FileColumns,
    #[serde(default = "history_width")]
    pub history_width: u32,
    #[serde(default = "history_height")]
    pub history_height: u32,
    #[serde(default)]
    pub tabs: Vec<Tab>,
    #[serde(default)]
    pub active: Option<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}
fn default_width() -> u32 {
    260
}
fn default_right_width() -> u32 {
    460
}
fn history_width() -> u32 {
    640
}
fn history_height() -> u32 {
    380
}
fn default_right_collapsed() -> bool {
    true
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            version: 1,
            left_width: 260,
            left_collapsed: false,
            right_width: default_right_width(),
            right_collapsed: default_right_collapsed(),
            file_columns: FileColumns::default(),
            history_width: history_width(),
            history_height: history_height(),
            tabs: vec![],
            active: None,
            extra: BTreeMap::new(),
        }
    }
}
/// Lexical validation only: does not access the filesystem or interpret Shell syntax.
/// Local terminals may report Windows, UNC or Git Bash absolute paths.
pub fn valid_directory(path: &str, local: bool) -> bool {
    if path.is_empty() || path.len() > 4096 || path.chars().any(char::is_control) {
        return false;
    }
    if path.starts_with('/') {
        return true;
    }
    if !local {
        return false;
    }
    let b = path.as_bytes();
    let drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\');
    let unc = path.strip_prefix("\\\\").is_some_and(|p| {
        let mut parts = p.split('\\');
        parts.next().is_some_and(|p| !p.is_empty()) && parts.next().is_some_and(|p| !p.is_empty())
    });
    drive || unc
}
impl Preferences {
    pub fn validate(&self) -> Result<(), AppError> {
        if self.version != 1
            || !(220..=420).contains(&self.left_width)
            // Earlier native previews allowed explicit widths down to 300.
            || !(300..=800).contains(&self.right_width)
            || !(120..=480).contains(&self.file_columns.name)
            || !(64..=160).contains(&self.file_columns.size)
            || !(112..=240).contains(&self.file_columns.modified)
            || !(220..=4096).contains(&self.history_width)
            || !(180..=4096).contains(&self.history_height)
            || self.tabs.len() > 100
        {
            return Err(error("原生布局无效或超过上限"));
        }
        let mut ids = HashSet::new();
        for t in &self.tabs {
            if t.last_directory
                .as_deref()
                .is_some_and(|p| !valid_directory(p, !matches!(t.source, Source::Ssh(_))))
            {
                return Err(error("原生标签的上次目录无效或超过上限"));
            }
            if uuid::Uuid::parse_str(&t.id).is_err() || !ids.insert(&t.id) {
                return Err(error("原生标签标识无效或重复"));
            }
            match &t.source {
                Source::Ssh(id) | Source::Local(id) => {
                    if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
                        return Err(error("原生会话引用无效"));
                    }
                }
                Source::Quick(_) => {}
            }
            if matches!(t.source, Source::Ssh(_)) && t.run_as_admin {
                return Err(error("SSH 标签不能包含本地管理员标记"));
            }
        }
        if self.active.as_ref().is_some_and(|id| !ids.contains(id)) {
            return Err(error("原生活动标签不存在"));
        }
        Ok(())
    }
    pub fn retain(&mut self, mut valid: impl FnMut(&Tab) -> bool) {
        self.tabs.retain(|t| valid(t));
        if !self
            .tabs
            .iter()
            .any(|t| Some(&t.id) == self.active.as_ref())
        {
            self.active = self.tabs.first().map(|t| t.id.clone());
        }
    }
}
pub fn load(directory: &Path) -> Result<Preferences, AppError> {
    let file = match fs::File::open(directory.join(FILE_NAME)) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(e) => return Err(error(e)),
    };
    let mut b = vec![];
    file.take(65537).read_to_end(&mut b).map_err(error)?;
    if b.len() > 65536 {
        return Err(error("原生布局文件过大"));
    }
    let p: Preferences = serde_json::from_slice(&b).map_err(error)?;
    p.validate()?;
    Ok(p)
}
pub fn save(
    directory: &Path,
    value: Preferences,
    replace: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), AppError> {
    value.validate()?;
    let mut current = load(directory)?;
    current.left_width = value.left_width;
    current.left_collapsed = value.left_collapsed;
    current.right_width = value.right_width;
    current.right_collapsed = value.right_collapsed;
    current.file_columns = value.file_columns;
    current.history_width = value.history_width;
    current.history_height = value.history_height;
    current.tabs = value.tabs;
    current.active = value.active;
    let bytes = serde_json::to_vec_pretty(&current).map_err(error)?;
    if bytes.len() > 65536 {
        return Err(error("原生布局文件过大"));
    }
    fs::create_dir_all(directory).map_err(error)?;
    let temp = directory.join(format!(".{FILE_NAME}.{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        replace(&temp, &directory.join(FILE_NAME))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(error)
}
fn error(e: impl std::fmt::Display) -> AppError {
    AppError::Persistence(e.to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn tab() -> Tab {
        Tab {
            id: uuid::Uuid::new_v4().to_string(),
            source: Source::Ssh("saved".into()),
            run_as_admin: false,
            last_directory: None,
        }
    }
    #[test]
    fn old_defaults_validation_and_pruning() {
        let old: Preferences =
            serde_json::from_str(r#"{"version":1,"future":{"keep":true}}"#).unwrap();
        assert_eq!(old.left_width, 260);
        assert_eq!(old.right_width, 460);
        assert_eq!(old.file_columns, FileColumns::default());
        assert_eq!((old.history_width, old.history_height), (640, 380));
        assert!(old.right_collapsed);
        assert!(old.tabs.is_empty());
        old.validate().unwrap();
        let mut p = Preferences::default();
        let a = tab();
        p.active = Some(a.id.clone());
        p.tabs = vec![a.clone(), tab()];
        p.validate().unwrap();
        p.retain(|t| t.id != a.id);
        assert_eq!(p.active, Some(p.tabs[0].id.clone()));
        p.tabs.push(p.tabs[0].clone());
        assert!(p.validate().is_err());
        p.tabs.pop();
        p.tabs[0].run_as_admin = true;
        assert!(p.validate().is_err());
        p.tabs[0].run_as_admin = false;
        p.left_width = 421;
        assert!(p.validate().is_err());
    }
    #[test]
    fn right_panel_limits_and_explicit_visibility_round_trip() {
        let mut p = Preferences::default();
        for width in [299, 300, 360, 600, 800, 801] {
            p.right_width = width;
            p.right_collapsed = false;
            assert_eq!(p.validate().is_ok(), (300..=800).contains(&width));
            assert_eq!(
                serde_json::from_value::<Preferences>(serde_json::to_value(&p).unwrap()).unwrap(),
                p
            );
        }
    }
    #[test]
    fn directories_are_bounded_display_only_absolute_paths_and_old_tabs_still_load() {
        for (path, local) in [
            ("/home/中文 folder", false),
            ("C:/Users/中文", true),
            (r"D:\long name", true),
            (r"\\server\share\中文", true),
            ("/c/Users", true),
        ] {
            assert!(valid_directory(path, local), "{path}");
        }
        for path in [
            "",
            "relative",
            "C:relative",
            "file:///home/a",
            "/a\n",
            "/a\0",
            r"\\server",
            r"\\server\",
        ] {
            assert!(!valid_directory(path, true), "{path:?}");
        }
        assert!(!valid_directory("C:/Users", false));
        assert!(!valid_directory(&format!("/{}", "x".repeat(4096)), false));
        let mut p = Preferences::default();
        let mut t = tab();
        let old: Tab = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        assert!(old.last_directory.is_none());
        t.last_directory = Some("/home/中文 folder".into());
        p.tabs.push(t);
        p.validate().unwrap();
        assert_eq!(
            serde_json::from_slice::<Preferences>(&serde_json::to_vec(&p).unwrap()).unwrap(),
            p
        );
        p.tabs[0].last_directory = Some("C:/local".into());
        assert!(p.validate().is_err());
    }
    #[test]
    fn history_size_limits_are_independent_of_window_dimensions() {
        for (width, height, valid) in [
            (220, 180, true),
            (4096, 4096, true),
            (219, 380, false),
            (640, 179, false),
            (4097, 180, false),
            (220, 4097, false),
        ] {
            let p = Preferences {
                history_width: width,
                history_height: height,
                ..Default::default()
            };
            assert_eq!(p.validate().is_ok(), valid);
        }
    }
    #[test]
    fn file_columns_are_bounded_and_missing_columns_use_defaults() {
        let mut p: Preferences =
            serde_json::from_str(r#"{"version":1,"rightWidth":310,"fileColumns":{"size":112}}"#)
                .unwrap();
        assert_eq!(
            p.file_columns,
            FileColumns {
                name: 140,
                size: 112,
                modified: 132
            }
        );
        p.validate().unwrap();
        for (name, size, modified, valid) in [
            (120, 64, 112, true),
            (480, 160, 240, true),
            (119, 72, 132, false),
            (481, 72, 132, false),
            (140, 63, 132, false),
            (140, 161, 132, false),
            (140, 72, 111, false),
            (140, 72, 241, false),
        ] {
            p.file_columns = FileColumns {
                name,
                size,
                modified,
            };
            assert_eq!(p.validate().is_ok(), valid);
        }
    }
    #[test]
    fn atomic_failure_unknown_fields_and_corrupt_primary() {
        let d = std::env::temp_dir().join(format!("fstty-native-layout-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        let file = d.join(FILE_NAME);
        fs::write(&file, r#"{"version":1,"future":42}"#).unwrap();
        let before = fs::read(&file).unwrap();
        let mut p = load(&d).unwrap();
        p.right_width = 527;
        p.history_width = 571;
        p.history_height = 312;
        p.file_columns = FileColumns {
            name: 412,
            size: 96,
            modified: 167,
        };
        p.right_collapsed = false;
        p.tabs.push(tab());
        p.tabs[0].last_directory = Some("/home/保留 空格".into());
        p.active = Some(p.tabs[0].id.clone());
        assert!(save(&d, p.clone(), |_, _| Err(
            std::io::ErrorKind::PermissionDenied.into()
        ))
        .is_err());
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
        let expected = p.clone();
        save(&d, p, |from, to| {
            fs::remove_file(to)?;
            fs::rename(from, to)
        })
        .unwrap();
        assert_eq!(load(&d).unwrap(), expected);
        assert_eq!(load(&d).unwrap().extra["future"], 42);
        fs::write(&file, b"bad").unwrap();
        assert!(save(&d, Preferences::default(), |_, _| panic!(
            "must not replace"
        ))
        .is_err());
        assert_eq!(fs::read(&file).unwrap(), b"bad");
        fs::remove_dir_all(d).unwrap();
    }
}
