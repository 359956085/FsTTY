//! A job keeps one guard per destination across the overwrite prompt and slot wait.
use crate::models::AppError;
use crate::services::local_files::is_link;
use std::{io, path::Path, time::SystemTime};

#[derive(Debug, PartialEq, Eq)]
struct FileStamp {
    volume: u64,
    id: u128,
    size: u64,
    modified: SystemTime,
}

fn observe(path: &Path) -> Result<Option<FileStamp>, AppError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(inspect_error(e)),
    };
    if is_link(&metadata) || !metadata.is_file() {
        return Err(AppError::Validation("本地目标不是普通文件".into()));
    }
    stamp(path, metadata).map(Some).map_err(inspect_error)
}

fn inspect_error(e: io::Error) -> AppError {
    AppError::Persistence(format!("无法检查本地目标：{e}"))
}

#[cfg(windows)]
fn stamp(path: &Path, _: std::fs::Metadata) -> io::Result<FileStamp> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
    };
    // Request metadata only and release the handle before waiting for the user.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if is_link(&metadata) || !metadata.is_file() {
        return Err(io::Error::other("本地目标不是普通文件"));
    }
    let mut info = FILE_ID_INFO::default();
    // SAFETY: file owns the live handle, and the output buffer matches FileIdInfo.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    let (volume, id) = if ok != 0 {
        (
            info.VolumeSerialNumber,
            u128::from_ne_bytes(info.FileId.Identifier),
        )
    } else {
        // Some file systems only provide a legacy index. Never fall back to
        // comparing just size and timestamp if both queries fail.
        let mut legacy = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the same live handle and a writable output structure.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut legacy) } == 0 {
            return Err(io::Error::last_os_error());
        }
        (
            u64::from(legacy.dwVolumeSerialNumber),
            (u128::from(legacy.nFileIndexHigh) << 32) | u128::from(legacy.nFileIndexLow),
        )
    };
    Ok(FileStamp {
        volume,
        id,
        size: metadata.len(),
        modified: metadata.modified()?,
    })
}

#[cfg(unix)]
fn stamp(_: &Path, metadata: std::fs::Metadata) -> io::Result<FileStamp> {
    use std::os::unix::fs::MetadataExt;
    Ok(FileStamp {
        volume: metadata.dev(),
        id: u128::from(metadata.ino()),
        size: metadata.len(),
        modified: metadata.modified()?,
    })
}

#[derive(Default)]
pub(crate) struct DownloadGuard {
    expected: Option<FileStamp>,
    pub(crate) overwrite: bool,
}

impl DownloadGuard {
    pub(super) fn new(overwrite: bool) -> Self {
        Self {
            expected: None,
            overwrite,
        }
    }

    pub(super) async fn check(&mut self, target: &Path) -> Result<(), AppError> {
        let path = target.to_owned();
        let observed = tokio::task::spawn_blocking(move || observe(&path))
            .await
            .map_err(|e| AppError::Internal(e.to_string()))??;
        if self.expected.is_some() && self.expected != observed {
            return Err(changed());
        }
        self.expected = observed;
        if self.expected.is_some() && !self.overwrite {
            return Err(conflict());
        }
        Ok(())
    }

    pub(super) async fn commit(&mut self, temp: &Path, target: &Path) -> Result<(), AppError> {
        let path = target.to_owned();
        let part = temp.to_owned();
        let expected = self.expected.take();
        // Never move the original aside. Verify and rename on the same blocking
        // worker so a failed commit needs no backup or destructive rollback.
        let result = tokio::task::spawn_blocking(move || {
            let current = observe(&path)?;
            if expected.is_some() && current != expected {
                return Err(changed());
            }
            if expected.is_none() && current.is_some() {
                return Ok(current);
            }
            match publish(&part, &path, expected.is_some()) {
                Ok(()) => Ok(None),
                Err(e) if expected.is_none() && e.kind() == io::ErrorKind::AlreadyExists => {
                    observe(&path)?.map(Some).ok_or_else(changed)
                }
                Err(e) => Err(AppError::Persistence(format!("无法提交本地文件：{e}"))),
            }
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?;
        match result? {
            None => Ok(()),
            Some(stamp) => {
                self.expected = Some(stamp);
                Err(conflict())
            }
        }
    }
}

fn conflict() -> AppError {
    AppError::Conflict("本地文件已存在".into())
}

fn changed() -> AppError {
    AppError::Validation("本地目标已变化，未覆盖文件，请重新下载".into())
}

#[cfg(windows)]
fn publish(temp: &Path, target: &Path, replace: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from = wide(temp);
    let to = wide(target);
    let flags = if replace {
        MOVEFILE_REPLACE_EXISTING
    } else {
        0
    };
    // SAFETY: both validated paths are NUL terminated and live for the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn publish(temp: &Path, target: &Path, _: bool) -> io::Result<()> {
    std::fs::rename(temp, target)
}

#[cfg(all(test, windows))]
#[test]
fn new_download_cannot_replace_an_arrival_after_the_last_check() {
    let dir = std::env::temp_dir().join(format!("fm-publish-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let temp = dir.join("file.part");
    let target = dir.join("file");
    std::fs::write(&temp, b"download").unwrap();
    std::fs::write(&target, b"arrived").unwrap();
    let error = publish(&temp, &target, false).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&target).unwrap(), b"arrived");
    assert_eq!(std::fs::read(&temp).unwrap(), b"download");
    std::fs::remove_dir_all(dir).unwrap();
}
