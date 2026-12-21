//! Single native desktop per Windows user, logon session and data directory.
//! No window handle, command line or credentials cross the process boundary.
#[cfg(windows)]
pub use windows::DesktopInstance;

#[cfg(not(windows))]
pub struct DesktopInstance;

#[cfg(not(windows))]
impl DesktopInstance {
    pub fn acquire(_: &std::path::Path, _: bool) -> std::io::Result<Option<Self>> {
        Ok(Some(Self))
    }

    pub fn take_activation(&self) -> std::io::Result<bool> {
        Ok(false)
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        fs::{self, OpenOptions},
        io,
        os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::Path,
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_ALREADY_EXISTS, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
        },
        System::Threading::{CreateEventW, SetEvent, WaitForSingleObject},
    };

    pub struct DesktopInstance(OwnedHandle);

    fn event_name(directory: &Path) -> io::Result<Vec<u16>> {
        let user = fstty_broker::windows::current_identity().map_err(io::Error::other)?;
        fs::create_dir_all(directory)?;
        // Resolve aliases (case, junctions, relative paths) by the opened directory.
        let file = OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(directory)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the live directory handle and writable structure outlive the call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fstty_broker::windows::wide(&format!(
            r"Local\FsTTY.Native.{}.{:08x}.{:08x}{:08x}",
            user.sid, info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
        )))
    }

    impl DesktopInstance {
        /// The first handle owns the desktop until shutdown. An auto-reset event
        /// retains an early wake and coalesces launches until the UI polls it.
        /// A diagnostic invocation must never be reported as a passing smoke
        /// test merely because an existing desktop was found.
        pub fn acquire(directory: &Path, diagnostic: bool) -> io::Result<Option<Self>> {
            let name = event_name(directory)?;
            // SAFETY: a NUL-terminated name, default security and no inheritance.
            let raw = unsafe { CreateEventW(ptr::null(), 0, 0, name.as_ptr()) };
            let status = unsafe { GetLastError() };
            if raw.is_null() {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            // SAFETY: each successful CreateEventW call returns a new owned handle.
            let event = unsafe { OwnedHandle::from_raw_handle(raw) };
            if status != ERROR_ALREADY_EXISTS {
                return Ok(Some(Self(event)));
            }
            if diagnostic {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Native acceptance directory is already in use",
                ));
            }
            // SAFETY: event is live and opened with modify access.
            if unsafe { SetEvent(event.as_raw_handle()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(None)
        }

        pub fn take_activation(&self) -> io::Result<bool> {
            // SAFETY: zero timeout never blocks the UI or lightweight timer.
            match unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 => Ok(true),
                WAIT_TIMEOUT => Ok(false),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }
}
