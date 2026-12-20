use super::super::connection_paths::{
    checked_join_remote_path, normalize_remote_path, validate_remote_name,
};
use super::super::local_files::check_download_directory;
use super::remote_files::{map_sftp_read_error, RemoteReadKind};
use super::DownloadGuard;
use super::{
    open_sftp, ConnectionManager, MAX_REMOTE_PATH_BYTES, SFTP_TIMEOUT, TRANSFER_BUFFER_BYTES,
};
use crate::event_sink::EventSink as Channel;
use crate::models::{AppError, TransferEvent, TransferJobDirection};
use russh_sftp::{
    client::{error::Error as SftpError, SftpSession},
    protocol::{OpenFlags, StatusCode},
};
use std::{
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    fs::{File as LocalFile, OpenOptions as TokioOpenOptions},
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt},
    time,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(super) struct ActiveTransfer {
    pub(super) connection_id: String,
    direction: TransferJobDirection,
    pub(super) cancelled: CancellationToken,
}

/// A cancellation request can race the final rename. The worker that performed
/// the rename owns the outcome, independently of progress delivery.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TransferOutcome {
    Committed,
    Cancelled,
    CleanupRequired(PartialCleanup),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PartialCleanup {
    failure: Option<String>,
    path: PathBuf,
    system_error: String,
}

impl PartialCleanup {
    pub(crate) fn cancelled(&self) -> bool {
        self.failure.is_none()
    }

    pub(crate) fn message(&self, english: bool) -> String {
        let label = if english {
            "Could not remove the partial download"
        } else {
            "本地临时文件清理未确认"
        };
        let notice = format!("{label} {} ({})", self.path.display(), self.system_error);
        match &self.failure {
            Some(reason) => format!("{reason}\n{notice}"),
            None => notice,
        }
    }
}

/// Once the original has moved, a late cancellation must not suppress
/// recovery information or turn a committed upload into a failed one.
pub(crate) enum UploadOutcome {
    Committed { warning: Option<String> },
    RecoveryRequired(AppError),
    Cancelled,
}

#[derive(Clone)]
pub(crate) struct TransferReporter {
    send: Arc<dyn Fn(TransferEvent) + Send + Sync>,
    cancellation: CancellationToken,
}

impl TransferReporter {
    pub(crate) fn channel(channel: Channel<TransferEvent>) -> Self {
        Self::new(move |event| {
            let _ = channel.send(event);
        })
    }

    pub(crate) fn new(send: impl Fn(TransferEvent) + Send + Sync + 'static) -> Self {
        Self {
            send: Arc::new(send),
            cancellation: CancellationToken::new(),
        }
    }

    pub(crate) fn with_cancellation(mut self, cancellation: CancellationToken) -> Self {
        self.cancellation = cancellation;
        self
    }

    pub(crate) fn emit(&self, event: TransferEvent) {
        (self.send)(event);
    }
}

impl ConnectionManager {
    pub async fn upload_file_quiet(
        &self,
        connection_id: &str,
        local_path: &Path,
        remote_path: &str,
    ) -> Result<u64, AppError> {
        let remote_path = normalize_remote_path(remote_path)?;
        let entry = self.entry(connection_id).await?;
        let sftp = open_sftp(&entry).await?;
        if sftp.try_exists(remote_path.clone()).await.unwrap_or(false) {
            return Err(AppError::Conflict("远程文件已存在".to_owned()));
        }
        let mut source = LocalFile::open(local_path)
            .await
            .map_err(|_| AppError::Validation("无法打开本地文件".to_owned()))?;
        let mut target = sftp
            .create(remote_path)
            .await
            .map_err(|_| AppError::Sftp("无法创建远程文件".to_owned()))?;
        tokio::io::copy(&mut source, &mut target)
            .await
            .map_err(|_| AppError::Sftp("上传文件失败".to_owned()))
    }

    pub async fn download_file_quiet(
        &self,
        connection_id: &str,
        remote_path: &str,
        local_path: &Path,
    ) -> Result<u64, AppError> {
        let remote_path = normalize_remote_path(remote_path)?;
        if local_path.exists() {
            return Err(AppError::Conflict("本地文件已存在".to_owned()));
        }
        let entry = self.entry(connection_id).await?;
        let sftp = open_sftp(&entry).await?;
        let mut source = sftp.open(remote_path).await.map_err(|error| {
            map_sftp_read_error(
                error,
                RemoteReadKind::File,
                &entry.username,
                "无法打开远程文件",
            )
        })?;
        let mut target = create_local_file_exclusive(local_path).await?;
        tokio::io::copy(&mut source, &mut target)
            .await
            .map_err(|_| AppError::Sftp("下载文件失败".to_owned()))
    }

    pub(crate) async fn remote_file_info(
        &self,
        connection_id: &str,
        remote_path: &str,
    ) -> Result<(String, u64), AppError> {
        let remote_path = normalize_remote_path(remote_path)?;
        let entry = self.entry(connection_id).await?;
        let sftp = open_sftp(&entry).await?;
        let metadata = time::timeout(SFTP_TIMEOUT, sftp.symlink_metadata(remote_path.clone()))
            .await
            .map_err(|_| AppError::Sftp("读取远程文件信息超时".to_owned()))?
            .map_err(|error| {
                map_sftp_read_error(
                    error,
                    RemoteReadKind::File,
                    &entry.username,
                    "无法读取远程文件信息",
                )
            })?;
        if !metadata.file_type().is_file() {
            return Err(AppError::Validation("只能下载普通文件".to_owned()));
        }
        Ok((remote_path, metadata.len()))
    }

    pub(crate) async fn remote_directory_path(
        &self,
        connection_id: &str,
        remote_directory: &str,
    ) -> Result<String, AppError> {
        let remote_directory = normalize_remote_path(remote_directory)?;
        let entry = self.entry(connection_id).await?;
        let sftp = open_sftp(&entry).await?;
        let metadata = time::timeout(SFTP_TIMEOUT, sftp.metadata(remote_directory.clone()))
            .await
            .map_err(|_| AppError::Sftp("读取远程目录信息超时".to_owned()))?
            .map_err(|error| {
                map_sftp_read_error(
                    error,
                    RemoteReadKind::Directory,
                    &entry.username,
                    "无法读取远程目录信息",
                )
            })?;
        if !metadata.file_type().is_dir() {
            return Err(AppError::Validation("远程目标不是目录".to_owned()));
        }
        Ok(remote_directory)
    }

    pub(crate) async fn stream_remote_file<W>(
        &self,
        connection_id: &str,
        remote_path: &str,
        byte_range: (u64, u64),
        destination: &mut W,
        cancellation: &tokio_util::sync::CancellationToken,
        idle_timeout: Duration,
    ) -> Result<u64, AppError>
    where
        W: AsyncWrite + Unpin,
    {
        let (offset, length) = byte_range;
        let remote_path = normalize_remote_path(remote_path)?;
        let entry = self.entry(connection_id).await?;
        let sftp = open_sftp(&entry).await?;
        let mut source = time::timeout(SFTP_TIMEOUT, sftp.open(remote_path))
            .await
            .map_err(|_| AppError::Sftp("打开远程文件超时".to_owned()))?
            .map_err(|error| {
                map_sftp_read_error(
                    error,
                    RemoteReadKind::File,
                    &entry.username,
                    "无法打开远程文件",
                )
            })?;
        if offset > 0 {
            time::timeout(idle_timeout, source.seek(SeekFrom::Start(offset)))
                .await
                .map_err(|_| AppError::Sftp("定位远程文件超时".to_owned()))?
                .map_err(|_| AppError::Sftp("无法定位远程文件".to_owned()))?;
        }

        let mut buffer = vec![0_u8; TRANSFER_BUFFER_BYTES];
        let mut transferred = 0_u64;
        while transferred < length {
            let remaining = length - transferred;
            let read_limit = usize::try_from(remaining)
                .unwrap_or(usize::MAX)
                .min(buffer.len());
            let read = tokio::select! {
                _ = cancellation.cancelled() => {
                    return Err(AppError::Connection("文件传输已取消".to_owned()));
                }
                result = time::timeout(idle_timeout, source.read(&mut buffer[..read_limit])) => {
                    result
                        .map_err(|_| AppError::Sftp("下载远程文件超时".to_owned()))?
                        .map_err(|_| AppError::Sftp("读取远程文件失败".to_owned()))?
                }
            };
            if read == 0 {
                return Err(AppError::Sftp("远程文件在下载期间发生变化".to_owned()));
            }
            tokio::select! {
                _ = cancellation.cancelled() => {
                    return Err(AppError::Connection("文件传输已取消".to_owned()));
                }
                result = time::timeout(idle_timeout, destination.write_all(&buffer[..read])) => {
                    result
                        .map_err(|_| AppError::Connection("发送下载数据超时".to_owned()))?
                        .map_err(|_| AppError::Connection("下载客户端已断开".to_owned()))?;
                }
            }
            transferred += read as u64;
        }
        time::timeout(idle_timeout, destination.flush())
            .await
            .map_err(|_| AppError::Connection("刷新下载数据超时".to_owned()))?
            .map_err(|_| AppError::Connection("无法发送下载数据".to_owned()))?;
        Ok(transferred)
    }

    pub(crate) async fn upload_remote_stream_exclusive<R>(
        &self,
        connection_id: &str,
        remote_directory: &str,
        file_name: &str,
        source: &mut R,
        cancellation: &tokio_util::sync::CancellationToken,
        idle_timeout: Duration,
    ) -> Result<(String, u64), AppError>
    where
        R: AsyncRead + Unpin,
    {
        validate_remote_name(file_name)?;
        let remote_directory = normalize_remote_path(remote_directory)?;
        let target = checked_join_remote_path(&remote_directory, file_name)?;
        let entry = self.entry(connection_id).await?;
        let sftp = open_sftp(&entry).await?;
        let directory_metadata =
            time::timeout(SFTP_TIMEOUT, sftp.metadata(remote_directory.clone()))
                .await
                .map_err(|_| AppError::Sftp("读取远程目录信息超时".to_owned()))?
                .map_err(|error| {
                    map_sftp_read_error(
                        error,
                        RemoteReadKind::Directory,
                        &entry.username,
                        "无法读取远程目录信息",
                    )
                })?;
        if !directory_metadata.file_type().is_dir() {
            return Err(AppError::Validation("远程目标不是目录".to_owned()));
        }
        if time::timeout(SFTP_TIMEOUT, sftp.try_exists(target.clone()))
            .await
            .map_err(|_| AppError::Sftp("检查远程目标超时".to_owned()))?
            .map_err(|_| AppError::Sftp("无法检查远程目标".to_owned()))?
        {
            return Err(AppError::Conflict("远程文件已存在".to_owned()));
        }

        // 排他创建是标准 SFTP 下唯一可移植的“绝不覆盖”保证；代价是上传中目标可见。
        let destination = time::timeout(
            SFTP_TIMEOUT,
            sftp.open_with_flags(
                target.clone(),
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
            ),
        )
        .await
        .map_err(|_| AppError::Sftp("创建远程文件超时".to_owned()))?;
        let mut destination = match destination {
            Ok(destination) => destination,
            Err(_) => {
                if sftp.try_exists(target.clone()).await.unwrap_or(false) {
                    return Err(AppError::Conflict("远程文件已存在".to_owned()));
                }
                return Err(AppError::Sftp("无法创建远程文件".to_owned()));
            }
        };

        let transfer = async {
            let mut buffer = vec![0_u8; TRANSFER_BUFFER_BYTES];
            let mut transferred = 0_u64;
            loop {
                let read = tokio::select! {
                    _ = cancellation.cancelled() => {
                        return Err(AppError::Connection("文件传输已取消".to_owned()));
                    }
                    result = time::timeout(idle_timeout, source.read(&mut buffer)) => {
                        result
                            .map_err(|_| AppError::Connection("接收上传数据超时".to_owned()))?
                            .map_err(|_| AppError::Connection("上传客户端已断开".to_owned()))?
                    }
                };
                if read == 0 {
                    break;
                }
                tokio::select! {
                    _ = cancellation.cancelled() => {
                        return Err(AppError::Connection("文件传输已取消".to_owned()));
                    }
                    result = time::timeout(idle_timeout, destination.write_all(&buffer[..read])) => {
                        result
                            .map_err(|_| AppError::Sftp("写入远程文件超时".to_owned()))?
                            .map_err(|_| AppError::Sftp("上传文件失败".to_owned()))?;
                    }
                }
                transferred = transferred
                    .checked_add(read as u64)
                    .ok_or_else(|| AppError::Validation("上传文件过大".to_owned()))?;
            }
            time::timeout(idle_timeout, destination.shutdown())
                .await
                .map_err(|_| AppError::Sftp("提交远程文件超时".to_owned()))?
                .map_err(|_| AppError::Sftp("提交远程文件失败".to_owned()))?;
            Ok(transferred)
        }
        .await;

        match transfer {
            Ok(transferred) => Ok((target, transferred)),
            Err(error) => {
                let _ = time::timeout(SFTP_TIMEOUT, destination.shutdown()).await;
                drop(destination);
                let _ = time::timeout(SFTP_TIMEOUT, sftp.remove_file(target)).await;
                Err(error)
            }
        }
    }

    pub async fn upload_file(
        &self,
        connection_id: &str,
        transfer_id: &str,
        local_path: &str,
        remote_directory: &str,
        overwrite: bool,
        progress: Channel<TransferEvent>,
    ) -> Result<(), AppError> {
        match self
            .upload_file_reported(
                connection_id,
                transfer_id,
                local_path,
                remote_directory,
                overwrite,
                TransferReporter::channel(progress),
            )
            .await?
        {
            UploadOutcome::RecoveryRequired(error) => Err(error),
            UploadOutcome::Committed { .. } | UploadOutcome::Cancelled => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn upload_file_reported(
        &self,
        connection_id: &str,
        transfer_id: &str,
        local_path: &str,
        remote_directory: &str,
        overwrite: bool,
        progress: TransferReporter,
    ) -> Result<UploadOutcome, AppError> {
        let cancelled = self
            .begin_transfer(
                connection_id,
                transfer_id,
                progress.cancellation.clone(),
                TransferJobDirection::Upload,
            )
            .await?;
        let result = self
            .upload_file_inner(
                connection_id,
                transfer_id,
                local_path,
                remote_directory,
                overwrite,
                progress,
                cancelled,
            )
            .await;
        self.end_transfer(transfer_id).await;
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn upload_file_inner(
        &self,
        connection_id: &str,
        transfer_id: &str,
        local_path: &str,
        remote_directory: &str,
        overwrite: bool,
        progress: TransferReporter,
        cancelled: CancellationToken,
    ) -> Result<UploadOutcome, AppError> {
        let local_path = validate_upload_source(local_path).await?;
        let file_name = local_path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| AppError::Validation("本地文件名必须是有效 Unicode".to_owned()))?;
        validate_remote_name(file_name)?;
        let remote_directory = normalize_remote_path(remote_directory)?;
        let target = checked_join_remote_path(&remote_directory, file_name)?;
        let temp =
            checked_join_remote_path(&remote_directory, &format!(".fstty-{transfer_id}.part"))?;
        let backup =
            checked_join_remote_path(&remote_directory, &format!(".fstty-{transfer_id}.bak"))?;
        let metadata = tokio::fs::metadata(&local_path)
            .await
            .map_err(|_| AppError::Validation("无法读取本地文件".to_owned()))?;
        let total = metadata.len();
        let entry = self.entry(connection_id).await?;
        let sftp = open_sftp(&entry).await?;
        let replacing = check_upload_target(&sftp, &target, overwrite).await?;

        let mut source = LocalFile::open(&local_path)
            .await
            .map_err(|_| AppError::Validation("无法打开本地文件".to_owned()))?;
        let mut destination = sftp
            .open_with_flags(
                temp.clone(),
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
            )
            .await
            .map_err(|_| AppError::Sftp("无法创建远程临时文件".to_owned()))?;
        let mut buffer = vec![0_u8; TRANSFER_BUFFER_BYTES];
        let mut transferred = 0_u64;
        let mut last_progress = Instant::now() - Duration::from_millis(100);
        send_progress(&progress, transfer_id, transferred, total);

        while !cancelled.is_cancelled() {
            let read = match source.read(&mut buffer).await {
                Ok(read) => read,
                Err(_) => {
                    let _ = destination.shutdown().await;
                    let error = AppError::Internal("读取本地文件失败".into());
                    return Err(discard_upload(&sftp, &temp, error).await);
                }
            };
            if read == 0 {
                break;
            }
            if destination.write_all(&buffer[..read]).await.is_err() {
                let _ = destination.shutdown().await;
                let error = AppError::Sftp("上传文件失败".into());
                return Err(discard_upload(&sftp, &temp, error).await);
            }
            transferred += read as u64;
            if last_progress.elapsed() >= Duration::from_millis(100) {
                send_progress(&progress, transfer_id, transferred, total);
                last_progress = Instant::now();
            }
        }
        if destination.shutdown().await.is_err() && !cancelled.is_cancelled() {
            let error = AppError::Sftp("提交远程临时文件失败".into());
            return Err(discard_upload(&sftp, &temp, error).await);
        }
        // A file truncated by another process can yield clean EOF. Keep the
        // original target intact, even if overwrite was already confirmed.
        if transferred < total && !cancelled.is_cancelled() {
            send_progress(&progress, transfer_id, transferred, total);
            let message =
                format!("本地文件提前结束，仅上传 {transferred} / {total} 字节，未提交远程文件");
            return Err(discard_upload(&sftp, &temp, AppError::Sftp(message)).await);
        }
        // A long write can outlive the original target. Check again before
        // moving anything, and let cancellation win until the first rename.
        let checked = tokio::select! {
            biased;
            _ = cancelled.cancelled() => None,
            result = check_upload_target(&sftp, &target, replacing) => Some(result),
        };
        let Some(checked) = checked else {
            let _ = sftp.remove_file(temp).await;
            progress.emit(TransferEvent::Cancelled {
                transfer_id: transfer_id.to_owned(),
                transferred_bytes: transferred,
                total_bytes: total,
            });
            return Ok(UploadOutcome::Cancelled);
        };
        let outcome = match checked {
            Err(error) => return Err(discard_upload(&sftp, &temp, error).await),
            Ok(false) if replacing => {
                let error = AppError::Validation("远程原文件已消失，未提交上传".into());
                return Err(discard_upload(&sftp, &temp, error).await);
            }
            Ok(exists) => finalize_remote_file(&sftp, &temp, &target, &backup, exists).await?,
        };
        if matches!(outcome, UploadOutcome::Committed { .. }) {
            progress.emit(TransferEvent::Completed {
                transfer_id: transfer_id.to_owned(),
                transferred_bytes: transferred,
                total_bytes: total,
            });
        }
        Ok(outcome)
    }

    pub async fn download_file(
        &self,
        connection_id: &str,
        transfer_id: &str,
        remote_path: &str,
        local_path: &str,
        overwrite: bool,
        progress: Channel<TransferEvent>,
    ) -> Result<(), AppError> {
        match self
            .download_file_reported(
                connection_id,
                transfer_id,
                remote_path,
                1,
                local_path,
                &mut DownloadGuard::new(overwrite),
                TransferReporter::channel(progress),
            )
            .await?
        {
            TransferOutcome::CleanupRequired(notice) => {
                Err(AppError::Persistence(notice.message(false)))
            }
            _ => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn download_file_reported(
        &self,
        connection_id: &str,
        transfer_id: &str,
        remote_path: &str,
        parent_count: usize,
        local_path: &str,
        guard: &mut DownloadGuard,
        progress: TransferReporter,
    ) -> Result<TransferOutcome, AppError> {
        let cancelled = self
            .begin_transfer(
                connection_id,
                transfer_id,
                progress.cancellation.clone(),
                TransferJobDirection::Download,
            )
            .await?;
        let result = self
            .download_file_inner(
                connection_id,
                transfer_id,
                remote_path,
                parent_count,
                local_path,
                guard,
                progress,
                cancelled,
            )
            .await;
        self.end_transfer(transfer_id).await;
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_file_inner(
        &self,
        connection_id: &str,
        transfer_id: &str,
        remote_path: &str,
        parent_count: usize,
        local_path: &str,
        guard: &mut DownloadGuard,
        progress: TransferReporter,
        cancelled: CancellationToken,
    ) -> Result<TransferOutcome, AppError> {
        let remote_path = normalize_remote_path(remote_path)?;
        let local_path = validate_download_target(local_path).await?;
        guard.check(&local_path).await?;
        let parent = local_path
            .parent()
            .ok_or_else(|| AppError::Validation("本地保存目录无效".to_owned()))?;
        let temp = parent.join(format!(".fstty-{transfer_id}.part"));
        let entry = self.entry(connection_id).await?;
        let sftp = open_sftp(&entry).await?;
        // Check the selected tree from the top down on this same SFTP session.
        // Individually selected files still have a containing directory.
        let parents = remote_path
            .rmatch_indices('/')
            .take(parent_count)
            .map(|(i, _)| &remote_path[..i])
            .collect::<Vec<_>>();
        for directory in parents.into_iter().rev().filter(|p| !p.is_empty()) {
            let attrs = time::timeout(SFTP_TIMEOUT, sftp.symlink_metadata(directory))
                .await
                .map_err(|_| AppError::Sftp("远程目录检查超时".into()))?
                .map_err(|error| {
                    map_sftp_read_error(
                        error,
                        RemoteReadKind::Directory,
                        &entry.username,
                        "无法读取远程目录信息",
                    )
                })?;
            if !attrs.file_type().is_dir() {
                return Err(AppError::Validation("源目录已变化或是链接".into()));
            }
        }
        let metadata = sftp
            .symlink_metadata(remote_path.clone())
            .await
            .map_err(|error| {
                map_sftp_read_error(
                    error,
                    RemoteReadKind::File,
                    &entry.username,
                    "无法读取远程文件信息",
                )
            })?;
        if !metadata.file_type().is_file() {
            return Err(AppError::Validation("只能下载普通文件".to_owned()));
        }
        let total = metadata.len();
        let mut source = sftp.open(remote_path).await.map_err(|error| {
            map_sftp_read_error(
                error,
                RemoteReadKind::File,
                &entry.username,
                "无法打开远程文件",
            )
        })?;
        let mut options = TokioOpenOptions::new();
        options.create_new(true).write(true);
        // Keep readers working, but don't allow a second writer or a rename
        // to substitute unrelated bytes while the download is in progress.
        #[cfg(windows)]
        options.share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
        let mut destination = options
            .open(&temp)
            .await
            .map_err(|e| AppError::Persistence(format!("无法创建本地临时文件：{e}")))?;
        let received = receive_download(
            &mut source,
            &mut destination,
            &progress,
            transfer_id,
            total,
            &cancelled,
        )
        .await;
        // A cancelled Tokio write can still own a Windows handle. Wait for it
        // before attempting either removal or the final rename.
        drop(destination.into_std().await);
        let transferred = match received {
            Ok(bytes) => bytes,
            Err(error) => return discard_partial(&temp, Some(error)).await,
        };
        if cancelled.is_cancelled() {
            let result = discard_partial(&temp, None).await;
            progress.emit(TransferEvent::Cancelled {
                transfer_id: transfer_id.to_owned(),
                transferred_bytes: transferred,
                total_bytes: total,
            });
            return result;
        }
        // An omitted size (reported as zero) is not a limit on incoming bytes.
        if transferred < total {
            let error = AppError::Sftp(format!(
                "下载提前结束，仅收到 {transferred} / {total} 字节，未替换本地文件"
            ));
            return discard_partial(&temp, Some(error)).await;
        }
        if let Err(error) = guard.commit(&temp, &local_path).await {
            return discard_partial(&temp, Some(error)).await;
        }
        progress.emit(TransferEvent::Completed {
            transfer_id: transfer_id.to_owned(),
            transferred_bytes: transferred,
            total_bytes: total,
        });
        Ok(TransferOutcome::Committed)
    }

    pub async fn cancel_transfer(&self, transfer_id: &str) -> bool {
        let transfers = self.inner.transfers.lock().await;
        if let Some(transfer) = transfers.get(transfer_id) {
            transfer.cancelled.cancel();
            true
        } else {
            false
        }
    }

    async fn begin_transfer(
        &self,
        connection_id: &str,
        transfer_id: &str,
        cancelled: CancellationToken,
        direction: TransferJobDirection,
    ) -> Result<CancellationToken, AppError> {
        Uuid::parse_str(transfer_id)
            .map_err(|_| AppError::Validation("传输 ID 无效".to_owned()))?;
        self.entry(connection_id).await?;
        let mut transfers = self.inner.transfers.lock().await;
        if transfers.contains_key(transfer_id) {
            return Err(AppError::Conflict("传输 ID 已存在".to_owned()));
        }
        let connection_transfers = transfers
            .values()
            .filter(|transfer| transfer.connection_id == connection_id)
            .collect::<Vec<_>>();
        if connection_transfers
            .iter()
            .any(|transfer| transfer.direction == TransferJobDirection::Upload)
            || (direction == TransferJobDirection::Upload && !connection_transfers.is_empty())
            || connection_transfers.len() >= super::MAX_CONCURRENT_DOWNLOADS
        {
            return Err(AppError::Busy("当前会话已有文件传输".to_owned()));
        }
        // 与后台任务共用取消标记，取消发生在登记前也不会丢失。
        transfers.insert(
            transfer_id.to_owned(),
            ActiveTransfer {
                connection_id: connection_id.to_owned(),
                direction,
                cancelled: cancelled.clone(),
            },
        );
        Ok(cancelled)
    }

    async fn end_transfer(&self, transfer_id: &str) {
        self.inner.transfers.lock().await.remove(transfer_id);
    }

    pub(super) async fn cancel_connection_transfers(&self, connection_id: &str) {
        for transfer in self.inner.transfers.lock().await.values() {
            if transfer.connection_id == connection_id {
                transfer.cancelled.cancel();
            }
        }
    }
}

pub(super) async fn validate_upload_source(path: &str) -> Result<PathBuf, AppError> {
    let path = validate_local_path(path, "本地文件路径无效")?;
    let metadata = tokio::fs::symlink_metadata(&path)
        .await
        .map_err(|_| AppError::Validation("无法读取本地文件".to_owned()))?;
    if !metadata.is_file() {
        return Err(AppError::Validation("只能上传普通文件".to_owned()));
    }
    tokio::fs::canonicalize(path)
        .await
        .map_err(|_| AppError::Validation("无法规范化本地文件路径".to_owned()))
}

async fn create_local_file_exclusive(path: &Path) -> Result<LocalFile, AppError> {
    // Roots 校验与实际写入之间仍可能出现竞态；排他创建可拒绝期间出现的文件或符号链接。
    TokioOpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .await
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                AppError::Conflict("本地文件已存在".to_owned())
            } else {
                AppError::Validation("无法创建本地文件".to_owned())
            }
        })
}

async fn receive_download(
    source: &mut (impl AsyncRead + Unpin),
    destination: &mut LocalFile,
    progress: &TransferReporter,
    transfer_id: &str,
    total: u64,
    cancelled: &CancellationToken,
) -> Result<u64, AppError> {
    let mut buffer = vec![0_u8; TRANSFER_BUFFER_BYTES];
    let mut transferred = 0_u64;
    let mut last_progress = Instant::now();
    send_progress(progress, transfer_id, transferred, total);
    let result = async {
        loop {
            let read = tokio::select! {
                biased;
                _ = cancelled.cancelled() => break,
                result = source.read(&mut buffer) => result,
            }
            .map_err(|_| AppError::Sftp("下载文件失败".to_owned()))?;
            if read == 0 {
                break;
            }
            destination
                .write_all(&buffer[..read])
                .await
                .map_err(|_| AppError::Internal("写入本地文件失败".to_owned()))?;
            transferred += read as u64;
            if last_progress.elapsed() >= Duration::from_millis(100) {
                send_progress(progress, transfer_id, transferred, total);
                last_progress = Instant::now();
            }
        }
        Ok::<_, AppError>(())
    }
    .await;
    // Publish the tail even on read/write failure or early EOF.
    send_progress(progress, transfer_id, transferred, total);
    result?;
    if !cancelled.is_cancelled()
        && (destination.flush().await.is_err() || destination.sync_all().await.is_err())
    {
        return Err(AppError::Internal("同步本地临时文件失败".to_owned()));
    }
    Ok(transferred)
}

// Only called after create_new succeeded. A cleanup warning must survive
// cancellation, but a successfully discarded conflict can still be retried.
async fn discard_partial(
    temp: &Path,
    failure: Option<AppError>,
) -> Result<TransferOutcome, AppError> {
    if let Err(error) = tokio::fs::remove_file(temp).await {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Ok(TransferOutcome::CleanupRequired(PartialCleanup {
                failure: failure.map(|e| e.to_string()),
                path: temp.into(),
                system_error: error.to_string(),
            }));
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(TransferOutcome::Cancelled),
    }
}

async fn validate_download_target(path: &str) -> Result<PathBuf, AppError> {
    let requested = validate_local_path(path, "本地保存路径无效")?;
    let file_name = requested
        .file_name()
        .ok_or_else(|| AppError::Validation("本地保存文件名无效".to_owned()))?;
    let parent = requested
        .parent()
        .ok_or_else(|| AppError::Validation("本地保存目录无效".to_owned()))?;
    check_download_directory(parent).await?;
    let canonical_parent = tokio::fs::canonicalize(parent)
        .await
        .map_err(|_| AppError::Validation("本地保存目录不存在".to_owned()))?;
    let path = canonical_parent.join(file_name);
    if path.to_string_lossy().len() > MAX_REMOTE_PATH_BYTES {
        return Err(AppError::Validation("本地保存路径过长".to_owned()));
    }
    Ok(path)
}

fn validate_local_path(path: &str, message: &str) -> Result<PathBuf, AppError> {
    if path.is_empty()
        || path.len() > MAX_REMOTE_PATH_BYTES
        || path
            .chars()
            .any(|character| character == '\0' || character.is_control())
    {
        return Err(AppError::Validation(message.to_owned()));
    }
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(AppError::Validation(message.to_owned()));
    }
    Ok(path)
}

// Only an ordinary file can be offered for overwrite or moved to a backup.
async fn check_upload_target(
    sftp: &SftpSession,
    target: &str,
    overwrite: bool,
) -> Result<bool, AppError> {
    match time::timeout(SFTP_TIMEOUT, sftp.symlink_metadata(target))
        .await
        .map_err(|_| AppError::Sftp("检查远程目标超时".into()))?
    {
        Ok(meta) if !meta.file_type().is_file() => {
            Err(AppError::Validation("远程目标不是普通文件".into()))
        }
        Ok(_) if !overwrite => Err(AppError::Conflict("远程文件已存在".into())),
        Ok(_) => Ok(true),
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(false),
        Err(_) => Err(AppError::Sftp("无法检查远程目标".into())),
    }
}

async fn remove_remote_artifact(sftp: &SftpSession, path: &str) -> bool {
    match sftp.remove_file(path).await {
        Ok(_) => true,
        Err(SftpError::Status(status)) => status.status_code == StatusCode::NoSuchFile,
        Err(_) => false,
    }
}

async fn discard_upload(sftp: &SftpSession, temp: &str, error: AppError) -> AppError {
    if !remove_remote_artifact(sftp, temp).await {
        // Do not retry a conflict if the previous attempt may still be on disk.
        AppError::Sftp(format!("{error}，远程临时文件清理未确认"))
    } else {
        error
    }
}

async fn finalize_remote_file(
    sftp: &SftpSession,
    temp: &str,
    target: &str,
    backup: &str,
    replacing: bool,
) -> Result<UploadOutcome, AppError> {
    if replacing && sftp.rename(target, backup).await.is_err() {
        let error = AppError::Sftp(format!("无法备份远程原文件 {target}，请检查 {backup}"));
        return Err(discard_upload(sftp, temp, error).await);
    }
    if sftp.rename(temp, target).await.is_err() {
        if !replacing {
            return Err(
                discard_upload(sftp, temp, AppError::Sftp("无法提交远程文件".into())).await,
            );
        }
        // The rename reply may have been lost, or another writer may have
        // occupied the name. Only restore into a confirmed vacant destination.
        let vacant = matches!(
            sftp.symlink_metadata(target).await,
            Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile
        );
        if vacant && sftp.rename(backup, target).await.is_ok() {
            let error = AppError::Sftp("无法提交远程文件，原文件已恢复".into());
            return Err(discard_upload(sftp, temp, error).await);
        }
        let error = AppError::Sftp(format!(
            "远程文件 {target} 提交失败，原文件恢复未确认，请检查备份 {backup}"
        ));
        return Ok(UploadOutcome::RecoveryRequired(
            discard_upload(sftp, temp, error).await,
        ));
    }

    let warning = if replacing && !remove_remote_artifact(sftp, backup).await {
        Some(format!(
            "远程文件 {target} 已上传，原文件备份清理未确认，请检查 {backup}"
        ))
    } else {
        None
    };
    Ok(UploadOutcome::Committed { warning })
}

pub(super) fn send_progress(
    progress: &TransferReporter,
    transfer_id: &str,
    transferred_bytes: u64,
    total_bytes: u64,
) {
    progress.emit(TransferEvent::Progress {
        transfer_id: transfer_id.to_owned(),
        transferred_bytes,
        total_bytes,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[tokio::test]
    async fn 排他创建不覆盖已存在的本地文件() {
        let directory = std::env::temp_dir().join(format!("fstty-exclusive-{}", Uuid::new_v4()));
        tokio::fs::create_dir_all(&directory)
            .await
            .expect("无法创建测试目录");
        let path = directory.join("target.txt");
        tokio::fs::write(&path, b"original")
            .await
            .expect("无法创建原文件");

        let error = create_local_file_exclusive(&path)
            .await
            .expect_err("已存在目标不应被覆盖");
        assert_eq!(error.to_string(), "本地文件已存在");
        assert_eq!(
            tokio::fs::read(&path).await.expect("无法读取原文件"),
            b"original"
        );

        let _ = tokio::fs::remove_dir_all(directory).await;
    }
}
