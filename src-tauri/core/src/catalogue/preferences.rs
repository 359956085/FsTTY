//! Separate native-only preferences. Never reads or rewrites WebView/session/settings stores.
use crate::models::AppError;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::Path,
};
pub const FILE_NAME: &str = "native-workspace.v1.json";
const MAX_BYTES: u64 = 64 * 1024;
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Preferences {
    pub version: u32,
    #[serde(default)]
    pub favorites: Vec<String>,
    #[serde(default)]
    pub collapsed_groups: Vec<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            version: 1,
            favorites: vec![],
            collapsed_groups: vec![],
            extra: BTreeMap::new(),
        }
    }
}
impl Preferences {
    pub fn renamed_group(&self, old: &str, new: &str) -> Self {
        let old = format!("group:{old}");
        let new = format!("group:{new}");
        let mut next = self.clone();
        if next.collapsed_groups.contains(&old) {
            next.collapsed_groups.retain(|k| k != &old);
            if !next.collapsed_groups.contains(&new) {
                next.collapsed_groups.push(new);
            }
        }
        next
    }

    pub fn filtered(&self, favorite: impl Fn(&str) -> bool, group: impl Fn(&str) -> bool) -> Self {
        let mut next = self.clone();
        next.favorites.retain(|k| favorite(k));
        next.collapsed_groups.retain(|k| group(k));
        next
    }
    pub fn toggled(&self, key: &str, group: bool) -> Result<Self, AppError> {
        let mut next = self.clone();
        let values = if group {
            &mut next.collapsed_groups
        } else {
            &mut next.favorites
        };
        if let Some(index) = values.iter().position(|v| v == key) {
            values.remove(index);
        } else {
            values.push(key.into());
        }
        next.validate()?;
        Ok(next)
    }
    pub fn validate(&self) -> Result<(), AppError> {
        if self.version != 1 {
            return Err(AppError::Persistence("不支持的原生工作区偏好版本".into()));
        }
        for (groups, values) in [(false, &self.favorites), (true, &self.collapsed_groups)] {
            let mut seen = HashSet::new();
            if values.len() > 100
                || values.iter().any(|v| {
                    v.is_empty()
                        || v.len() > 512
                        || v.chars().any(char::is_control)
                        || !seen.insert(v)
                        || if groups {
                            !(v.starts_with("group:") || v == "quick:group")
                        } else {
                            !(v.starts_with("ssh:")
                                || v.starts_with("local:")
                                || v.starts_with("quick:"))
                        }
                })
            {
                return Err(AppError::Validation(
                    "原生工作区偏好格式不正确或超过上限".into(),
                ));
            }
        }
        Ok(())
    }
}
pub fn load(directory: &Path) -> Result<Preferences, AppError> {
    let file = match fs::File::open(directory.join(FILE_NAME)) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(e) => return Err(persistence(e)),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(persistence)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(AppError::Persistence("原生工作区偏好文件过大".into()));
    }
    let value: Preferences = serde_json::from_slice(&bytes).map_err(persistence)?;
    value.validate()?;
    Ok(value)
}
pub fn save(
    directory: &Path,
    next: Preferences,
    replace: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), AppError> {
    next.validate()?;
    // Preserve fields owned by future workspace slices; refuse corrupt/new-version primary files.
    let mut current = load(directory)?;
    current.favorites = next.favorites;
    current.collapsed_groups = next.collapsed_groups;
    let bytes = serde_json::to_vec_pretty(&current).map_err(persistence)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(AppError::Persistence("原生工作区偏好文件过大".into()));
    }
    fs::create_dir_all(directory).map_err(persistence)?;
    let path = directory.join(format!(".{FILE_NAME}.{}.tmp", uuid::Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(persistence)?;
    let result = (|| {
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        replace(&path, &directory.join(FILE_NAME))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&path);
    }
    result.map_err(persistence)
}
fn persistence(e: impl std::fmt::Display) -> AppError {
    AppError::Persistence(e.to_string())
}
