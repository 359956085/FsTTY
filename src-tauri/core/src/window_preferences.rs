//! Native-only window preferences. No session reconnect, settings rewrite or UI dependency.
use crate::models::AppError;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::Path,
};
pub const FILE_NAME: &str = "native-window.v1.json";
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preferences {
    pub version: u32,
    #[serde(default)]
    pub normal: Option<Bounds>,
    #[serde(default)]
    pub maximized: bool,
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, serde_json::Value>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            version: 1,
            normal: None,
            maximized: false,
            extra: Default::default(),
        }
    }
}
impl Preferences {
    pub fn validate(&self) -> Result<(), AppError> {
        if self.version != 1
            || self.normal.is_some_and(|r| {
                !(960..=8192).contains(&r.width)
                    || !(640..=8192).contains(&r.height)
                    || r.x.unsigned_abs() > 1_000_000
                    || r.y.unsigned_abs() > 1_000_000
            })
        {
            return Err(AppError::Persistence(
                "原生窗口偏好无效或版本不受支持".into(),
            ));
        }
        Ok(())
    }
}
/// Physical rectangles; require some title-area visibility instead of restoring off-screen.
pub fn visible(rect: Bounds, monitors: &[Bounds]) -> bool {
    monitors.iter().any(|m| {
        let right =
            (i64::from(rect.x) + i64::from(rect.width)).min(i64::from(m.x) + i64::from(m.width));
        let left = i64::from(rect.x).max(i64::from(m.x));
        let top = i64::from(rect.y).max(i64::from(m.y));
        let bottom = (i64::from(rect.y) + 40).min(i64::from(m.y) + i64::from(m.height));
        right - left >= 64 && bottom - top >= 24
    })
}
pub fn load(directory: &Path) -> Result<Preferences, AppError> {
    let file = match fs::File::open(directory.join(FILE_NAME)) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(e) => return Err(error(e)),
    };
    let mut b = vec![];
    file.take(8193).read_to_end(&mut b).map_err(error)?;
    if b.len() > 8192 {
        return Err(error("窗口偏好文件过大"));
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
    current.normal = value.normal;
    current.maximized = value.maximized;
    let bytes = serde_json::to_vec_pretty(&current).map_err(error)?;
    if bytes.len() > 8192 {
        return Err(error("窗口偏好文件过大"));
    }
    fs::create_dir_all(directory).map_err(error)?;
    let temp = directory.join(format!(".{FILE_NAME}.{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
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
    #[test]
    fn defaults_validation_and_monitor_visibility() {
        assert!(Preferences::default().normal.is_none());
        let b = Bounds {
            width: 1440,
            height: 920,
            x: -1400,
            y: 0,
        };
        assert!(visible(
            b,
            &[Bounds {
                x: -1920,
                y: 0,
                width: 1920,
                height: 1080
            }]
        ));
        assert!(!visible(
            b,
            &[Bounds {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080
            }]
        ));
        assert!(!visible(
            Bounds { y: -100, ..b },
            &[Bounds {
                x: -1920,
                y: 0,
                width: 1920,
                height: 1080
            }]
        ));
        assert!(Preferences {
            normal: Some(Bounds { width: 0, ..b }),
            ..Default::default()
        }
        .validate()
        .is_err());
    }
    #[test]
    fn atomic_failure_and_corruption_keep_previous_file() {
        let dir = std::env::temp_dir().join(format!("fstty-window-{}", uuid::Uuid::new_v4()));
        let p = Preferences {
            normal: Some(Bounds {
                width: 1200,
                height: 800,
                x: 80,
                y: 60,
            }),
            ..Default::default()
        };
        save(&dir, p.clone(), |a, b| fs::rename(a, b)).unwrap();
        let before = fs::read(dir.join(FILE_NAME)).unwrap();
        assert!(save(
            &dir,
            Preferences {
                maximized: true,
                ..p.clone()
            },
            |_, _| Err(std::io::Error::other("fixture"))
        )
        .is_err());
        assert_eq!(fs::read(dir.join(FILE_NAME)).unwrap(), before);
        assert_eq!(load(&dir).unwrap(), p);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::write(dir.join(FILE_NAME), b"bad").unwrap();
        assert!(save(&dir, p, |_, _| panic!("must not replace corrupt primary")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
