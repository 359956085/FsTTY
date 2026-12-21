use crate::{
    protocol::{self, Request, Response, PIPE, SERVICE},
    store::Protector,
};
use std::{
    ffi::c_void,
    mem::{size_of, zeroed},
    os::windows::io::AsRawHandle,
    path::PathBuf,
    ptr::{null, null_mut},
};
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, Cryptography::*, *},
    System::{Pipes::*, Services::*, Threading::*},
    UI::Shell::*,
};
use zeroize::{Zeroize, Zeroizing};

pub fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}
fn os_error(label: &str) -> String {
    format!("{label}（Windows 错误 {}）", unsafe { GetLastError() })
}

pub struct Handle(pub HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
struct ScHandle(SC_HANDLE);
impl Drop for ScHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseServiceHandle(self.0);
            }
        }
    }
}

pub struct Local(pub *mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

fn token(handle: HANDLE) -> crate::Result<Handle> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(handle, TOKEN_QUERY, &mut token) } == 0 {
        return Err(os_error("无法查询进程身份"));
    }
    Ok(Handle(token))
}
fn token_info(token: HANDLE, kind: TOKEN_INFORMATION_CLASS) -> crate::Result<Vec<usize>> {
    let mut size = 0;
    unsafe {
        GetTokenInformation(token, kind, null_mut(), 0, &mut size);
    }
    if size == 0 {
        return Err(os_error("无法查询令牌"));
    }
    let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    if unsafe { GetTokenInformation(token, kind, buffer.as_mut_ptr().cast(), size, &mut size) } == 0
    {
        return Err(os_error("无法读取令牌"));
    }
    Ok(buffer)
}
pub(crate) fn token_identity(token: HANDLE) -> crate::Result<Identity> {
    let info = token_info(token, TokenUser)?;
    let user = unsafe { &*info.as_ptr().cast::<TOKEN_USER>() };
    let mut text = null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 {
        return Err(os_error("无法读取用户 SID"));
    }
    let memory = Local(text.cast());
    let mut length = 0;
    unsafe {
        while *text.add(length) != 0 {
            length += 1;
        }
    }
    let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    drop(memory);
    let info = token_info(token, TokenElevation)?;
    let elevated = unsafe { (*info.as_ptr().cast::<TOKEN_ELEVATION>()).TokenIsElevated != 0 };
    Ok(Identity { sid, elevated })
}

pub(crate) fn token_has_group(token: HANDLE, expected_sid: &str) -> crate::Result<bool> {
    let info = token_info(token, TokenGroups)?;
    let groups = unsafe { &*info.as_ptr().cast::<TOKEN_GROUPS>() };
    let entries = unsafe {
        std::slice::from_raw_parts(
            groups.Groups.as_ptr(),
            groups.GroupCount.try_into().map_err(|_| "令牌组数量无效")?,
        )
    };
    for entry in entries {
        let mut text = null_mut();
        if unsafe { ConvertSidToStringSidW(entry.Sid, &mut text) } == 0 {
            return Err(os_error("无法读取令牌组 SID"));
        }
        let memory = Local(text.cast());
        let mut length = 0;
        unsafe {
            while *text.add(length) != 0 {
                length += 1;
            }
        }
        let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
        drop(memory);
        if sid == expected_sid {
            return Ok(true);
        }
    }
    Ok(false)
}
pub(crate) fn token_elevation_type(token: HANDLE) -> crate::Result<TOKEN_ELEVATION_TYPE> {
    let info = token_info(token, TokenElevationType)?;
    Ok(unsafe { *info.as_ptr().cast::<TOKEN_ELEVATION_TYPE>() })
}

pub(crate) fn token_session_id(token: HANDLE) -> crate::Result<u32> {
    let info = token_info(token, TokenSessionId)?;
    Ok(unsafe { *info.as_ptr().cast::<u32>() })
}

pub(crate) fn token_linked_token(token: HANDLE) -> crate::Result<Handle> {
    let info = token_info(token, TokenLinkedToken)?;
    let linked = unsafe { (*info.as_ptr().cast::<TOKEN_LINKED_TOKEN>()).LinkedToken };
    if linked.is_null() {
        return Err("管理员关联的普通权限令牌不可用".into());
    }
    Ok(Handle(linked))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub sid: String,
    pub elevated: bool,
}
pub fn current_identity() -> crate::Result<Identity> {
    token_identity(token(unsafe { GetCurrentProcess() })?.0)
}

pub fn peer(pipe: &NamedPipeServer) -> crate::Result<Identity> {
    // 模拟身份只在此同步作用域查询；任何异步挂起之前必须恢复服务身份。
    if unsafe { ImpersonateNamedPipeClient(pipe.as_raw_handle()) } == 0 {
        return Err(os_error("无法验证管道调用方"));
    }
    struct Revert;
    impl Drop for Revert {
        fn drop(&mut self) {
            unsafe {
                RevertToSelf();
            }
        }
    }
    let _revert = Revert;
    let mut raw = null_mut();
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut raw) } == 0 {
        return Err(os_error("无法读取管道令牌"));
    }
    token_identity(Handle(raw).0)
}

pub fn security_descriptor(sddl: &str) -> crate::Result<Local> {
    let mut raw = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(sddl).as_ptr(),
            SDDL_REVISION_1,
            &mut raw,
            null_mut(),
        )
    } == 0
    {
        return Err(os_error("无法创建安全描述符"));
    }
    Ok(Local(raw))
}

pub fn listener(first: bool) -> crate::Result<NamedPipeServer> {
    let sid = current_identity()?.sid;
    // 数据、属性读写和同步权限不包含 FILE_CREATE_PIPE_INSTANCE，避免 GENERIC_WRITE 展开该权限。
    let sd = security_descriptor(&format!(
        "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{sid})(A;;0x12019b;;;AU)S:(ML;;NW;;;ME)"
    ))?;
    let mut sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .in_buffer_size(65536)
            .out_buffer_size(65536)
            .create_with_security_attributes_raw(PIPE, (&mut sa as *mut SECURITY_ATTRIBUTES).cast())
    }
    .map_err(|_| "无法创建受保护服务管道".into())
}

fn scm(access: u32) -> crate::Result<ScHandle> {
    let h = unsafe { OpenSCManagerW(null(), null(), access) };
    if h.is_null() {
        Err(os_error("无法访问服务管理器"))
    } else {
        Ok(ScHandle(h))
    }
}
fn open_service(access: u32) -> crate::Result<ScHandle> {
    let scm = scm(SC_MANAGER_CONNECT)?;
    let h = unsafe { OpenServiceW(scm.0, wide(SERVICE).as_ptr(), access) };
    if h.is_null() {
        Err("FsTTY 凭据服务尚未安装，请运行 Windows 安装程序".into())
    } else {
        Ok(ScHandle(h))
    }
}

pub(crate) fn service_pid() -> crate::Result<u32> {
    let service = open_service(SERVICE_QUERY_STATUS)?;
    let mut status: SERVICE_STATUS_PROCESS = unsafe { zeroed() };
    let mut needed = 0;
    if unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    } == 0
        || status.dwCurrentState != SERVICE_RUNNING
    {
        return Err("FsTTY 凭据服务未运行，请修复安装后重试".into());
    }
    Ok(status.dwProcessId)
}

/// 通过本机命名管道通信，不读取应用代理、系统代理或 HTTP_PROXY 等环境变量。
pub async fn connect() -> crate::Result<NamedPipeClient> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let service_pid = loop {
        match service_pid() {
            Ok(pid) => break pid,
            Err(error) if std::time::Instant::now() >= deadline => return Err(error),
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
        }
    };
    let mut pipe = None;
    for _ in 0..30 {
        match open_pipe() {
            Ok(p) => {
                pipe = Some(p);
                break;
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await
            }
            Err(error) => {
                return Err(format!(
                    "无法连接 FsTTY 凭据服务（Windows 错误 {}）",
                    error.raw_os_error().unwrap_or(0)
                ))
            }
        }
    }
    let pipe = pipe.ok_or("FsTTY 凭据服务繁忙")?;
    let mut pid = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0
        || pid == 0
        || pid != service_pid
    {
        return Err("管道服务身份不匹配，已拒绝传输凭据".into());
    }
    Ok(pipe)
}

fn open_pipe() -> std::io::Result<NamedPipeClient> {
    // GENERIC_WRITE 会隐含创建服务端实例的权限；客户端仅申请数据读写和同步。
    let raw = unsafe {
        CreateFileW(
            wide(PIPE).as_ptr(),
            0x12019b,
            0,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT,
            null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    unsafe { NamedPipeClient::from_raw_handle(raw) }
}

pub async fn request(request: &Request) -> crate::Result<Response> {
    let mut pipe = connect().await?;
    protocol::write(&mut pipe, request).await?;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        protocol::read(&mut pipe),
    )
    .await
    .map_err(|_| "服务请求超时，请修复凭据服务")?
    .map_err(|message| format!("{message}；请修复凭据服务，确认使用协议 v2"))?;
    match result {
        Response::Error { message } => Err(message),
        other => Ok(other),
    }
}

pub struct Dpapi;
impl Protector for Dpapi {
    fn seal(&self, bytes: &[u8]) -> crate::Result<Vec<u8>> {
        crypt(bytes, true).map(|v| v.to_vec())
    }
    fn open(&self, bytes: &[u8]) -> crate::Result<Zeroizing<Vec<u8>>> {
        crypt(bytes, false)
    }
}
fn crypt(bytes: &[u8], seal: bool) -> crate::Result<Zeroizing<Vec<u8>>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(|_| "凭据过大")?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output: CRYPT_INTEGER_BLOB = unsafe { zeroed() };
    let ok = unsafe {
        if seal {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_LOCAL_MACHINE | CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err("服务凭据加解密失败".into());
    }
    let memory = Local(output.pbData.cast());
    let raw = unsafe { std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize) };
    let result = Zeroizing::new(raw.to_vec());
    raw.zeroize();
    drop(memory);
    Ok(result)
}

pub(crate) fn known_folder(id: &windows_sys::core::GUID) -> crate::Result<PathBuf> {
    let mut path = null_mut();
    if unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut path) } < 0 {
        return Err("无法定位系统目录".into());
    }
    let mut n = 0;
    unsafe {
        while *path.add(n) != 0 {
            n += 1;
        }
    }
    let result = PathBuf::from(String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(path, n)
    }));
    unsafe {
        windows_sys::Win32::System::Com::CoTaskMemFree(path.cast());
    }
    Ok(result)
}
pub fn installed_exe() -> crate::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramFiles)?
        .join("FsTTY")
        .join("fstty-broker.exe"))
}
pub fn update_helper() -> crate::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramFiles)?
        .join("FsTTY")
        .join(format!(
            "fstty-update-helper-{}.exe",
            env!("CARGO_PKG_VERSION")
        )))
}
pub fn data_dir() -> crate::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramData)?.join("FsTTYBroker"))
}

pub fn protect_path(path: &std::path::Path, sid: &str) -> crate::Result<()> {
    let sd = security_descriptor(&format!(
        "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})"
    ))?;
    if unsafe {
        windows_sys::Win32::Security::SetFileSecurityW(
            wide(&path.to_string_lossy()).as_ptr(),
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            sd.0,
        )
    } == 0
    {
        return Err(os_error("无法保护服务数据目录"));
    }
    Ok(())
}

pub fn elevate(ticket: &str) -> crate::Result<()> {
    uuid::Uuid::parse_str(ticket).map_err(|_| "管理请求 ID 无效")?;
    launch_admin(&format!("--manage {ticket}"))
}

pub fn elevate_with_theme(ticket: &str, theme: crate::admin::Theme) -> crate::Result<()> {
    uuid::Uuid::parse_str(ticket).map_err(|_| "管理请求 ID 无效")?;
    launch_admin(&format!("--manage {ticket} --theme {}", theme.argument()))
}

pub fn elevate_update(ticket: &str) -> crate::Result<()> {
    // The Tauri desktop has no cooperative shutdown receiver.
    wait_admin(start_update(ticket)?, true)
}

/// Only a failure before ShellExecuteExW succeeds leaves ticket cleanup to the caller.
#[derive(Debug)]
pub enum UpdateLaunchError {
    NotStarted(String),
    Started(String),
}

fn start_update(ticket: &str) -> crate::Result<Handle> {
    uuid::Uuid::parse_str(ticket).map_err(|_| "管理请求 ID 无效")?;
    start_admin(update_helper()?, &format!("--update {ticket}"))
}

/// Success means the native desktop must exit, not that deployment has committed.
pub fn run_update_helper(ticket: &str) -> Result<(), UpdateLaunchError> {
    use crate::installation::handoff;
    use UpdateLaunchError::{NotStarted, Started};
    let exit = handoff::arm().map_err(NotStarted)?;
    let process = start_update(ticket).map_err(NotStarted)?;
    if handoff::wait(&exit, &process, 900_000).map_err(Started)? {
        return Ok(());
    }
    admin_result(process, true).map_err(Started)
}

pub fn repair() -> crate::Result<()> {
    launch_admin("--repair")
}

fn launch_admin(arguments: &str) -> crate::Result<()> {
    wait_admin(start_admin(installed_exe()?, arguments)?, false)
}

fn start_admin(exe: PathBuf, arguments: &str) -> crate::Result<Handle> {
    crate::paths::verify(exe.parent().ok_or("安装目录无效")?, "", false)?;
    crate::paths::verify(&exe, "", false)?;
    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let directory = wide(&exe.parent().ok_or("安装目录无效")?.to_string_lossy());
    let args = wide(arguments);
    let mut info: SHELLEXECUTEINFOW = unsafe { zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpDirectory = directory.as_ptr();
    info.lpParameters = args.as_ptr();
    info.nShow = 1;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return if unsafe { GetLastError() } == ERROR_CANCELLED {
            Err("已取消管理员授权".into())
        } else {
            Err("无法启动管理员授权窗口".into())
        };
    }
    Ok(Handle(info.hProcess))
}

fn wait_admin(process: Handle, update: bool) -> crate::Result<()> {
    let timeout = if update { 900_000 } else { 300_000 };
    if unsafe { WaitForSingleObject(process.0, timeout) } != WAIT_OBJECT_0 {
        return Err("安全管理操作超时".into());
    }
    admin_result(process, update)
}

fn admin_result(process: Handle, update: bool) -> crate::Result<()> {
    let mut code = 1;
    unsafe {
        GetExitCodeProcess(process.0, &mut code);
    }
    if code == 2 {
        return Err("应用更新已取消".into());
    }
    if code == 3 {
        return Err("更新调用进程已退出，请重新检查更新".into());
    }
    if code == 4 {
        return Err("更新调用者身份或会话不一致，请重新检查更新".into());
    }
    if code == 5 {
        return Err("更新包签名验证失败，请重新下载".into());
    }
    if code != 0 {
        return Err(if update {
            "更新安装程序未完成，请查看后台安装日志后重试".into()
        } else {
            "安全管理操作未完成".into()
        });
    }
    Ok(())
}

pub fn install() -> crate::Result<()> {
    if !current_identity()?.elevated {
        return Err("安装服务需要管理员权限".into());
    }
    let expected = installed_exe()?;
    crate::paths::verify(expected.parent().ok_or("安装目录无效")?, "", false)?;
    crate::paths::verify(&expected, "", false)?;
    if std::env::current_exe()
        .map_err(|_| "无法定位程序")?
        .canonicalize()
        .map_err(|_| "无法定位程序")?
        != expected
            .canonicalize()
            .map_err(|_| "请先安装到 Program Files\\FsTTY")?
    {
        return Err("服务只能从受保护的安装目录注册".into());
    }
    let manager = scm(SC_MANAGER_CREATE_SERVICE)?;
    let command = wide(&format!("\"{}\" --service", expected.display()));
    let name = wide(SERVICE);
    let account = wide(r"NT SERVICE\FsTTYBroker");
    let handle = unsafe {
        CreateServiceW(
            manager.0,
            name.as_ptr(),
            name.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            command.as_ptr(),
            null(),
            null_mut(),
            null(),
            account.as_ptr(),
            null(),
        )
    };
    let service = if handle.is_null() {
        open_service(SERVICE_ALL_ACCESS)?
    } else {
        ScHandle(handle)
    };
    if unsafe {
        ChangeServiceConfigW(
            service.0,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            command.as_ptr(),
            null(),
            null_mut(),
            null(),
            account.as_ptr(),
            null(),
            null(),
        )
    } == 0
    {
        return Err(os_error("无法配置服务"));
    }
    let mut sid_type = SERVICE_SID_INFO {
        dwServiceSidType: SERVICE_SID_TYPE_UNRESTRICTED,
    };
    if unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_SERVICE_SID_INFO,
            (&mut sid_type as *mut SERVICE_SID_INFO).cast(),
        )
    } == 0
    {
        return Err(os_error("无法配置服务身份"));
    }
    let sd = security_descriptor("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;LC;;;AU)")?;
    if unsafe { SetServiceObjectSecurity(service.0, DACL_SECURITY_INFORMATION, sd.0) } == 0 {
        return Err(os_error("无法保护服务配置"));
    }
    let sid = service_sid()?;
    let dir = data_dir()?;
    crate::paths::create_data_dir(&dir, &sid)?;
    if unsafe { StartServiceW(service.0, 0, null()) } == 0
        && unsafe { GetLastError() } != ERROR_SERVICE_ALREADY_RUNNING
    {
        return Err(os_error("无法启动服务"));
    }
    drop(service);
    for _ in 0..100 {
        if service_pid().is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err("凭据服务未能启动，请修复安装".into())
}

pub fn service_sid() -> crate::Result<String> {
    let account = wide(r"NT SERVICE\FsTTYBroker");
    let mut sid_size = 0;
    let mut domain_size = 0;
    let mut usage = 0;
    unsafe {
        LookupAccountNameW(
            null(),
            account.as_ptr(),
            null_mut(),
            &mut sid_size,
            null_mut(),
            &mut domain_size,
            &mut usage,
        );
    }
    let mut sid = vec![0u8; sid_size as usize];
    let mut domain = vec![0u16; domain_size as usize];
    if unsafe {
        LookupAccountNameW(
            null(),
            account.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut sid_size,
            domain.as_mut_ptr(),
            &mut domain_size,
            &mut usage,
        )
    } == 0
    {
        return Err(os_error("无法定位服务账号"));
    }
    let mut sid_text = null_mut();
    if unsafe { ConvertSidToStringSidW(sid.as_mut_ptr().cast(), &mut sid_text) } == 0 {
        return Err(os_error("无法转换服务 SID"));
    }
    let memory = Local(sid_text.cast());
    let mut n = 0;
    unsafe {
        while *sid_text.add(n) != 0 {
            n += 1;
        }
    }
    let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sid_text, n) });
    drop(memory);
    Ok(sid)
}

pub fn stop(remove: bool) -> crate::Result<()> {
    if !current_identity()?.elevated {
        return Err("管理服务需要管理员权限".into());
    }
    let service = match open_service(SERVICE_STOP | SERVICE_QUERY_STATUS | DELETE) {
        Ok(service) => service,
        Err(_) if unsafe { GetLastError() } == ERROR_SERVICE_DOES_NOT_EXIST => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut status: SERVICE_STATUS = unsafe { zeroed() };
    unsafe {
        ControlService(service.0, SERVICE_CONTROL_STOP, &mut status);
    }
    for _ in 0..100 {
        if unsafe { QueryServiceStatus(service.0, &mut status) } == 0
            || status.dwCurrentState == SERVICE_STOPPED
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if status.dwCurrentState != SERVICE_STOPPED {
        return Err("服务仍在停止，不能替换程序".into());
    }
    if remove && unsafe { DeleteService(service.0) } == 0 {
        return Err(os_error("无法卸载服务"));
    }
    Ok(())
}

pub fn protect_process() -> crate::Result<()> {
    let sid = current_identity()?.sid;
    let sd = security_descriptor(&format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{sid})"))?;
    if unsafe { SetKernelObjectSecurity(GetCurrentProcess(), DACL_SECURITY_INFORMATION, sd.0) } == 0
    {
        return Err(os_error("无法保护服务进程"));
    }
    Ok(())
}

pub fn prepare_upgrade() -> crate::Result<()> {
    prepare_upgrade_backup().map(|_| ())
}

pub(crate) fn prepare_upgrade_backup() -> crate::Result<bool> {
    if !current_identity()?.elevated {
        return Err("准备升级需要管理员权限".into());
    }
    let install_dir = installed_exe()?
        .parent()
        .ok_or("安装目录无效")?
        .to_path_buf();
    crate::paths::verify_tree(&install_dir, "", false)?;
    let dir = data_dir()?;
    if dir.try_exists().map_err(|_| "无法检查服务数据目录")? {
        crate::paths::verify_tree(&dir, &service_sid()?, true)?;
    }
    let was_running = service_pid().is_ok();
    stop(false)?;
    let result = (|| {
        let db = dir.join("credentials.v1.db");
        let exists = db.try_exists().map_err(|_| "无法检查服务数据库")?;
        if exists {
            // 服务停止后恢复未完成事务，再备份仅含密文的数据库。
            drop(crate::store::Store::open(&db, Box::new(Dpapi))?);
            let backup = dir.join("credentials.rollback.db");
            std::fs::copy(&db, &backup).map_err(|_| "无法备份服务数据库")?;
            std::fs::OpenOptions::new()
                .write(true)
                .open(backup)
                .and_then(|file| file.sync_all())
                .map_err(|_| "无法提交服务数据库备份")?;
        }
        Ok(exists)
    })();
    if result.is_err() && was_running {
        resume_upgrade().map_err(|error| format!("备份失败，且旧服务无法恢复：{error}"))?;
    }
    result
}

pub fn resume_upgrade() -> crate::Result<()> {
    if !current_identity()?.elevated {
        return Err("恢复服务需要管理员权限".into());
    }
    let exe = installed_exe()?;
    crate::paths::verify_tree(exe.parent().ok_or("安装目录无效")?, "", false)?;
    let service = open_service(SERVICE_START | SERVICE_QUERY_STATUS)?;
    if unsafe { StartServiceW(service.0, 0, null()) } == 0
        && unsafe { GetLastError() } != ERROR_SERVICE_ALREADY_RUNNING
    {
        return Err(os_error("无法恢复旧服务"));
    }
    for _ in 0..100 {
        if service_pid().is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err("旧服务未能恢复，请修复安装".into())
}

pub fn restore_upgrade() -> crate::Result<()> {
    stop(false)?;
    let dir = data_dir()?;
    crate::paths::verify_tree(&dir, &service_sid()?, true)?;
    if dir
        .join("credentials.rollback.db")
        .try_exists()
        .map_err(|_| "无法检查数据库备份")?
    {
        restore_database_files(&dir)?;
    }
    install()
}

pub(crate) fn restore_retained_database() -> crate::Result<()> {
    let dir = data_dir()?;
    crate::paths::verify_tree(&dir, &service_sid()?, true)?;
    restore_database_files(&dir)
}

pub(crate) fn restore_database_files(dir: &std::path::Path) -> crate::Result<()> {
    let backup = dir.join("credentials.rollback.db");
    let db = dir.join("credentials.v1.db");
    let journal = dir.join("credentials.v1.db-journal");
    if journal.try_exists().map_err(|_| "无法检查数据库日志")? {
        std::fs::remove_file(journal).map_err(|_| "无法恢复数据库日志")?;
    }
    std::fs::copy(backup, &db).map_err(|_| "无法恢复服务数据库")?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(db)
        .and_then(|file| file.sync_all())
        .map_err(|_| "无法提交恢复的服务数据库".into())
}
