use super::{
    cleanup, files, finish_commit, health, registry, service_command, windows, DirectoryLock,
    Installation, Journal, NAMES,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecoveryProof {
    pub next: Installation,
    pub files: [String; 3],
    pub database: Option<String>,
}

pub(super) trait Platform {
    fn active(&self) -> crate::Result<Option<Installation>>;
    fn service_directory(&self) -> crate::Result<PathBuf>;
    fn database_backup(&self) -> crate::Result<PathBuf>;
    fn stop(&self) -> crate::Result<()>;
    fn restore_retained_database(&self) -> crate::Result<()>;
    fn restore_service(&self, existing: bool, database: bool) -> crate::Result<()>;
    fn restore_registration(&self, snapshot: &registry::Snapshot) -> crate::Result<()>;
}

struct Windows;

impl Platform for Windows {
    fn active(&self) -> crate::Result<Option<Installation>> {
        super::super::read()
    }

    fn service_directory(&self) -> crate::Result<PathBuf> {
        super::super::protected_directory()
    }

    fn database_backup(&self) -> crate::Result<PathBuf> {
        let dir = windows::data_dir()?;
        let path = dir.join("credentials.rollback.db");
        let sid = windows::service_sid()?;
        crate::paths::verify(&dir, &sid, true)?;
        crate::paths::verify(&path, &sid, true)?;
        Ok(path)
    }

    fn stop(&self) -> crate::Result<()> {
        windows::stop(false)
    }

    fn restore_retained_database(&self) -> crate::Result<()> {
        windows::restore_retained_database()
    }

    fn restore_service(&self, existing: bool, database: bool) -> crate::Result<()> {
        if !existing {
            return windows::stop(true);
        }
        service_command(if database {
            "--restore-upgrade"
        } else {
            "--install"
        })?;
        health()
    }

    fn restore_registration(&self, snapshot: &registry::Snapshot) -> crate::Result<()> {
        registry::restore(snapshot)
    }
}

fn lock_database(path: &Path) -> crate::Result<(File, String)> {
    // 保持只读共享直到旧服务工具复制完毕，避免校验后文件被替换。
    let mut backup = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .map_err(|_| "无法打开服务数据库恢复材料")?;
    let mut hash = Sha256::new();
    if std::io::copy(&mut backup, &mut hash).map_err(|_| "无法读取服务数据库恢复材料")? == 0
    {
        return Err("服务数据库恢复材料为空".into());
    }
    Ok((backup, format!("{:x}", hash.finalize())))
}

pub(super) fn database_digest() -> crate::Result<String> {
    Ok(lock_database(&Windows.database_backup()?)?.1)
}

pub(super) fn recover_locked(state: &Path) -> crate::Result<()> {
    recover_with(state, &Windows)
}

pub(super) fn recover_with(state: &Path, platform: &impl Platform) -> crate::Result<()> {
    let bytes = match fs::read(state.join("transaction.json")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("无法读取恢复记录".into()),
    };
    let journal: Journal =
        serde_json::from_slice(&bytes).map_err(|_| "恢复记录损坏，请保留材料并修复安装")?;
    if let Some(old) = &journal.old {
        old.validate()?;
    }
    let active = platform.active()?;
    if let Some(proof) = &journal.proof {
        proof.next.validate()?;
        if !files::same_path(&proof.next.directory, &journal.target)
            || journal
                .old
                .as_ref()
                .is_some_and(|old| old.generation == proof.next.generation)
            || journal.database != proof.database.is_some()
        {
            return Err("恢复记录与安装目标不符".into());
        }
        // active.json 是最后一次原子提交。即使备份只剩一部分，也绝不能降级。
        if active.as_ref() == Some(&proof.next) {
            return finish_commit(state, || Ok(()));
        }
    }
    // 旧日志没有候选代次，只有仍处于旧状态时才有依据回滚。
    if active != journal.old {
        return Err("当前安装与恢复记录不符，已保留现场，请核对安装代次".into());
    }
    journal.registration.validate()?;
    let mut backups = Vec::with_capacity(NAMES.len());
    for (index, existing) in journal.existing.iter().enumerate() {
        if !existing {
            if journal
                .proof
                .as_ref()
                .is_some_and(|p| p.files[index] != format!("{:x}", Sha256::digest([])))
            {
                return Err("恢复记录与原文件状态不符".into());
            }
            backups.push(None);
            continue;
        }
        let mut data = Vec::new();
        File::open(state.join(format!("rollback-{index}.bin")))
            .and_then(|file| file.take(512 * 1024 * 1024 + 1).read_to_end(&mut data))
            .map_err(|_| "缺少旧程序恢复材料")?;
        if data.len() > 512 * 1024 * 1024
            || !data.starts_with(b"MZ")
            || journal
                .proof
                .as_ref()
                .is_some_and(|p| p.files[index] != format!("{:x}", Sha256::digest(&data)))
        {
            return Err(format!("{} 恢复材料校验失败", NAMES[index]));
        }
        backups.push(Some(data));
    }
    let _database = if journal.database {
        let (file, digest) = lock_database(&platform.database_backup()?)?;
        if journal
            .proof
            .as_ref()
            .is_some_and(|p| p.database.as_ref() != Some(&digest))
        {
            return Err("服务数据库恢复材料校验失败".into());
        }
        Some(file)
    } else {
        None
    };

    let desktop = DirectoryLock::open(&journal.target, false)?;
    let service = DirectoryLock::open(&platform.service_directory()?, false)?;
    platform.stop()?;
    let targets = NAMES
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let directory = if index == 0 { &desktop } else { &service };
            // 原子覆盖也需要删除旧目录项。预先检测只允许共享读取的占用。
            directory.file_for_delete(name)
        })
        .collect::<crate::Result<Vec<_>>>()?;
    for (mut target, backup) in targets.into_iter().zip(backups) {
        if let Some(bytes) = backup {
            target.replace(&bytes)?;
        } else {
            target.delete()?;
        }
    }
    // 普通卸载保留数据库，重装失败时可能没有旧 Broker 可以执行 --restore-upgrade。
    if journal.database && !journal.existing[1] {
        platform.restore_retained_database()?;
    }
    platform.restore_service(journal.existing[1], journal.database)?;
    platform.restore_registration(&journal.registration)?;
    // 提交前 active.json 始终是原记录，无需改写或删除。
    cleanup(state, false)
}
