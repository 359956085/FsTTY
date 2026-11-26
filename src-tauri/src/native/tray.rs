//! Minimal native restore/exit tray. Does not own Slint windows or application sessions.
use crate::models::AppError;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    Restore,
    Exit,
    Unavailable(String),
}
#[cfg(windows)]
pub use platform::NativeTray;
#[cfg(not(windows))]
pub struct NativeTray;
#[cfg(not(windows))]
impl NativeTray {
    pub fn new(_: bool) -> Result<Self, AppError> {
        Err(AppError::Internal("原生托盘仅支持 Windows".into()))
    }
    pub fn poll(&self) -> Option<TrayEvent> {
        None
    }
    pub fn signal(&self, _: TrayEvent) -> Result<(), AppError> {
        Err(AppError::Internal("原生托盘不可用".into()))
    }
}
fn icon_resource(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 6 || bytes[..4] != [0, 0, 1, 0] {
        return None;
    }
    let n = u16::from_le_bytes(bytes[4..6].try_into().ok()?) as usize;
    if n == 0 || n > 256 || bytes.len() < 6 + n * 16 {
        return None;
    }
    let entry = bytes[6..6 + n * 16].chunks_exact(16).min_by_key(|e| {
        let w = if e[0] == 0 { 256 } else { e[0] as i32 };
        (w - 32).abs()
    })?;
    let len = u32::from_le_bytes(entry[8..12].try_into().ok()?) as usize;
    let offset = u32::from_le_bytes(entry[12..16].try_into().ok()?) as usize;
    if offset < 6 + n * 16 || len == 0 {
        return None;
    }
    bytes.get(offset..offset.checked_add(len)?)
}
#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        cell::Cell,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc,
        },
        thread,
        time::Duration,
    };
    use windows_sys::Win32::{
        Foundation::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    };
    const CALLBACK: u32 = WM_APP + 73;
    const SIGNAL: u32 = WM_APP + 74;
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    fn error() -> AppError {
        AppError::Internal(format!("原生托盘：{}", std::io::Error::last_os_error()))
    }
    struct Context {
        events: mpsc::Sender<TrayEvent>,
        data: NOTIFYICONDATAW,
        taskbar: u32,
        english: bool,
    }
    pub struct NativeTray {
        hwnd: usize,
        events: mpsc::Receiver<TrayEvent>,
        done: mpsc::Receiver<()>,
        thread: Option<thread::JoinHandle<()>>,
        failed: Cell<bool>,
    }
    impl NativeTray {
        pub fn new(english: bool) -> Result<Self, AppError> {
            let (tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            let (done_tx, done_rx) = mpsc::sync_channel(1);
            let alive = Arc::new(AtomicBool::new(true));
            let running = alive.clone();
            let events = tx.clone();
            let thread = thread::Builder::new()
                .name("fstty-native-tray".into())
                .spawn(move || {
                    if let Err(e) = run(english, tx, &ready_tx, running) {
                        let _ = ready_tx.send(Err(e.to_string()));
                        let _ = events.send(TrayEvent::Unavailable(e.to_string()));
                    }
                    let _ = done_tx.send(());
                })
                .map_err(|e| AppError::Internal(e.to_string()))?;
            match ready_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(hwnd)) => Ok(Self {
                    hwnd,
                    events: rx,
                    done: done_rx,
                    thread: Some(thread),
                    failed: Cell::new(false),
                }),
                other => {
                    alive.store(false, Ordering::Release);
                    Err(AppError::Internal(format!("无法建立原生托盘：{other:?}")))
                }
            }
        }
        pub fn poll(&self) -> Option<TrayEvent> {
            match self.events.try_recv() {
                Ok(e) => Some(e),
                Err(mpsc::TryRecvError::Disconnected) if !self.failed.replace(true) => {
                    Some(TrayEvent::Unavailable("托盘消息循环已结束".into()))
                }
                _ => None,
            }
        }
        /// App-owned wake entry, also exercised by the native acceptance harness.
        pub fn signal(&self, event: TrayEvent) -> Result<(), AppError> {
            let id = match event {
                TrayEvent::Restore => 1,
                TrayEvent::Exit => 2,
                _ => return Err(AppError::Validation("无效托盘动作".into())),
            };
            if unsafe { PostMessageW(self.hwnd as HWND, SIGNAL, id, 0) } == 0 {
                Err(error())
            } else {
                Ok(())
            }
        }
    }
    impl Drop for NativeTray {
        fn drop(&mut self) {
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
            };
            if self.done.recv_timeout(Duration::from_secs(3)).is_ok() {
                if let Some(t) = self.thread.take() {
                    let _ = t.join();
                }
            } else {
                log::error!("native tray cleanup not confirmed");
            }
        }
    }
    unsafe extern "system" fn procedure(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            if message == WM_NCCREATE {
                let create = &*(l as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            }
            let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Context;
            if !pointer.is_null() {
                let ctx = &*pointer;
                if ctx.taskbar != 0 && message == ctx.taskbar {
                    if Shell_NotifyIconW(NIM_ADD, &ctx.data) == 0 {
                        let _ = ctx
                            .events
                            .send(TrayEvent::Unavailable("Windows 托盘重新注册失败".into()));
                    }
                    return 0;
                }
                match message {
                    SIGNAL => {
                        if w == 1 {
                            let _ = ctx.events.send(TrayEvent::Restore);
                        } else if w == 2 {
                            let _ = ctx.events.send(TrayEvent::Exit);
                        }
                        return 0;
                    }
                    CALLBACK => {
                        if l as u32 == WM_LBUTTONUP {
                            let _ = ctx.events.send(TrayEvent::Restore);
                        } else if matches!(l as u32, WM_RBUTTONUP | WM_CONTEXTMENU) {
                            let menu = CreatePopupMenu();
                            if !menu.is_null() {
                                let restore = wide(if ctx.english {
                                    "Show main window"
                                } else {
                                    "显示主窗口"
                                });
                                let exit = wide(if ctx.english {
                                    "Exit FsTTY"
                                } else {
                                    "退出 FsTTY"
                                });
                                AppendMenuW(menu, MF_STRING, 1, restore.as_ptr());
                                AppendMenuW(menu, MF_STRING, 2, exit.as_ptr());
                                let mut point = POINT::default();
                                GetCursorPos(&mut point);
                                SetForegroundWindow(hwnd);
                                let action = TrackPopupMenu(
                                    menu,
                                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                                    point.x,
                                    point.y,
                                    0,
                                    hwnd,
                                    std::ptr::null(),
                                );
                                DestroyMenu(menu);
                                if action == 1 {
                                    let _ = ctx.events.send(TrayEvent::Restore);
                                } else if action == 2 {
                                    let _ = ctx.events.send(TrayEvent::Exit);
                                }
                                PostMessageW(hwnd, WM_NULL, 0, 0);
                            }
                        }
                        return 0;
                    }
                    WM_CLOSE => {
                        EndMenu();
                        Shell_NotifyIconW(NIM_DELETE, &ctx.data);
                        DestroyWindow(hwnd);
                        return 0;
                    }
                    WM_DESTROY => {
                        PostQuitMessage(0);
                        return 0;
                    }
                    _ => {}
                }
            }
            DefWindowProcW(hwnd, message, w, l)
        }
    }
    fn run(
        english: bool,
        events: mpsc::Sender<TrayEvent>,
        ready: &mpsc::SyncSender<Result<usize, String>>,
        alive: Arc<AtomicBool>,
    ) -> Result<(), AppError> {
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class = wide(&format!("FsTTY.Native.Tray.{}", uuid::Uuid::new_v4()));
            let wc = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err(error());
            }
            let taskbar = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            let mut ctx = Box::new(Context {
                events,
                data: std::mem::zeroed(),
                taskbar,
                english,
            });
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                (&mut *ctx as *mut Context).cast(),
            );
            if hwnd.is_null() {
                UnregisterClassW(class.as_ptr(), instance);
                return Err(error());
            }
            let result = (|| {
                let mut bytes = icon_resource(include_bytes!("../../icons/icon.ico"))
                    .ok_or_else(|| AppError::Internal("托盘图标无效".into()))?
                    .to_vec();
                let icon = CreateIconFromResourceEx(
                    bytes.as_mut_ptr(),
                    bytes.len() as u32,
                    1,
                    0x00030000,
                    32,
                    32,
                    LR_DEFAULTCOLOR,
                );
                if icon.is_null() {
                    return Err(error());
                }
                ctx.data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                ctx.data.hWnd = hwnd;
                ctx.data.uID = 1;
                ctx.data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
                ctx.data.uCallbackMessage = CALLBACK;
                ctx.data.hIcon = icon;
                let tip = wide("FsTTY · Slint");
                ctx.data.szTip[..tip.len()].copy_from_slice(&tip);
                if Shell_NotifyIconW(NIM_ADD, &ctx.data) == 0 {
                    return Err(error());
                }
                if !alive.load(Ordering::Acquire) || ready.send(Ok(hwnd as usize)).is_err() {
                    return Ok(());
                }
                let mut message = MSG::default();
                loop {
                    let received = GetMessageW(&mut message, std::ptr::null_mut(), 0, 0);
                    if received == 0 {
                        break;
                    }
                    if received < 0 {
                        return Err(error());
                    }
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                Ok(())
            })();
            Shell_NotifyIconW(NIM_DELETE, &ctx.data);
            if IsWindow(hwnd) != 0 {
                DestroyWindow(hwnd);
            }
            if !ctx.data.hIcon.is_null() {
                DestroyIcon(ctx.data.hIcon);
            }
            UnregisterClassW(class.as_ptr(), instance);
            result
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_icon_resource_is_bounded() {
        assert!(icon_resource(include_bytes!("../../icons/icon.ico")).is_some());
        assert!(icon_resource(&[]).is_none());
        let mut bad = vec![0, 0, 1, 0, 1, 0];
        bad.extend([0u8; 16]);
        assert!(icon_resource(&bad).is_none());
    }
}
