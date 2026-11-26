//! Win32 services for the native facade. No Slint/Tauri window objects cross threads.
use crate::models::AppError;
use fstty_core::desktop_actions::{Outcome, Request};
pub(super) async fn perform(request: Request) -> Result<Outcome, AppError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("fstty-native-desktop".into())
        .spawn(move || {
            let result = match request {
                Request::Directory {
                    owner,
                    initial,
                    english,
                } => choose(owner, &initial, english, 0).map(Outcome::Directory),
                Request::HistoryFile {
                    owner,
                    save,
                    english,
                } => choose(owner, "", english, if save { 2 } else { 1 }).map(Outcome::HistoryFile),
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
fn choose(_: usize, _: &str, _: bool, _: u8) -> Result<Option<String>, AppError> {
    Err(AppError::Internal("此原生入口仅支持 Windows".into()))
}
#[cfg(windows)]
fn choose(
    owner: usize,
    initial: &str,
    english: bool,
    mode: u8,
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
        let dialog: IFileDialog = if mode == 2 {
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
                        0 => FOS_PICKFOLDERS,
                        1 => FOS_FILEMUSTEXIST,
                        _ => FOS_OVERWRITEPROMPT | FOS_NOREADONLYRETURN,
                    }
                    | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST
                    | FOS_NOCHANGEDIR,
            )
            .map_err(error)?;
        let title: Vec<u16> = match (mode, english) {
            (0, true) => "Choose starting directory",
            (0, false) => "选择起始目录",
            (1, true) => "Import command history",
            (1, false) => "导入命令历史",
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
            "fstty-command-history-{}.json",
            time::OffsetDateTime::now_utc().unix_timestamp()
        )
        .encode_utf16()
        .chain(Some(0))
        .collect();
        if mode != 0 {
            dialog.SetFileTypes(&filters).map_err(error)?;
            dialog
                .SetDefaultExtension(windows::core::w!("json"))
                .map_err(error)?;
            if mode == 2 {
                dialog
                    .SetFileName(PCWSTR(export_name.as_ptr()))
                    .map_err(error)?;
            }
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
        if (mode == 0 && !std::path::Path::new(&text).is_dir())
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
        let result = super::perform(fstty_core::desktop_actions::Request::Directory {
            owner: 0,
            initial: String::new(),
            english: false,
        })
        .await;
        assert!(result.is_err());
    }
}
