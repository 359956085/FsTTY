//! One opt-in event while the native caller is waiting for its update helper.
//! The deployment process keeps the caller token and waits for the process itself.
use super::*;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

// A standard owner can wait but cannot grant itself signal rights. Only elevated
// administrators and SYSTEM can request shutdown. Never reuse a pre-existing event.
const ACCESS: &str = "D:P(A;;0x00100000;;;OW)(A;;GA;;;BA)(A;;GA;;;SY)";

fn name(pid: u32, created: u64) -> Vec<u16> {
    windows::wide(&format!(r"Local\FsTTY.UpdateExit.v1.{pid}.{created}"))
}

pub(super) fn create(access: &str) -> crate::Result<Handle> {
    let stamp =
        creation_time(unsafe { GetCurrentProcess() }).map_err(|_| "无法识别更新调用进程")?;
    let label = name(std::process::id(), stamp);
    let descriptor = windows::security_descriptor(access)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    let event = Handle(unsafe {
        CreateEventExW(
            &attributes,
            label.as_ptr(),
            CREATE_EVENT_MANUAL_RESET,
            SYNCHRONIZE,
        )
    });
    if event.0.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Err("无法独占更新退出事件".into());
    }
    Ok(event)
}

pub(crate) fn arm() -> crate::Result<Handle> {
    create(ACCESS)
}

#[test]
fn real_receiver_rejects_duplicates_and_returns_on_helper_exit() {
    let receiver = arm().unwrap();
    assert!(arm().is_err());
    let helper = Handle(unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) });
    assert!(!helper.0.is_null());
    assert!(wait(&receiver, &helper, 0).is_err());
    assert_ne!(unsafe { SetEvent(helper.0) }, 0);
    assert!(!wait(&receiver, &helper, 1000).unwrap());
    drop(receiver);
    arm().unwrap();
}

/// The helper is waiting on the installer, which is waiting on us. Once the
/// installer has captured the token, return control to normal desktop shutdown.
pub(crate) fn wait(event: &Handle, helper: &Handle, timeout_ms: u32) -> crate::Result<bool> {
    let handles = [event.0, helper.0];
    match unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) } {
        WAIT_OBJECT_0 => Ok(true),
        n if n == WAIT_OBJECT_0 + 1 => Ok(false),
        WAIT_TIMEOUT => Err("安全管理操作超时".into()),
        _ => Err("无法等待更新退出事件".into()),
    }
}

fn signal(label: &[u16]) -> Result<bool, u32> {
    let event = Handle(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, label.as_ptr()) });
    if event.0.is_null() {
        return match unsafe { GetLastError() } {
            ERROR_FILE_NOT_FOUND => Ok(false), // Legacy releases have no receiver.
            error => Err(error),
        };
    }
    if unsafe { SetEvent(event.0) } == 0 {
        return Err(unsafe { GetLastError() });
    }
    Ok(true)
}

/// Called only for an exact installed path match in an authorized online update.
/// A cooperative caller must exit cleanly. Never force it down after signalling.
pub(super) fn drain(processes: &[Target], caller: &Handle, budget: Duration) -> crate::Result<()> {
    let pid = unsafe { GetProcessId(caller.0) };
    if pid == 0 {
        return Err(inspection_failure(pid, "update_pid", unsafe {
            GetLastError()
        }));
    }
    let Some(target) = processes.iter().find(|item| item.pid == pid) else {
        return Ok(());
    };
    let inspect = |error| inspection_failure(pid, "update_exit", error);
    let created = creation_time(caller.0).map_err(inspect)?;
    if created != creation_time(target.handle.0).map_err(inspect)? {
        return Err(inspect(ERROR_INVALID_PARAMETER));
    }
    if !signal(&name(pid, created)).map_err(inspect)? {
        return Ok(());
    }
    if !target.wait(budget).map_err(inspect)? {
        return Err(format!(
            "[desktop_exit_timeout] pid={pid} 旧桌面尚未完成更新收尾，已停止部署"
        ));
    }
    let mut code = 1;
    if unsafe { GetExitCodeProcess(target.handle.0, &mut code) } == 0 {
        return Err(inspect(unsafe { GetLastError() }));
    }
    if code != 0 {
        return Err(format!(
            "[desktop_wait_failed] pid={pid} exit_code={code} 旧桌面更新收尾失败，已停止部署"
        ));
    }
    Ok(())
}
