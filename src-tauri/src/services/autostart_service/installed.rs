//! Validate the Run command in addition to the system's enabled/disabled state.
//! auto-launch alone treats any value named FsTTY as belonging to this installation.
use super::{AutostartBackend, AutostartResult, AutostartService, SystemAutostart};
use crate::{models::AppError, native::InstalledDesktop};
use fstty_broker::installation::{same_path, Installation};
use fstty_core::startup::Registration;
use std::path::Path;

impl AutostartService {
    // Never migrate a Run command implicitly. Keep the previous registration available
    // until the user can repair the old target with an explicit enable.
    pub(crate) fn check_previous_registration(&self, record: &Installation) -> AutostartResult<()> {
        self.run(|| check_previous(&SystemAutostart::new()?, record))
    }

    pub(crate) fn installed_registration(
        &self,
        desktop: &InstalledDesktop,
        change: Option<bool>,
    ) -> AutostartResult<Registration> {
        self.run(|| {
            let identity = fstty_broker::windows::current_identity().map_err(AppError::Internal)?;
            let record = desktop
                .recheck(change.is_some())
                .map_err(AppError::Validation)?;
            let backend = SystemAutostart::new()?;
            if let Some(command) = backend.command()?.filter(|_| !identity.elevated) {
                let path = target(&command)?;
                if !same_path(path, &record.directory.join("fstty.exe")) {
                    let mut migration = record.clone();
                    crate::installation::include_previous_directories(&mut migration)
                        .map_err(AppError::Internal)?;
                    return apply(&backend, &migration, true, change);
                }
            }
            apply(&backend, record, !identity.elevated, change)
        })
    }
}

trait RunEntry: AutostartBackend {
    fn command(&self) -> AutostartResult<Option<String>>;
}

impl RunEntry for SystemAutostart {
    fn command(&self) -> AutostartResult<Option<String>> {
        use fstty_broker::windows::wide;
        use windows_sys::Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
            System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_NOEXPAND, RRF_RT_REG_SZ},
        };
        let mut buf = vec![0u16; 32768];
        let mut size = (buf.len() * 2) as u32;
        // Read only REG_SZ. Never expand variables or evaluate a command.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                wide(r"Software\Microsoft\Windows\CurrentVersion\Run").as_ptr(),
                wide("FsTTY").as_ptr(),
                RRF_RT_REG_SZ | RRF_NOEXPAND,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS || size < 2 || !size.is_multiple_of(2) {
            return Err(AppError::Internal(
                "Cannot read startup command / 无法读取开机自启命令".into(),
            ));
        }
        String::from_utf16(&buf[..size as usize / 2 - 1])
            .map(Some)
            .map_err(|_| foreign_command())
    }
}

fn foreign_command() -> AppError {
    AppError::Validation(
        "Custom startup command preserved. Check the FsTTY login item. / 已保留自定义启动命令，请检查 FsTTY 启动项。".into(),
    )
}

fn target(command: &str) -> AutostartResult<&Path> {
    // auto-launch appends a space even with an empty argument list.
    let command = command.trim_matches(' ');
    let path = command
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| (!command.contains(char::is_whitespace)).then_some(command))
        .filter(|value| !value.contains('"') && !value.contains(char::is_control))
        .ok_or_else(foreign_command)?;
    if !Path::new(path).is_absolute() || path.ends_with(['/', '\\']) {
        return Err(foreign_command());
    }
    Ok(Path::new(path))
}

fn check_previous(backend: &impl RunEntry, record: &Installation) -> AutostartResult<()> {
    if matches!(registration_target(backend, record)?, Some(false)) {
        return Err(AppError::Validation(
            "Enable Launch at login to replace the old path / 开机自启仍指向旧目录，请在常规设置中启用自启以更新路径".into(),
        ));
    }
    Ok(())
}

fn enabled(backend: &impl RunEntry, record: &Installation) -> AutostartResult<bool> {
    Ok(registration_target(backend, record)? == Some(true) && backend.is_enabled()?)
}

// None: not registered. Some(true): current desktop. Some(false): known previous desktop.
fn registration_target(
    backend: &impl RunEntry,
    record: &Installation,
) -> AutostartResult<Option<bool>> {
    let Some(command) = backend.command()? else {
        return Ok(None);
    };
    let path = target(&command)?;
    if same_path(path, &record.directory.join("fstty.exe")) {
        return Ok(Some(true));
    }
    // A known old path can be replaced on explicit enable, never during a read.
    if record
        .previous_directories
        .iter()
        .any(|old| same_path(path, &old.join("fstty.exe")))
    {
        return Ok(Some(false));
    }
    Err(foreign_command())
}

fn apply(
    backend: &impl RunEntry,
    record: &Installation,
    writable: bool,
    change: Option<bool>,
) -> AutostartResult<Registration> {
    if !writable && change.is_some() {
        return Err(AppError::Validation(
            "Open FsTTY as a standard user / 请以普通权限打开 FsTTY".into(),
        ));
    }
    let checked = CheckedRun { backend, record };
    let actual = match change {
        Some(wanted) => super::set_enabled(&checked, wanted)?,
        None => checked.is_enabled()?,
    };
    Ok(Registration {
        enabled: actual,
        can_change: writable,
    })
}

// Reuse the shared serialized write and readback, verifying the target both times.
struct CheckedRun<'a, B> {
    backend: &'a B,
    record: &'a Installation,
}

impl<B: RunEntry> AutostartBackend for CheckedRun<'_, B> {
    fn is_enabled(&self) -> AutostartResult<bool> {
        enabled(self.backend, self.record)
    }
    fn enable(&self) -> AutostartResult<()> {
        self.backend.enable()
    }
    fn disable(&self) -> AutostartResult<()> {
        self.backend.disable()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const CURRENT: &str = r#""C:\Program Files\风时 FsTTY\fstty.exe" "#;
    const OLD: &str = r#""D:\Old Install\fstty.exe""#;

    fn record() -> Installation {
        Installation {
            schema: 1,
            directory: r"C:\Program Files\风时 FsTTY".into(),
            previous_directories: vec![r"D:\Old Install".into()],
            generation: uuid::Uuid::new_v4().to_string(),
            sha256: "0".repeat(64),
            files: vec!["fstty.exe".into()],
            version: env!("CARGO_PKG_VERSION").into(),
        }
    }

    #[derive(Default)]
    struct Fake {
        value: RefCell<Option<String>>,
        disabled: Cell<bool>,
        writes: Cell<usize>,
        ignore: Cell<bool>,
    }

    impl RunEntry for Fake {
        fn command(&self) -> AutostartResult<Option<String>> {
            Ok(self.value.borrow().clone())
        }
    }

    impl AutostartBackend for Fake {
        fn is_enabled(&self) -> AutostartResult<bool> {
            Ok(self.value.borrow().is_some() && !self.disabled.get())
        }
        fn enable(&self) -> AutostartResult<()> {
            self.writes.set(self.writes.get() + 1);
            if !self.ignore.get() {
                self.value.replace(Some(CURRENT.into()));
                self.disabled.set(false);
            }
            Ok(())
        }
        fn disable(&self) -> AutostartResult<()> {
            self.writes.set(self.writes.get() + 1);
            self.value.replace(None);
            Ok(())
        }
    }

    #[test]
    fn recognizes_quoted_command_and_task_manager_override() {
        let backend = Fake::default();
        let record = record();
        let run = |v| apply(&backend, &record, true, v).unwrap().enabled;
        assert!(!run(None));
        assert!(run(Some(true)));
        assert!(run(Some(true)));
        assert_eq!(backend.writes.get(), 1);
        backend.disabled.set(true);
        assert!(!run(None));
        assert!(run(Some(true)));
        assert!(!run(Some(false)));
        assert_eq!(backend.writes.get(), 3);
        assert!(backend.value.borrow().is_none());
    }

    #[test]
    fn explicit_enable_repairs_only_a_known_previous_command_and_verifies_readback() {
        let backend = Fake::default();
        let record = record();
        backend.value.replace(Some(OLD.into()));
        assert!(check_previous(&backend, &record).is_err());
        assert!(!apply(&backend, &record, true, None).unwrap().enabled);
        assert_eq!(backend.writes.get(), 0);
        backend.ignore.set(true);
        assert!(apply(&backend, &record, true, Some(true)).is_err());
        backend.ignore.set(false);
        assert!(apply(&backend, &record, true, Some(true)).unwrap().enabled);
        assert_eq!(backend.value.borrow().as_deref(), Some(CURRENT));
        assert!(check_previous(&backend, &record).is_ok());
    }

    #[test]
    fn existing_foreign_or_malformed_commands_are_never_replaced_or_removed() {
        let backend = Fake::default();
        for cmd in [
            r#""C:\Program Files\风时 FsTTY\fstty.exe" --mcp-stdio"#,
            r"C:\Program Files\风时 FsTTY\fstty.exe",
            r#""C:\Program Files\风时 FsTTY\fstty.exe"" "#,
            r#""D:\Old Install\fstty.exe" --data-dir other"#,
            r#""E:\custom\fstty.exe""#,
            "fstty.exe",
            "C:\\custom\\fstty.exe\0",
        ] {
            backend.value.replace(Some(cmd.into()));
            for change in [None, Some(true), Some(false)] {
                assert!(apply(&backend, &record(), true, change).is_err(), "{cmd:?}");
            }
            assert_eq!(backend.value.borrow().as_deref(), Some(cmd));
        }
        assert_eq!(backend.writes.get(), 0);
    }

    #[test]
    fn elevated_desktop_is_read_only_even_if_called_without_the_controller() {
        let backend = Fake::default();
        backend.value.replace(Some(CURRENT.into()));
        let state = apply(&backend, &record(), false, None).unwrap();
        assert!(state.enabled && !state.can_change);
        for value in [false, true] {
            assert!(apply(&backend, &record(), false, Some(value)).is_err());
        }
        assert_eq!(backend.writes.get(), 0);
    }
}
