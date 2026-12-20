//! Win32 services for the native facade. No Slint/Tauri window objects cross threads.
use crate::models::AppError;
use fstty_core::desktop_actions::{Outcome, Request};
pub(super) async fn perform(
    request: Request,
    log_directory: std::path::PathBuf,
) -> Result<Outcome, AppError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("fstty-native-desktop".into())
        .spawn(move || {
            let result = match request {
                Request::OpenProject => open_project().map(|()| Outcome::ProjectOpened),
                Request::OpenLogDirectory => open_log_directory(&log_directory, open_folder)
                    .map(|()| Outcome::LogDirectoryOpened),
                Request::Directory {
                    owner,
                    initial,
                    english,
                } => choose(owner, &initial, english, 0, "").map(Outcome::Directory),
                Request::PolicyFile {
                    owner,
                    save,
                    english,
                } => choose(owner, "", english, if save { 6 } else { 5 }, "")
                    .map(Outcome::PolicyFile),
                Request::HistoryFile {
                    owner,
                    save,
                    english,
                } => choose(owner, "", english, if save { 2 } else { 1 }, "")
                    .map(Outcome::HistoryFile),
                Request::TransferDestination {
                    owner,
                    suggested_name,
                    english,
                } => choose(
                    owner,
                    "",
                    english,
                    if suggested_name.is_some() { 4 } else { 3 },
                    suggested_name.as_deref().unwrap_or(""),
                )
                .map(Outcome::TransferDestination),
                Request::CopyText(text) => copy(&text).map(|()| Outcome::Copied),
            };
            let _ = tx.send(result);
        })
        .map_err(|e| AppError::Internal(e.to_string()))?;
    rx.await.map_err(|e| AppError::Internal(e.to_string()))?
}
#[cfg(windows)]
fn copy(text: &str) -> Result<(), AppError> {
    clipboard_win::set_clipboard_string(text)
        .map_err(|_| AppError::Internal("无法写入 Windows 剪贴板".into()))
}
#[cfg(not(windows))]
fn copy(_: &str) -> Result<(), AppError> {
    Err(AppError::Internal("此原生入口仅支持 Windows".into()))
}
#[cfg(not(windows))]
fn choose(_: usize, _: &str, _: bool, _: u8, _: &str) -> Result<Option<String>, AppError> {
    Err(AppError::Internal("此原生入口仅支持 Windows".into()))
}
#[cfg(windows)]
fn choose(
    owner: usize,
    initial: &str,
    english: bool,
    mode: u8,
    suggested_name: &str,
) -> Result<Option<String>, AppError> {
    use windows::{
        core::{Interface, HRESULT, PCWSTR},
        Win32::{Foundation::HWND, System::Com::*, UI::Shell::*},
    };
    fn error(e: windows::core::Error) -> AppError {
        AppError::Internal(format!("目录选择失败：{e}"))
    }
    unsafe {
        let hwnd = HWND(owner as *mut std::ffi::c_void);
        let mut process = 0;
        if owner == 0
            || windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd.0) == 0
            || windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                hwnd.0,
                &mut process,
            ) == 0
            || process != windows_sys::Win32::System::Threading::GetCurrentProcessId()
        {
            return Err(AppError::Validation("目录选择的所属窗口已失效".into()));
        }
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(error)?;
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe {
                    CoUninitialize();
                }
            }
        }
        let _apartment = Apartment;
        let dialog: IFileDialog = if mode == 2 || mode == 4 || mode == 6 {
            let d: IFileSaveDialog =
                CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).map_err(error)?;
            d.cast().map_err(error)?
        } else {
            let d: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(error)?;
            d.cast().map_err(error)?
        };
        dialog
            .SetOptions(
                dialog.GetOptions().map_err(error)?
                    | match mode {
                        0 | 3 => FOS_PICKFOLDERS,
                        1 | 5 => FOS_FILEMUSTEXIST,
                        _ => FOS_OVERWRITEPROMPT | FOS_NOREADONLYRETURN,
                    }
                    | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST
                    | FOS_NOCHANGEDIR,
            )
            .map_err(error)?;
        let title: Vec<u16> = match (mode, english) {
            (5, true) => "Import command policy",
            (5, false) => "导入命令策略",
            (6, true) => "Export command policy",
            (6, false) => "导出命令策略",
            (0, true) => "Choose starting directory",
            (0, false) => "选择起始目录",
            (1, true) => "Import command history",
            (1, false) => "导入命令历史",
            (3, true) => "Choose download folder",
            (3, false) => "选择下载目标文件夹",
            (4, true) => "Save file as",
            (4, false) => "文件另存为",
            (_, true) => "Export command history",
            (_, false) => "导出命令历史",
        }
        .encode_utf16()
        .chain(Some(0))
        .collect();
        dialog.SetTitle(PCWSTR(title.as_ptr())).map_err(error)?;
        let filters = [Common::COMDLG_FILTERSPEC {
            pszName: windows::core::w!("JSON"),
            pszSpec: windows::core::w!("*.json"),
        }];
        let export_name: Vec<u16> = format!(
            "{}-{}.json",
            if mode == 6 {
                "fstty-mcp-command-policy"
            } else {
                "fstty-command-history"
            },
            time::OffsetDateTime::now_utc().unix_timestamp()
        )
        .encode_utf16()
        .chain(Some(0))
        .collect();
        if mode == 1 || mode == 2 || mode == 5 || mode == 6 {
            dialog.SetFileTypes(&filters).map_err(error)?;
            dialog
                .SetDefaultExtension(windows::core::w!("json"))
                .map_err(error)?;
            if mode == 2 || mode == 6 {
                dialog
                    .SetFileName(PCWSTR(export_name.as_ptr()))
                    .map_err(error)?;
            }
        }
        if mode == 4 {
            let name = suggested_name
                .encode_utf16()
                .chain(Some(0))
                .collect::<Vec<_>>();
            dialog.SetFileName(PCWSTR(name.as_ptr())).map_err(error)?;
        }
        if std::path::Path::new(initial).is_dir() {
            let initial: Vec<u16> = initial.encode_utf16().chain(Some(0)).collect();
            if let Ok(item) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(initial.as_ptr()), None)
            {
                let _ = dialog.SetFolder(&item);
            }
        }
        match dialog.Show(Some(hwnd)) {
            Ok(()) => {}
            Err(e) if e.code() == HRESULT::from_win32(1223) => return Ok(None),
            Err(e) => return Err(error(e)),
        }
        let item = dialog.GetResult().map_err(error)?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(error)?;
        let text = name
            .to_string()
            .map_err(|_| AppError::Validation("所选目录的字符无效".into()));
        CoTaskMemFree(Some(name.0.cast()));
        let text = text?;
        if (matches!(mode, 0 | 3) && !std::path::Path::new(&text).is_dir())
            || (mode == 1 && !std::path::Path::new(&text).is_file())
        {
            return Err(AppError::Validation("所选目录不存在或无法访问".into()));
        }
        Ok(Some(text))
    }
}
#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn invalid_owner_is_rejected_without_showing_dialog() {
        let result = super::perform(
            fstty_core::desktop_actions::Request::Directory {
                owner: 0,
                initial: String::new(),
                english: false,
            },
            std::env::temp_dir(),
        )
        .await;
        assert!(result.is_err());
        for suggested_name in [None, Some("中文.bin".into())] {
            assert!(super::perform(
                fstty_core::desktop_actions::Request::TransferDestination {
                    owner: 0,
                    suggested_name,
                    english: true
                },
                std::env::temp_dir()
            )
            .await
            .is_err());
        }
    }
}

/// Directory creation and opener share one background worker. No shell command or UI-supplied path.
fn open_log_directory(
    path: &std::path::Path,
    open: impl FnOnce(&std::path::Path) -> Result<(), AppError>,
) -> Result<(), AppError> {
    std::fs::create_dir_all(path).map_err(|e| {
        AppError::Persistence(format!(
            "Unable to create log folder / 无法创建日志目录：{e}"
        ))
    })?;
    open(path)
}
#[cfg(windows)]
fn open_target(target: &std::ffi::OsStr) -> Result<(), AppError> {
    use std::os::windows::ffi::OsStrExt;
    let target = target.encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let verb = "open".encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let result = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        )
    };
    if result as isize > 32 {
        Ok(())
    } else {
        Err(AppError::Internal(format!(
            "Unable to open resource / 无法打开资源 ({})",
            result as isize
        )))
    }
}
#[cfg(windows)]
fn open_folder(path: &std::path::Path) -> Result<(), AppError> {
    open_target(path.as_os_str())
}
#[cfg(windows)]
fn open_project() -> Result<(), AppError> {
    open_target(std::ffi::OsStr::new(fstty_core::about::PROJECT_URL))
}
#[cfg(not(windows))]
fn open_folder(_: &std::path::Path) -> Result<(), AppError> {
    Err(AppError::Internal("此原生入口仅支持 Windows".into()))
}
#[cfg(not(windows))]
fn open_project() -> Result<(), AppError> {
    Err(AppError::Internal("此原生入口仅支持 Windows".into()))
}
#[cfg(test)]
mod log_tests {
    use super::*;
    #[test]
    fn log_folder_is_created_before_open_and_open_failure_is_reported() {
        let root = std::env::temp_dir().join(format!("fstty-log-folder-{}", uuid::Uuid::new_v4()));
        let path = root.join("带空格 logs");
        let result = open_log_directory(&path, |actual| {
            assert_eq!(actual, path);
            assert!(actual.is_dir());
            Err(AppError::Internal("opener rejected".into()))
        });
        assert!(matches!(result,Err(AppError::Internal(e)) if e=="opener rejected"));
        open_log_directory(&path, |_| Ok(())).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn log_folder_creation_failure_does_not_invoke_opener() {
        let root = std::env::temp_dir().join(format!("fstty-log-folder-{}", uuid::Uuid::new_v4()));
        std::fs::write(&root, b"blocked").unwrap();
        assert!(open_log_directory(&root.join("logs"), |_| panic!("must not open")).is_err());
        std::fs::remove_file(root).unwrap();
    }
}
