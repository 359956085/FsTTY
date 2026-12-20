//! Immutable GUI download intent, captured before the asynchronous OS destination chooser.
use crate::{
    file_tasks::Operation,
    models::{AppError, FileEntry, FileKind},
    remote_browser::Target,
};
#[derive(Clone)]
pub struct Plan {
    pub target: Target,
    pub suggested_name: Option<String>,
    paths: Vec<String>,
}
impl Plan {
    pub fn new(target: Target, entries: Vec<FileEntry>) -> Result<Self, AppError> {
        if entries.is_empty() || entries.len() > 256 {
            return Err(AppError::Validation(
                "Select 1–256 download roots / 下载需选择 1～256 项".into(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        let mut unique = vec![];
        for e in entries {
            if !e.path.starts_with('/')
                || e.path.len() > 4096
                || e.path.chars().any(char::is_control)
            {
                return Err(AppError::Validation(
                    "Invalid remote download path / 远端下载路径无效".into(),
                ));
            }
            if seen.insert(e.path.clone()) {
                unique.push(e)
            }
        }
        let suggested_name = if unique.len() == 1 && unique[0].kind == FileKind::File {
            let name = &unique[0].name;
            if name.is_empty()
                || name == "."
                || name == ".."
                || name.contains(['/', '\\'])
                || name.chars().any(char::is_control)
            {
                return Err(AppError::Validation(
                    "Invalid download filename / 下载文件名无效".into(),
                ));
            }
            Some(name.clone())
        } else {
            None
        };
        Ok(Self {
            target,
            suggested_name,
            paths: unique.into_iter().map(|e| e.path).collect(),
        })
    }
    pub fn operation(&self, live: &Target, destination: String) -> Result<Operation, AppError> {
        if live != &self.target {
            return Err(AppError::Connection(
                "Download target changed or disconnected / 下载目标连接已变化或失效".into(),
            ));
        }
        if destination.is_empty()
            || destination.len() > 16384
            || destination.chars().any(char::is_control)
            || !std::path::Path::new(&destination).is_absolute()
        {
            return Err(AppError::Validation(
                "Invalid local download destination / 本地下载目标无效".into(),
            ));
        }
        if self.suggested_name.is_some() {
            Ok(Operation::Download {
                remote_path: self.paths[0].clone(),
                local_path: destination,
            })
        } else {
            Ok(Operation::DownloadBatch {
                remote_paths: self.paths.clone(),
                local_directory: destination,
            })
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn target() -> Target {
        Target {
            tab: uuid::Uuid::new_v4(),
            generation: 1,
            connection: "actual".into(),
        }
    }
    fn entry(name: &str, kind: FileKind) -> FileEntry {
        FileEntry {
            name: name.into(),
            path: format!("/remote/{name}"),
            kind,
            size: None,
            modified_at: None,
            owner: String::new(),
            group: String::new(),
            permissions: String::new(),
        }
    }
    fn destination() -> String {
        std::env::temp_dir()
            .join("download-destination")
            .to_string_lossy()
            .into_owned()
    }
    #[test]
    fn single_regular_file_uses_save_as_and_retains_original_source() {
        let t = target();
        let p = Plan::new(t.clone(), vec![entry("中文 file.bin", FileKind::File)]).unwrap();
        assert_eq!(p.suggested_name.as_deref(), Some("中文 file.bin"));
        assert!(
            matches!(p.operation(&t,destination()).unwrap(),Operation::Download{remote_path,..} if remote_path=="/remote/中文 file.bin")
        );
    }
    #[test]
    fn folders_mixed_selection_and_links_use_batch_without_following_or_dropping_roots() {
        let t = target();
        for roots in [
            vec![entry("folder", FileKind::Folder)],
            vec![
                entry("folder", FileKind::Folder),
                entry("a", FileKind::File),
                entry("link", FileKind::Symlink),
            ],
            vec![entry("link", FileKind::Symlink)],
        ] {
            let n = roots.len();
            let p = Plan::new(t.clone(), roots).unwrap();
            assert!(p.suggested_name.is_none());
            assert!(
                matches!(p.operation(&t,destination()).unwrap(),Operation::DownloadBatch{remote_paths,..} if remote_paths.len()==n)
            );
        }
    }
    #[test]
    fn duplicates_are_compacted_and_empty_oversized_or_unsafe_intents_fail_before_io() {
        let t = target();
        let e = entry("file", FileKind::File);
        let p = Plan::new(t.clone(), vec![e.clone(), e.clone()]).unwrap();
        assert!(p.suggested_name.is_some());
        assert!(Plan::new(t.clone(), vec![]).is_err());
        assert!(Plan::new(t.clone(), vec![e; 257]).is_err());
        assert!(Plan::new(t.clone(), vec![entry("../escape", FileKind::File)]).is_err());
        let mut e = entry("a", FileKind::File);
        e.path = "relative".into();
        assert!(Plan::new(t.clone(), vec![e]).is_err());
        assert!(p.operation(&t, "relative".into()).is_err());
    }
    #[test]
    fn stale_tab_connection_or_generation_cannot_consume_destination() {
        let t = target();
        let p = Plan::new(t.clone(), vec![entry("a", FileKind::File)]).unwrap();
        for stale in [
            Target {
                tab: uuid::Uuid::new_v4(),
                ..t.clone()
            },
            Target {
                connection: "reconnected".into(),
                ..t.clone()
            },
            Target {
                generation: 2,
                ..t.clone()
            },
        ] {
            assert!(p.operation(&stale, destination()).is_err());
        }
        assert!(p.operation(&t, destination()).is_ok());
    }
}
