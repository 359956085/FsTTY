use super::{
    files::{self, DirectoryLock},
    registry, Installation,
};
use crate::windows;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

mod recovery;
#[cfg(test)]
mod tests;

use recovery::{recover_locked, RecoveryProof};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    old: Option<Installation>,
    target: PathBuf,
    existing: [bool; 3],
    database: bool,
    registration: registry::Snapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proof: Option<RecoveryProof>,
}
const NAMES: [&str; 3] = ["fstty.exe", "fstty-broker.exe", "uninstall.exe"];

fn authority() -> crate::Result<(PathBuf, File)> {
    if !windows::current_identity()?.elevated {
        return Err("安装操作需要管理员权限".into());
    }
    let root = super::protected_directory()?;
    files::create_public_directory(&root)?;
    let state = super::state_directory()?;
    files::create_public_directory(&state)?;
    crate::paths::verify_tree(&state, "", false)?;
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(state.join("operation.lock"))
        .map_err(|_| "无法打开安装锁")?;
    lock.try_lock_exclusive()
        .map_err(|_| "已有安装或卸载操作正在进行")?;
    Ok((state, lock))
}
fn atomic_json(path: &Path, value: &impl Serialize) -> crate::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|_| "无法生成安装记录")?;
    atomic_replace(path, &bytes, "安装记录")
}

fn atomic_replace(path: &Path, bytes: &[u8], label: &str) -> crate::Result<()> {
    let temporary = path.with_extension(format!("{}.pending", uuid::Uuid::new_v4()));
    let mut file = File::create_new(&temporary).map_err(|_| format!("无法暂存{label}"))?;
    let written = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    // 只删除本次创建的临时文件。目标被占用时，保留原文件和其他事务的材料。
    let result = written
        .map_err(|_| format!("无法保存{label}"))
        .and_then(|_| {
            if unsafe {
                windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                    windows::wide(&temporary.to_string_lossy()).as_ptr(),
                    windows::wide(&path.to_string_lossy()).as_ptr(),
                    windows_sys::Win32::Storage::FileSystem::MOVEFILE_REPLACE_EXISTING
                        | windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH,
                )
            } == 0
            {
                return Err(format!(
                    "无法提交{label}，{}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(())
        });
    if let Err(error) = result {
        if let Err(cleanup) = fs::remove_file(&temporary) {
            if cleanup.kind() != std::io::ErrorKind::NotFound {
                return Err(format!(
                    "{error}，暂存文件清理失败 {} ({cleanup})",
                    temporary.display()
                ));
            }
        }
        return Err(error);
    }
    Ok(())
}

fn install_update_helper(bytes: &[u8]) -> crate::Result<()> {
    let target = windows::update_helper()?;
    atomic_replace(&target, bytes, "更新助手")?;
    crate::paths::verify(&target, "", false)
}
fn backup(state: &Path, index: usize, bytes: &[u8]) -> crate::Result<()> {
    let mut file =
        File::create(state.join(format!("rollback-{index}.bin"))).map_err(|_| "无法备份旧程序")?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| "无法提交旧程序备份".into())
}
fn remove_material(path: &Path) -> crate::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("恢复材料清理失败，请重试修复安装".into()),
    }
}
fn cleanup(state: &Path, committed: bool) -> crate::Result<()> {
    // 回滚完成后先解除重试标记。已提交的事务可保留标记，供下次继续清理。
    let journal = state.join("transaction.json");
    if !committed {
        remove_material(&journal)?;
    }
    for index in 0..NAMES.len() {
        remove_material(&state.join(format!("rollback-{index}.bin")))?;
    }
    if committed {
        remove_material(&journal)?;
    }
    Ok(())
}
fn health() -> crate::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "无法检查服务状态")?;
    runtime.block_on(async {
        for _ in 0..50 {
            if matches!(
                tokio::time::timeout(
                    std::time::Duration::from_secs(1),
                    windows::request(&crate::protocol::Request::Status)
                )
                .await,
                Ok(Ok(crate::protocol::Response::Ready { version }))
                    if version == crate::protocol::VERSION
            ) {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        Err("新服务未能通过协议健康检查".into())
    })
}
fn service_command(command: &str) -> crate::Result<()> {
    use std::os::windows::process::CommandExt;
    let exe = windows::installed_exe()?;
    crate::paths::verify(&exe, "", false)?;
    let status = std::process::Command::new(exe)
        .arg(command)
        .current_dir(super::protected_directory()?)
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .status()
        .map_err(|_| "无法启动受保护服务管理工具")?;
    if status.success() {
        Ok(())
    } else {
        Err("服务管理操作失败".into())
    }
}

fn finish_commit(state: &Path, launch: impl FnOnce() -> crate::Result<()>) -> crate::Result<()> {
    let cleaned = cleanup(state, true);
    launch().map_err(|error| format!("[committed_launch] 安装已提交，桌面启动失败：{error}"))?;
    cleaned.map_err(|error| format!("[committed_cleanup] 安装已提交，{error}"))
}

pub fn recover() -> crate::Result<()> {
    let (state, _lock) = authority()?;
    recover_locked(&state)
}

pub fn deploy(directory: &Path, caller: u32, update: bool) -> crate::Result<()> {
    let operation_id = super::operation_id(None);
    deploy_with_operation(directory, caller, update, &operation_id)
}

pub fn deploy_with_operation(
    directory: &Path,
    caller_pid: u32,
    update: bool,
    requested_operation_id: &str,
) -> crate::Result<()> {
    let operation_id = super::operation_id(Some(requested_operation_id));
    let started = std::time::Instant::now();
    let mut caller_mode = None;
    let mut session_id = None;
    let mut rollback = "not_required";
    let result = match super::caller_context(caller_pid) {
        Ok(caller) => {
            caller_mode = Some(caller.mode);
            session_id = Some(caller.session_id);
            deploy_inner(directory, caller, update, &mut rollback)
        }
        Err(error) => Err(error),
    };
    let (phase, result_name, code, detail) = match &result {
        Ok(()) => ("complete", "success", "ok", None),
        Err(error) => {
            let failure = super::classify_failure("--deploy-desktop", error);
            (failure.phase, "failure", failure.code, Some(error.as_str()))
        }
    };
    super::record(super::InstallerEvent {
        operation_id: &operation_id,
        install_mode: if update { "update" } else { "install" },
        phase,
        caller_mode,
        session_id,
        target: Some(directory),
        result: result_name,
        code,
        exit_code: Some(if result.is_ok() { 0 } else { 1 }),
        rollback: Some(rollback),
        detail,
        elapsed: started.elapsed(),
    });
    result
}

/// Check package metadata only. Deployment still requires protected staging and caller validation.
pub fn validate_desktop_payload(path: &Path) -> crate::Result<()> {
    let (product, version) = files::product(path)?;
    if product != "FsTTY" || !same_version(&version, env!("CARGO_PKG_VERSION")) {
        return Err("桌面与服务安装包版本不匹配".into());
    }
    Ok(())
}

fn deploy_inner(
    directory: &Path,
    caller: super::CallerContext,
    update: bool,
    rollback: &mut &'static str,
) -> crate::Result<()> {
    let (state, _lock) = authority()?;
    recover_locked(&state)?;
    let old = super::read()?;
    if update
        && old
            .as_ref()
            .is_none_or(|r| !files::same_path(&r.directory, directory))
    {
        return Err("在线更新必须使用已登记的有效安装目录".into());
    }
    let mut previous = super::candidates_for_context(&caller)?;
    if let Some(record) = &old {
        previous.extend(record.previous_directories.clone());
    }
    previous.retain(|p| !files::same_path(p, directory));
    previous.dedup_by(|a, b| files::same_path(a, b));
    let source = std::env::current_exe().map_err(|_| "无法定位安装工具")?;
    let staging = source.parent().ok_or("安装暂存目录无效")?;
    crate::paths::verify(staging.parent().ok_or("暂存目录无效")?, "", false)?;
    crate::paths::verify_tree(staging, "", false)?;
    if files::same_path(staging, &super::protected_directory()?) {
        return Err("必须从安装包的独立受保护暂存目录部署".into());
    }
    validate_desktop_payload(&staging.join("fstty.exe"))?;
    if let Some(old) = &old {
        if version_numbers(&old.version)? > version_numbers(env!("CARGO_PKG_VERSION"))? {
            return Err("已安装版本更新，拒绝降级".into());
        }
    }
    let payloads = NAMES
        .iter()
        .map(|name| fs::read(staging.join(name)).map_err(|_| "安装包文件不完整".to_owned()))
        .collect::<crate::Result<Vec<_>>>()?;
    if payloads
        .iter()
        .any(|data| data.len() < 2 || &data[..2] != b"MZ")
    {
        return Err("安装包程序格式无效".into());
    }
    let desktop = DirectoryLock::open(directory, true)?;
    if directory.join("fstty.exe").exists() {
        let (name, old_version) = files::product(&directory.join("fstty.exe"))?;
        if !name.eq_ignore_ascii_case("FsTTY") {
            return Err("存在其他产品的 fstty.exe，拒绝覆盖".into());
        }
        if version_numbers(&old_version)? > version_numbers(env!("CARGO_PKG_VERSION"))? {
            return Err("目标目录中的版本更新，拒绝降级".into());
        }
    }
    let mut close_paths = previous.clone();
    close_paths.push(directory.to_path_buf());
    let record = Installation {
        schema: 1,
        directory: directory.to_path_buf(),
        version: env!("CARGO_PKG_VERSION").into(),
        sha256: format!("{:x}", Sha256::digest(&payloads[0])),
        generation: uuid::Uuid::new_v4().to_string(),
        files: vec!["fstty.exe".into()],
        previous_directories: previous,
    };
    record.validate()?;
    let registration = registry::snapshot()?;
    if update {
        super::desktop_shutdown::close_update(&close_paths, &caller.process)?;
    } else {
        close_desktops(&close_paths, true)?;
    }
    let service = DirectoryLock::open(&super::protected_directory()?, false)?;
    // 原子替换和恢复都需要删除旧目录项。停服务前先锁定非服务程序，
    // 保持到替换开始，避免读共享占用导致写入和随后的还原一起失败。
    let mut application = desktop.file_for_delete("fstty.exe")?;
    let uninstaller = service.file_for_delete("uninstall.exe")?;
    if application.existed {
        let (name, _) = files::product(&directory.join("fstty.exe"))?;
        if !name.eq_ignore_ascii_case("FsTTY") {
            return Err("存在其他产品的 fstty.exe，拒绝覆盖".into());
        }
    }
    let was_running = windows::service_pid().is_ok();
    let database = windows::prepare_upgrade_backup()?;
    let result = (|| {
        let mut broker = service.file_for_delete("fstty-broker.exe")?;
        let mut uninstaller = uninstaller;
        let mut targets = [&mut application, &mut broker, &mut uninstaller];
        let existing = [targets[0].existed, targets[1].existed, targets[2].existed];
        let mut files = [String::new(), String::new(), String::new()];
        for (index, target) in targets.iter_mut().enumerate() {
            let bytes = target.bytes()?;
            backup(&state, index, &bytes)?;
            files[index] = format!("{:x}", Sha256::digest(&bytes));
        }
        let database_hash = database.then(recovery::database_digest).transpose()?;
        atomic_json(
            &state.join("transaction.json"),
            &Journal {
                old: old.clone(),
                target: directory.to_path_buf(),
                existing,
                database,
                registration,
                proof: Some(RecoveryProof {
                    next: record.clone(),
                    files,
                    database: database_hash,
                }),
            },
        )?;
        for (target, payload) in targets.iter_mut().zip(&payloads) {
            target.replace(payload)?;
        }
        drop(broker);
        drop(uninstaller);
        service_command("--install")?;
        health()?;
        install_update_helper(&payloads[1])?;
        registry::register(&record)?;
        atomic_json(&state.join("active.json"), &record)?;
        Ok(())
    })();
    drop(application);
    drop(desktop);
    if let Err(error) = result {
        if state.join("transaction.json").try_exists().map_err(|_| {
            *rollback = "failed";
            format!("{error}；无法检查恢复记录，请重新运行安装包")
        })? {
            if let Err(restore) = recover_locked(&state) {
                *rollback = "failed";
                return Err(format!(
                    "{error}；自动恢复失败：{restore}。恢复材料已保留，请重新运行安装包。"
                ));
            }
            *rollback = "succeeded";
        } else if was_running {
            if let Err(restore) = windows::resume_upgrade() {
                *rollback = "failed";
                return Err(format!("{error}；恢复原服务失败：{restore}"));
            }
            *rollback = "succeeded";
        }
        return Err(error);
    }
    // 清理失败不回滚已经通过验证并提交的安装。
    finish_commit(&state, || {
        if update {
            super::launch_with_token(&record, &caller.token)?;
        }
        Ok(())
    })
}

pub fn uninstall() -> crate::Result<()> {
    let (state, _lock) = authority()?;
    recover_locked(&state)?;
    let record = super::read()?.ok_or("没有有效安装记录，拒绝猜测卸载目标")?;
    close_desktops(std::slice::from_ref(&record.directory), true)?;
    let desktop = DirectoryLock::open(&record.directory, false)?;
    let mut app = desktop.file_for_delete("fstty.exe")?;
    windows::stop(true)?;
    app.delete()?;
    registry::unregister()?;
    fs::remove_file(state.join("active.json")).map_err(|_| "无法清理有效安装记录")?;
    Ok(())
}

fn version_numbers(version: &str) -> crate::Result<semver::Version> {
    crate::version::parse_product_version(version)
}
fn same_version(a: &str, b: &str) -> bool {
    matches!((version_numbers(a), version_numbers(b)), (Ok(a), Ok(b)) if a == b)
}

pub fn close_desktops(directories: &[PathBuf], confirm: bool) -> crate::Result<()> {
    super::desktop_shutdown::close(directories, confirm)
}
