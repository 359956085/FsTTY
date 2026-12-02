use super::*;
use crate::models::{
    PermissionPatch, StartTransferJobRequest, TransferConflictDecision, TransferJobState,
    TransferJobSummary,
};
use crate::services::TransferJobService;
use russh::{server, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode,
};
use std::collections::{BTreeMap, HashMap};
#[derive(Clone)]
struct Node {
    mode: u32,
    bytes: Vec<u8>,
}
#[derive(Default)]
struct MemoryFs {
    entries: BTreeMap<String, Node>,
    changes: Vec<String>,
    permission_delay_ms: u64,
    directory_opens: usize,
    directory_closes: usize,
    directory_gate: Option<(
        tokio_util::sync::CancellationToken,
        tokio_util::sync::CancellationToken,
    )>,
    read_gate: Option<(
        tokio_util::sync::CancellationToken,
        tokio_util::sync::CancellationToken,
    )>,
    write_gate: Option<(
        tokio_util::sync::CancellationToken,
        tokio_util::sync::CancellationToken,
    )>,
}
type SharedFs = Arc<StdMutex<MemoryFs>>;
struct FixtureServer {
    channels: Vec<russh::Channel<server::Msg>>,
    fs: SharedFs,
}
impl server::Handler for FixtureServer {
    type Error = russh::Error;
    async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }
    async fn channel_open_session(
        &mut self,
        channel: russh::Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.channels.push(channel);
        reply.accept().await;
        Ok(())
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if name != "sftp" {
            return session.channel_failure(id);
        }
        let index = self.channels.iter().position(|c| c.id() == id).unwrap();
        let channel = self.channels.remove(index);
        session.channel_success(id)?;
        tokio::spawn(russh_sftp::server::run(
            channel.into_stream(),
            FixtureSftp {
                fs: self.fs.clone(),
                read_dirs: HashMap::new(),
            },
        ));
        Ok(())
    }
}
struct FixtureSftp {
    fs: SharedFs,
    read_dirs: HashMap<String, usize>,
}
fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}
fn attributes(node: &Node) -> FileAttributes {
    let mut a = FileAttributes::empty();
    a.permissions = Some(node.mode);
    a.size = Some(node.bytes.len() as u64);
    a.uid = Some(1000);
    a.gid = Some(1000);
    a
}
impl russh_sftp::server::Handler for FixtureSftp {
    type Error = StatusCode;
    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }
    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let fs = self.fs.lock().unwrap();
        let node = fs.entries.get(&path).ok_or(StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: attributes(node),
        })
    }
    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        self.lstat(id, path).await
    }
    async fn fstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        self.lstat(id, path).await
    }
    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mut fs = self.fs.lock().unwrap();
        if flags.contains(OpenFlags::CREATE) {
            if fs.entries.contains_key(&path) && flags.contains(OpenFlags::EXCLUDE) {
                return Err(StatusCode::Failure);
            }
            fs.entries.entry(path.clone()).or_insert(Node {
                mode: 0o100644,
                bytes: vec![],
            });
        }
        let node = fs.entries.get_mut(&path).ok_or(StatusCode::NoSuchFile)?;
        if flags.contains(OpenFlags::TRUNCATE) {
            node.bytes.clear();
        }
        Ok(Handle { id, handle: path })
    }
    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let gate = self.fs.lock().unwrap().read_gate.clone();
        if let Some((started, release)) = gate {
            started.cancel();
            release.cancelled().await;
        }
        let fs = self.fs.lock().unwrap();
        let bytes = &fs.entries.get(&handle).ok_or(StatusCode::NoSuchFile)?.bytes;
        let start = offset as usize;
        if start >= bytes.len() {
            return Err(StatusCode::Eof);
        }
        Ok(Data {
            id,
            data: bytes[start..(start + len as usize).min(bytes.len())].to_vec(),
        })
    }
    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let gate = self.fs.lock().unwrap().write_gate.clone();
        if let Some((started, release)) = gate {
            started.cancel();
            release.cancelled().await;
        }
        let mut fs = self.fs.lock().unwrap();
        let bytes = &mut fs
            .entries
            .get_mut(&handle)
            .ok_or(StatusCode::NoSuchFile)?
            .bytes;
        let start = offset as usize;
        bytes.resize(bytes.len().max(start + data.len()), 0);
        bytes[start..start + data.len()].copy_from_slice(&data);
        Ok(ok(id))
    }
    async fn close(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        let mut fs = self.fs.lock().unwrap();
        if fs
            .entries
            .get(&path)
            .is_some_and(|n| n.mode & 0o170000 == 0o040000)
        {
            fs.directory_closes += 1;
        }
        Ok(ok(id))
    }
    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        let mut fs = self.fs.lock().unwrap();
        let node = fs.entries.get(&path).ok_or(StatusCode::NoSuchFile)?;
        if node.mode & 0o170000 != 0o040000 {
            return Err(StatusCode::Failure);
        }
        fs.directory_opens += 1;
        drop(fs);
        self.read_dirs.remove(&path);
        Ok(Handle { id, handle: path })
    }
    async fn readdir(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let gate = self.fs.lock().unwrap().directory_gate.clone();
        if let Some((started, release)) = gate {
            started.cancel();
            release.cancelled().await;
        }
        let offset = self.read_dirs.entry(path.clone()).or_default();
        let fs = self.fs.lock().unwrap();
        let prefix = path.trim_end_matches('/').to_owned() + "/";
        let files = fs
            .entries
            .iter()
            .filter_map(|(p, n)| {
                let name = p.strip_prefix(&prefix)?;
                (!name.is_empty() && !name.contains('/')).then(|| File::new(name, attributes(n)))
            })
            .skip(*offset)
            .take(128)
            .collect::<Vec<_>>();
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        *offset += files.len();
        Ok(Name { id, files })
    }
    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let mut fs = self.fs.lock().unwrap();
        if fs.entries.contains_key(&path) {
            return Err(StatusCode::Failure);
        }
        fs.entries.insert(
            path,
            Node {
                mode: 0o040755,
                bytes: vec![],
            },
        );
        Ok(ok(id))
    }
    async fn remove(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        self.fs
            .lock()
            .unwrap()
            .entries
            .remove(&path)
            .ok_or(StatusCode::NoSuchFile)?;
        Ok(ok(id))
    }
    async fn rename(&mut self, id: u32, old: String, new: String) -> Result<Status, Self::Error> {
        let mut fs = self.fs.lock().unwrap();
        if fs.entries.contains_key(&new) {
            return Err(StatusCode::Failure);
        }
        let node = fs.entries.remove(&old).ok_or(StatusCode::NoSuchFile)?;
        fs.entries.insert(new, node);
        Ok(ok(id))
    }
    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attr: FileAttributes,
    ) -> Result<Status, Self::Error> {
        // SETSTAT must never accidentally truncate a file or reset ownership/times.
        assert!(
            attr.size.is_none()
                && attr.uid.is_none()
                && attr.gid.is_none()
                && attr.atime.is_none()
                && attr.mtime.is_none()
        );
        if path.ends_with("denied") {
            return Err(StatusCode::PermissionDenied);
        }
        let delay = self.fs.lock().unwrap().permission_delay_ms;
        if delay > 0 {
            time::sleep(Duration::from_millis(delay)).await;
        }
        let mut fs = self.fs.lock().unwrap();
        let node = fs.entries.get_mut(&path).ok_or(StatusCode::NoSuchFile)?;
        node.mode = (node.mode & !0o7777) | (attr.permissions.unwrap() & 0o7777);
        fs.changes.push(path);
        Ok(ok(id))
    }
}
struct Fixture {
    manager: ConnectionManager,
    connection: String,
    service: TransferJobService,
    fs: SharedFs,
    directory: PathBuf,
    server: tokio::task::JoinHandle<()>,
}
impl Fixture {
    async fn new() -> Self {
        let directory = std::env::temp_dir().join(format!("fm-{}", Uuid::new_v4()));
        tokio::fs::create_dir_all(&directory).await.unwrap();
        let fs = Arc::new(StdMutex::new(MemoryFs::default()));
        for (path, mode, bytes) in [
            ("/", 0o040755, b"".as_slice()),
            ("/tree", 0o042755, b""),
            ("/tree/empty", 0o040755, b""),
            ("/tree/one.txt", 0o100644, b"one\0\xff"),
            ("/tree/.hidden", 0o100600, b"hidden"),
            ("/tree/link", 0o120777, b"/outside"),
            ("/out", 0o040755, b""),
        ] {
            fs.lock().unwrap().entries.insert(
                path.into(),
                Node {
                    mode,
                    bytes: bytes.to_vec(),
                },
            );
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let config = fstty_broker::proxy::server_config().unwrap();
        let known = directory.join("known_hosts");
        learn_known_hosts_path(
            "127.0.0.1",
            address.port(),
            config.keys[0].public_key(),
            &known,
        )
        .unwrap();
        let handler = FixtureServer {
            channels: vec![],
            fs: fs.clone(),
        };
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let run = server::run_stream(config, socket, handler).await.unwrap();
            let _ = run.await;
        });
        let mut handle = client::connect(
            Arc::new(client::Config::default()),
            address,
            SshClient {
                broker_transport: false,
                host: "127.0.0.1".into(),
                port: address.port(),
                known_hosts_path: known,
                known_hosts_lock: Arc::new(StdMutex::new(())),
                observation: Arc::new(StdMutex::new(None)),
            },
        )
        .await
        .unwrap();
        assert!(handle.authenticate_none("fixture").await.unwrap().success());
        let manager = ConnectionManager::new(&directory);
        let connection = Uuid::new_v4().to_string();
        let mut entry = ConnectionEntry {
            close: Default::default(),
            terminal_stop: None,
            terminal_done: None,
            session_id: Uuid::new_v4().to_string(),
            username: "fixture".into(),
            handle: Arc::new(Mutex::new(handle)),
            terminal_tx: None,
            terminal_bridge: None,
            device_metrics: None,
            browser_sftp: None,
        };
        entry.browser_sftp = Some(Arc::new(open_sftp(&entry).await.unwrap()));
        manager
            .inner
            .registry
            .write()
            .await
            .connections
            .insert(connection.clone(), Arc::new(entry));
        Self {
            service: manager.transfer_jobs().clone(),
            manager,
            connection,
            fs,
            directory,
            server,
        }
    }
    async fn complete(&self, id: &str, decision: TransferConflictDecision) -> TransferJobSummary {
        time::timeout(Duration::from_secs(15), async {
            loop {
                let job = self
                    .service
                    .summaries()
                    .await
                    .into_iter()
                    .find(|j| j.job_id == id)
                    .unwrap();
                if job.state.is_terminal() {
                    return job;
                }
                if job.state == TransferJobState::WaitingForConflict {
                    let _ = self.service.resolve_conflict(id, decision).await;
                }
                time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }
    async fn close(self) {
        self.manager.disconnect(&self.connection).await.unwrap();
        self.server.abort();
        let path = tokio::fs::canonicalize(&self.directory).await.unwrap();
        let root = tokio::fs::canonicalize(std::env::temp_dir()).await.unwrap();
        assert_eq!(path.parent(), Some(root.as_path()));
        tokio::fs::remove_dir_all(path).await.unwrap();
    }
}
#[tokio::test]
async fn native_browser_clear_or_drop_closes_started_directory_without_running_queued_reads() {
    use fstty_core::remote_browser::{Controller, Target};
    for drop_owner in [false, true] {
        let f = Fixture::new().await;
        let started = tokio_util::sync::CancellationToken::new();
        let release = tokio_util::sync::CancellationToken::new();
        f.fs.lock().unwrap().directory_gate = Some((started.clone(), release.clone()));
        let mut services =
            crate::services::RuntimeServices::new(f.directory.join("native-browser"));
        services.connection_manager = f.manager.clone();
        let host = Arc::new(crate::native::NativeHost::from_services(services));
        let browser = Controller::new(host.clone(), tokio::runtime::Handle::current());
        let target = Target {
            tab: Uuid::new_v4(),
            generation: 1,
            connection: f.connection.clone(),
        };
        browser.bind(target.clone(), "/tree".into());
        time::timeout(Duration::from_secs(5), started.cancelled())
            .await
            .unwrap();
        assert_eq!(f.fs.lock().unwrap().directory_opens, 1);
        for _ in 0..64 {
            browser.navigate(&target, "/out".into());
        }
        if drop_owner {
            drop(browser);
        } else {
            browser.clear();
            assert!(browser.status().target.is_none());
            drop(browser);
        }
        release.cancel();
        time::timeout(Duration::from_secs(5), async {
            loop {
                if f.fs.lock().unwrap().directory_closes == 1 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        // The connection remains usable; the first directory was closed before disconnect.
        let directory = host
            .read_remote_directory(&f.connection, "/out")
            .await
            .unwrap();
        assert_eq!(directory.path, "/out");
        assert!(directory.entries.is_empty());
        assert_eq!(f.fs.lock().unwrap().directory_opens, 2);
        assert_eq!(f.fs.lock().unwrap().directory_closes, 2);
        assert!(f.fs.lock().unwrap().changes.is_empty());
        drop(host);
        f.close().await;
    }
}

#[tokio::test]
async fn native_browser_lists_existing_sftp_read_only_and_rejects_invalid_targets() {
    use fstty_core::remote_browser::{Controller, Target};
    let f = Fixture::new().await;
    let mut services = crate::services::RuntimeServices::new(f.directory.join("native-browser"));
    services.connection_manager = f.manager.clone();
    let host = Arc::new(crate::native::NativeHost::from_services(services));
    let before =
        f.fs.lock()
            .unwrap()
            .entries
            .iter()
            .map(|(p, n)| (p.clone(), n.mode, n.bytes.clone()))
            .collect::<Vec<_>>();
    let target = Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };
    let browser = Controller::new(host.clone(), tokio::runtime::Handle::current());
    browser.bind(target.clone(), "/tree/./empty/..".into());
    time::timeout(Duration::from_secs(5), async {
        while browser.status().busy() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let status = browser.status();
    assert!(status.error.is_none());
    let directory = status.directory.unwrap();
    assert_eq!(directory.path, "/tree");
    assert_eq!(
        directory
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["empty", ".hidden", "one.txt", "link"]
    );
    assert_eq!(directory.entries[0].kind, crate::models::FileKind::Folder);
    assert_eq!(directory.entries[3].kind, crate::models::FileKind::Symlink);
    assert_eq!(directory.entries[2].size, Some(5));
    assert!(matches!(
        host.read_remote_directory(&f.connection, "relative").await,
        Err(AppError::Validation(_))
    ));
    assert!(host
        .read_remote_directory(&f.connection, "/tree/link")
        .await
        .is_err());
    assert!(host
        .read_remote_directory(&f.connection, "/tree/one.txt")
        .await
        .is_err());
    assert!(host
        .read_remote_directory(&f.connection, "/missing")
        .await
        .is_err());
    assert!(host
        .read_remote_directory("not-the-open-connection", "/tree")
        .await
        .is_err());
    let after =
        f.fs.lock()
            .unwrap()
            .entries
            .iter()
            .map(|(p, n)| (p.clone(), n.mode, n.bytes.clone()))
            .collect::<Vec<_>>();
    assert_eq!(before, after);
    assert!(f.fs.lock().unwrap().changes.is_empty());
    f.manager.disconnect(&f.connection).await.unwrap();
    assert!(host
        .read_remote_directory(&f.connection, "/tree")
        .await
        .is_err());
    browser.clear();
    drop(browser);
    drop(host);
    f.close().await;
}

#[tokio::test]
async fn sftp_directory_download_keeps_empty_hidden_and_binary_and_skips_links() {
    let f = Fixture::new().await;
    let job = f
        .service
        .start(
            f.manager.clone(),
            StartTransferJobRequest::DownloadBatch {
                runtime_id: Uuid::new_v4().to_string(),
                connection_id: f.connection.clone(),
                remote_paths: vec!["/tree".into(), "/tree/one.txt".into()],
                local_directory: f.directory.to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    let result = f
        .complete(&job.job_id, TransferConflictDecision::Skip)
        .await;
    assert_eq!(result.state, TransferJobState::Completed);
    assert_eq!(
        (result.downloaded, result.skipped, result.failed),
        (2, 1, 0)
    );
    assert!(f.directory.join("tree/empty").is_dir());
    assert_eq!(
        tokio::fs::read(f.directory.join("tree/one.txt"))
            .await
            .unwrap(),
        b"one\0\xff"
    );
    assert!(!f.directory.join("tree/link").exists());
    f.close().await;
}
#[tokio::test]
async fn sftp_recursive_permission_patches_preserve_special_bits_and_finish_parents_last() {
    let f = Fixture::new().await;
    f.fs.lock().unwrap().entries.insert(
        "/tree/denied".into(),
        Node {
            mode: 0o100644,
            bytes: vec![],
        },
    );
    let job = f
        .service
        .start(
            f.manager.clone(),
            StartTransferJobRequest::Permissions {
                runtime_id: Uuid::new_v4().to_string(),
                connection_id: f.connection.clone(),
                paths: vec!["/tree".into()],
                recursive: true,
                file_patch: PermissionPatch {
                    mask: 0o777,
                    value: 0o640,
                },
                directory_patch: PermissionPatch {
                    mask: 0o777,
                    value: 0o750,
                },
            },
        )
        .await
        .unwrap();
    let result = f
        .complete(&job.job_id, TransferConflictDecision::Skip)
        .await;
    assert_eq!(result.state, TransferJobState::Completed);
    assert_eq!(result.failed, 1);
    assert_eq!(result.details.changed_permissions, 4);
    {
        let fs = f.fs.lock().unwrap();
        assert_eq!(fs.entries["/tree"].mode, 0o042750);
        assert_eq!(fs.entries["/tree/one.txt"].mode, 0o100640);
        assert_eq!(fs.entries["/tree/link"].mode, 0o120777);
        assert_eq!(fs.changes.last().unwrap(), "/tree");
        assert_eq!(fs.entries["/tree/one.txt"].bytes, b"one\0\xff");
    }
    f.close().await;
}
#[tokio::test]
async fn sftp_folder_upload_merges_and_keeps_existing_content_then_handles_file_conflicts() {
    let f = Fixture::new().await;
    let source = f.directory.join("upload");
    tokio::fs::create_dir_all(source.join("empty"))
        .await
        .unwrap();
    tokio::fs::write(source.join("中文.bin"), b"binary\0\xff")
        .await
        .unwrap();
    {
        let mut fs = f.fs.lock().unwrap();
        fs.entries.insert(
            "/out/upload".into(),
            Node {
                mode: 0o040755,
                bytes: vec![],
            },
        );
        fs.entries.insert(
            "/out/upload/keep".into(),
            Node {
                mode: 0o100644,
                bytes: b"keep".to_vec(),
            },
        );
    }
    for decision in [
        TransferConflictDecision::Skip,
        TransferConflictDecision::Skip,
        TransferConflictDecision::Overwrite,
    ] {
        let job = f
            .service
            .start(
                f.manager.clone(),
                StartTransferJobRequest::UploadBatch {
                    runtime_id: Uuid::new_v4().to_string(),
                    connection_id: f.connection.clone(),
                    local_paths: vec![
                        source.to_string_lossy().into_owned(),
                        source.join("中文.bin").to_string_lossy().into_owned(),
                    ],
                    remote_directory: "/out".into(),
                },
            )
            .await
            .unwrap();
        let result = f.complete(&job.job_id, decision).await;
        assert_eq!(result.state, TransferJobState::Completed);
        assert_eq!(result.failed, 0);
    }
    {
        let fs = f.fs.lock().unwrap();
        assert!(fs.entries.contains_key("/out/upload/empty"));
        assert_eq!(fs.entries["/out/upload/中文.bin"].bytes, b"binary\0\xff");
        assert_eq!(fs.entries["/out/upload/keep"].bytes, b"keep");
        assert!(!fs
            .entries
            .keys()
            .any(|p| p.ends_with(".part") || p.ends_with(".bak")));
    }
    f.close().await;
}
#[tokio::test]
async fn sftp_disconnect_drains_partial_upload_before_releasing_transport() {
    use tokio_util::sync::CancellationToken;
    let f = Fixture::new().await;
    let started = CancellationToken::new();
    let release = CancellationToken::new();
    f.fs.lock().unwrap().write_gate = Some((started.clone(), release.clone()));
    let names = ["queued.txt", "one.txt"];
    for name in names {
        tokio::fs::write(f.directory.join(name), vec![42; 256 * 1024])
            .await
            .unwrap();
    }
    let request = || StartTransferJobRequest::UploadBatch {
        runtime_id: Uuid::new_v4().to_string(),
        connection_id: f.connection.clone(),
        local_paths: names
            .iter()
            .map(|name| f.directory.join(name).to_string_lossy().into_owned())
            .collect(),
        remote_directory: "/tree".into(),
    };
    let initial =
        f.fs.lock()
            .unwrap()
            .entries
            .keys()
            .cloned()
            .collect::<Vec<_>>();
    let job = f.service.start(f.manager.clone(), request()).await.unwrap();
    time::timeout(Duration::from_secs(10), async {
        while f.service.summaries().await[0].state != TransferJobState::WaitingForConflict {
            tokio::task::yield_now().await;
        }
        f.service
            .resolve_conflict(&job.job_id, TransferConflictDecision::Overwrite)
            .await
            .unwrap();
        started.cancelled().await;
    })
    .await
    .unwrap();
    assert_eq!(f.fs.lock().unwrap().entries.len(), initial.len() + 1);
    let manager = f.manager.clone();
    let connection = f.connection.clone();
    let close = tokio::spawn(async move { manager.disconnect(&connection).await.unwrap() });
    time::timeout(Duration::from_secs(1), async {
        while f.manager.accepts_jobs(&f.connection).await {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!close.is_finished());
    assert!(f.service.start(f.manager.clone(), request()).await.is_err());
    // Cancelling the original close observer must not interrupt cleanup.
    close.abort();
    let _ = close.await;
    release.cancel();
    time::timeout(Duration::from_secs(4), async {
        while f.manager.entry(&f.connection).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    {
        let fs = f.fs.lock().unwrap();
        assert_eq!(fs.entries.keys().cloned().collect::<Vec<_>>(), initial);
        assert_eq!(fs.entries["/tree/one.txt"].bytes, b"one\0\xff");
    }
    f.close().await;
}

#[tokio::test]
async fn sftp_disconnect_during_conflict_or_network_loss_preserves_download_target() {
    use tokio_util::sync::CancellationToken;
    for interrupt_network in [false, true] {
        let f = Fixture::new().await;
        let target = f.directory.join("download.bin");
        tokio::fs::write(&target, b"original").await.unwrap();
        let reading = CancellationToken::new();
        let release = CancellationToken::new();
        f.fs.lock().unwrap().read_gate = Some((reading.clone(), release.clone()));
        let job = f
            .service
            .start(
                f.manager.clone(),
                StartTransferJobRequest::Download {
                    runtime_id: Uuid::new_v4().to_string(),
                    connection_id: f.connection.clone(),
                    remote_path: "/tree/one.txt".into(),
                    local_path: target.to_string_lossy().into_owned(),
                },
            )
            .await
            .unwrap();
        time::timeout(Duration::from_secs(5), async {
            while f.service.summaries().await[0].state != TransferJobState::WaitingForConflict {
                tokio::task::yield_now().await;
            }
            if interrupt_network {
                f.service
                    .resolve_conflict(&job.job_id, TransferConflictDecision::Overwrite)
                    .await
                    .unwrap();
                reading.cancelled().await;
                let entry = f.manager.entry(&f.connection).await.unwrap();
                entry
                    .handle
                    .lock()
                    .await
                    .disconnect(Disconnect::ConnectionLost, "", "")
                    .await
                    .unwrap();
                while !f.server.is_finished() {
                    tokio::task::yield_now().await;
                }
                release.cancel();
            }
        })
        .await
        .unwrap();
        time::timeout(Duration::from_secs(2), f.manager.disconnect(&f.connection))
            .await
            .unwrap()
            .unwrap();
        assert!(f.service.summaries().await.is_empty());
        assert_eq!(tokio::fs::read(&target).await.unwrap(), b"original");
        assert!(!std::fs::read_dir(&f.directory).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".part")));
        f.close().await;
    }
}

#[tokio::test]
async fn sftp_folder_download_rejects_type_conflicts_without_replacing_existing_files() {
    let f = Fixture::new().await;
    tokio::fs::write(f.directory.join("tree"), b"existing")
        .await
        .unwrap();
    let job = f
        .service
        .start(
            f.manager.clone(),
            StartTransferJobRequest::DownloadBatch {
                runtime_id: Uuid::new_v4().to_string(),
                connection_id: f.connection.clone(),
                remote_paths: vec!["/tree".into()],
                local_directory: f.directory.to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    let result = f
        .complete(&job.job_id, TransferConflictDecision::Skip)
        .await;
    assert_eq!(result.state, TransferJobState::Failed);
    assert!(result.failed > 0);
    assert_eq!(
        tokio::fs::read(f.directory.join("tree")).await.unwrap(),
        b"existing"
    );
    f.close().await;
}
#[tokio::test]
async fn sftp_cancelled_scan_does_not_create_upload_destinations() {
    let f = Fixture::new().await;
    let source = f.directory.join("cancelled");
    tokio::fs::create_dir_all(&source).await.unwrap();
    tokio::fs::write(source.join("one"), b"data").await.unwrap();
    let job = f
        .service
        .start(
            f.manager.clone(),
            StartTransferJobRequest::UploadBatch {
                runtime_id: Uuid::new_v4().to_string(),
                connection_id: f.connection.clone(),
                local_paths: vec![source.to_string_lossy().into_owned()],
                remote_directory: "/out".into(),
            },
        )
        .await
        .unwrap();
    assert!(f.service.cancel(&f.manager, &job.job_id).await);
    assert_eq!(
        f.complete(&job.job_id, TransferConflictDecision::Cancel)
            .await
            .state,
        TransferJobState::Cancelled
    );
    assert!(!f.fs.lock().unwrap().entries.contains_key("/out/cancelled"));
    f.close().await;
}

#[tokio::test]
async fn sftp_preflight_rejects_invalid_or_colliding_names_before_writes() {
    let f = Fixture::new().await;
    for names in [["bad:name", "valid"], ["Same.txt", "same.txt"]] {
        if !cfg!(windows) && names[0] == "Same.txt" {
            continue;
        }
        {
            let mut fs = f.fs.lock().unwrap();
            for name in names {
                fs.entries.insert(
                    format!("/tree/{name}"),
                    Node {
                        mode: 0o100644,
                        bytes: vec![],
                    },
                );
            }
        }
        let job = f
            .service
            .start(
                f.manager.clone(),
                StartTransferJobRequest::DownloadBatch {
                    runtime_id: Uuid::new_v4().to_string(),
                    connection_id: f.connection.clone(),
                    remote_paths: vec!["/tree".into()],
                    local_directory: f.directory.to_string_lossy().into_owned(),
                },
            )
            .await
            .unwrap();
        let result = f
            .complete(&job.job_id, TransferConflictDecision::Skip)
            .await;
        assert_eq!(result.state, TransferJobState::Failed);
        assert!(!f.directory.join("tree").exists());
        {
            let mut fs = f.fs.lock().unwrap();
            for name in names {
                fs.entries.remove(&format!("/tree/{name}"));
            }
        }
    }
    f.close().await;
}
#[tokio::test]
async fn sftp_upload_preflight_rejects_equal_root_names_without_remote_writes() {
    let f = Fixture::new().await;
    for parent in ["one", "two"] {
        tokio::fs::create_dir_all(f.directory.join(parent).join("same"))
            .await
            .unwrap();
    }
    let job = f
        .service
        .start(
            f.manager.clone(),
            StartTransferJobRequest::UploadBatch {
                runtime_id: Uuid::new_v4().to_string(),
                connection_id: f.connection.clone(),
                local_paths: ["one/same", "two/same"]
                    .into_iter()
                    .map(|p| f.directory.join(p).to_string_lossy().into_owned())
                    .collect(),
                remote_directory: "/out".into(),
            },
        )
        .await
        .unwrap();
    let result = f
        .complete(&job.job_id, TransferConflictDecision::Skip)
        .await;
    assert_eq!(result.state, TransferJobState::Failed);
    assert!(!f.fs.lock().unwrap().entries.contains_key("/out/same"));
    f.close().await;
}

#[tokio::test]
async fn sftp_scan_limits_are_rejected_before_creating_destinations() {
    let f = Fixture::new().await;
    {
        let mut fs = f.fs.lock().unwrap();
        for index in 0..10_001 {
            fs.entries.insert(
                format!("/tree/item{index:05}"),
                Node {
                    mode: 0o100644,
                    bytes: vec![],
                },
            );
        }
    }
    let job = f
        .service
        .start(
            f.manager.clone(),
            StartTransferJobRequest::DownloadBatch {
                runtime_id: Uuid::new_v4().to_string(),
                connection_id: f.connection.clone(),
                remote_paths: vec!["/tree".into()],
                local_directory: f.directory.to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    let result = f
        .complete(&job.job_id, TransferConflictDecision::Skip)
        .await;
    assert_eq!(result.state, TransferJobState::Failed);
    assert!(!f.directory.join("tree").exists());
    {
        let mut fs = f.fs.lock().unwrap();
        fs.entries.retain(|name, _| !name.starts_with("/tree/item"));
        let mut path = String::from("/tree");
        for _ in 0..65 {
            path.push_str("/d");
            fs.entries.insert(
                path.clone(),
                Node {
                    mode: 0o040755,
                    bytes: vec![],
                },
            );
        }
    }
    let job = f
        .service
        .start(
            f.manager.clone(),
            StartTransferJobRequest::DownloadBatch {
                runtime_id: Uuid::new_v4().to_string(),
                connection_id: f.connection.clone(),
                remote_paths: vec!["/tree".into()],
                local_directory: f.directory.to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        f.complete(&job.job_id, TransferConflictDecision::Skip)
            .await
            .state,
        TransferJobState::Failed
    );
    assert!(!f.directory.join("tree").exists());
    f.close().await;
}

#[tokio::test]
async fn sftp_permission_cancel_preserves_completed_changes_and_summary_can_reattach() {
    let f = Fixture::new().await;
    {
        let mut fs = f.fs.lock().unwrap();
        fs.permission_delay_ms = 40;
        for index in 0..15 {
            fs.entries.insert(
                format!("/tree/entry{index}"),
                Node {
                    mode: 0o100644,
                    bytes: vec![],
                },
            );
        }
    }
    let job = f
        .service
        .start(
            f.manager.clone(),
            StartTransferJobRequest::Permissions {
                runtime_id: Uuid::new_v4().to_string(),
                connection_id: f.connection.clone(),
                paths: vec!["/tree".into()],
                recursive: true,
                file_patch: PermissionPatch {
                    mask: 0o777,
                    value: 0o600,
                },
                directory_patch: PermissionPatch::default(),
            },
        )
        .await
        .unwrap();
    time::timeout(Duration::from_secs(5), async {
        loop {
            if !f.fs.lock().unwrap().changes.is_empty() {
                break;
            }
            time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let attached = f
        .service
        .attach(&job.job_id, crate::event_sink::EventSink::new(|_| Ok(())))
        .await
        .unwrap();
    assert_eq!(
        attached.direction,
        crate::models::TransferJobDirection::Permissions
    );
    assert!(f.service.cancel(&f.manager, &job.job_id).await);
    let result = f
        .complete(&job.job_id, TransferConflictDecision::Skip)
        .await;
    assert_eq!(result.state, TransferJobState::Cancelled);
    assert!(result.details.changed_permissions > 0);
    assert!(result.details.processed_items < result.details.item_total);
    assert_eq!(
        f.fs.lock().unwrap().changes.len(),
        result.details.changed_permissions as usize
    );
    f.close().await;
}
