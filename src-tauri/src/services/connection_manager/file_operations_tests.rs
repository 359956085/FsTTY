use super::*;
use crate::models::{
    FileKind, PermissionPatch, StartTransferJobRequest, TransferConflictDecision,
    TransferJobDirection, TransferJobState, TransferJobSummary,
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
    removed: Vec<String>,
    deny_remove: bool,
    rename_fault: Option<upload_recovery::Fault>,
    restore_attempts: usize,
    follow_stat_links: bool,
    followed_links: usize,
    lstat_gate: Option<(
        String,
        tokio_util::sync::CancellationToken,
        tokio_util::sync::CancellationToken,
    )>,
    remove_gate: Option<(
        tokio_util::sync::CancellationToken,
        tokio_util::sync::CancellationToken,
    )>,
    permission_delay_ms: u64,
    directory_opens: usize,
    directory_closes: usize,
    directory_gate: Option<(
        tokio_util::sync::CancellationToken,
        tokio_util::sync::CancellationToken,
    )>,
    read_gate_at: u64,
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
        let gate = self.fs.lock().unwrap().lstat_gate.clone();
        if let Some((_, started, release)) = gate.filter(|(target, _, _)| target == &path) {
            started.cancel();
            release.cancelled().await;
        }
        let fs = self.fs.lock().unwrap();
        let node = fs.entries.get(&path).ok_or(StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: attributes(node),
        })
    }
    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let attrs = {
            let mut fs = self.fs.lock().unwrap();
            if fs.follow_stat_links {
                let attrs = fs
                    .entries
                    .get(&path)
                    .filter(|n| n.mode & 0o170000 == 0o120000)
                    .and_then(|n| std::str::from_utf8(&n.bytes).ok())
                    .and_then(|target| fs.entries.get(target))
                    .map(attributes);
                if attrs.is_some() {
                    fs.followed_links += 1;
                }
                attrs
            } else {
                None
            }
        };
        if let Some(attrs) = attrs {
            return Ok(Attrs { id, attrs });
        }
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
        let gate = {
            let fs = self.fs.lock().unwrap();
            fs.read_gate.clone().filter(|_| offset >= fs.read_gate_at)
        };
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
        let gate = {
            let mut fs = self.fs.lock().unwrap();
            if fs.deny_remove {
                return Err(StatusCode::PermissionDenied);
            }
            fs.entries.remove(&path).ok_or(StatusCode::NoSuchFile)?;
            fs.removed.push(path);
            fs.remove_gate.clone()
        };
        if let Some((started, release)) = gate {
            started.cancel();
            release.cancelled().await;
        }
        Ok(ok(id))
    }
    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        let mut fs = self.fs.lock().unwrap();
        let prefix = path.clone() + "/";
        if fs.entries.keys().any(|p| p.starts_with(&prefix)) {
            return Err(StatusCode::Failure);
        }
        fs.entries.remove(&path).ok_or(StatusCode::NoSuchFile)?;
        fs.removed.push(path);
        Ok(ok(id))
    }
    async fn rename(&mut self, id: u32, old: String, new: String) -> Result<Status, Self::Error> {
        let mut fs = self.fs.lock().unwrap();
        if let Some(fault) = fs.rename_fault {
            if fault.reject_rename(&mut fs, &old, &new) {
                return Err(StatusCode::PermissionDenied);
            }
        }
        if fs.entries.contains_key(&new) {
            return Err(StatusCode::Failure);
        }
        let node = fs.entries.remove(&old).ok_or(StatusCode::NoSuchFile)?;
        let prefix = old.clone() + "/";
        let children = fs
            .entries
            .keys()
            .filter(|p| p.starts_with(&prefix))
            .cloned()
            .collect::<Vec<_>>();
        for child in children {
            let node = fs.entries.remove(&child).unwrap();
            let moved = format!("{}{}", new, &child[old.len()..]);
            assert!(!fs.entries.contains_key(&moved));
            fs.entries.insert(moved, node);
        }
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
    fn native_host(&self) -> crate::native::NativeHost {
        let mut services = crate::services::RuntimeServices::new(self.directory.join("native"));
        services.connection_manager = self.manager.clone();
        crate::native::NativeHost::from_services(services)
    }

    async fn new() -> Self {
        Self::connect(None, None).await
    }
    async fn connect(
        manager: Option<ConnectionManager>,
        breaker: Option<tokio::sync::oneshot::Sender<std::net::TcpStream>>,
    ) -> Self {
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
            let socket = if let Some(tx) = breaker {
                let socket = socket.into_std().unwrap();
                tx.send(socket.try_clone().unwrap()).unwrap();
                tokio::net::TcpStream::from_std(socket).unwrap()
            } else {
                socket
            };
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
        let manager = manager.unwrap_or_else(|| ConnectionManager::new(&directory));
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
async fn native_browser_reads_all_pages_of_a_large_directory_and_closes_its_handle() {
    let f = Fixture::new().await;
    {
        let mut fs = f.fs.lock().unwrap();
        for i in 0..10_000 {
            fs.entries.insert(
                format!("/out/条目-{i:04}.txt"),
                Node {
                    mode: 0o100644,
                    bytes: vec![],
                },
            );
        }
    }
    let mut services = crate::services::RuntimeServices::new(f.directory.join("native-large"));
    services.connection_manager = f.manager.clone();
    let host = crate::native::NativeHost::from_services(services);
    let directory = time::timeout(
        Duration::from_secs(20),
        host.read_remote_directory(&f.connection, "/out"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(directory.entries.len(), 10_000);
    for (i, entry) in directory.entries.iter().enumerate() {
        assert_eq!(entry.path, format!("/out/条目-{i:04}.txt"));
    }
    {
        let fs = f.fs.lock().unwrap();
        assert_eq!((fs.directory_opens, fs.directory_closes), (1, 1));
        assert!(fs.changes.is_empty() && fs.removed.is_empty());
    }
    drop(host);
    f.close().await;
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

#[tokio::test]
async fn native_upload_port_keeps_tree_contents_observes_conflicts_and_acknowledges_cleanup() {
    use fstty_core::{
        file_tasks::{Operation, Store},
        remote_browser::Target,
    };
    let f = Fixture::new().await;
    let mut services = crate::services::RuntimeServices::new(f.directory.join("native-upload"));
    services.connection_manager = f.manager.clone();
    let host = crate::native::NativeHost::from_services(services);
    let local = f.directory.join("中文-tree");
    tokio::fs::create_dir_all(local.join("empty"))
        .await
        .unwrap();
    tokio::fs::write(local.join(".hidden"), b"hidden\0\xff")
        .await
        .unwrap();
    let target = Target {
        tab: Uuid::new_v4(),
        generation: 7,
        connection: f.connection.clone(),
    };
    let paths = vec![local.to_string_lossy().into_owned()];
    let updates = Store::start(
        &host,
        target.clone(),
        Operation::Upload {
            directory: "/out".into(),
            paths: paths.clone(),
        },
    )
    .await
    .unwrap();
    let id = updates.borrow().job_id.clone();
    let result = f.complete(&id, TransferConflictDecision::Skip).await;
    assert_eq!(result.state, TransferJobState::Completed);
    assert_eq!(updates.borrow().state, TransferJobState::Completed);
    assert_eq!(
        (result.details.total_files, result.details.total_directories),
        (Some(1), Some(2))
    );
    assert_eq!(
        f.fs.lock().unwrap().entries["/out/中文-tree/.hidden"].bytes,
        b"hidden\0\xff"
    );
    assert!(f
        .fs
        .lock()
        .unwrap()
        .entries
        .contains_key("/out/中文-tree/empty"));
    Store::acknowledge(&host, id.clone()).await.unwrap();
    assert!(!f.service.summaries().await.iter().any(|j| j.job_id == id));
    // Two conflicts in one retained job. A late overwrite from the first
    // window must never reach the next destination.
    let second = f.directory.join("second.txt");
    tokio::fs::write(&second, b"new").await.unwrap();
    let mut paths = paths;
    paths.push(second.to_string_lossy().into_owned());
    {
        let mut fs = f.fs.lock().unwrap();
        let existing = fs.entries["/out/中文-tree/.hidden"].clone();
        fs.entries.insert("/out/second.txt".into(), existing);
    }
    let mut conflict = Store::start(
        &host,
        target.clone(),
        Operation::Upload {
            directory: "/out".into(),
            paths,
        },
    )
    .await
    .unwrap();
    time::timeout(Duration::from_secs(8), async {
        loop {
            if conflict.borrow().state == TransferJobState::WaitingForConflict {
                break;
            }
            conflict.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let conflict_id = conflict.borrow().job_id.clone();
    let first = conflict.borrow().conflict_id.clone().unwrap();
    Store::control(
        &host,
        conflict_id.clone(),
        Some((first.clone(), TransferConflictDecision::Skip)),
    )
    .await
    .unwrap();
    let second = time::timeout(
        Duration::from_secs(8),
        conflict.wait_for(|j| {
            j.state == TransferJobState::WaitingForConflict
                && j.conflict_id.as_ref().is_some_and(|id| id != &first)
        }),
    )
    .await
    .unwrap()
    .unwrap()
    .conflict_id
    .clone()
    .unwrap();
    let waiting = conflict.borrow().clone();
    assert_eq!(
        (
            waiting.batch_index,
            waiting.batch_total,
            waiting.active_count,
            waiting.queued_count
        ),
        (2, 2, 1, 0)
    );
    assert!(matches!(
        Store::control(
            &host,
            conflict_id.clone(),
            Some((first, TransferConflictDecision::Overwrite))
        )
        .await,
        Err(AppError::Conflict(_))
    ));
    Store::control(
        &host,
        conflict_id.clone(),
        Some((second, TransferConflictDecision::Skip)),
    )
    .await
    .unwrap();
    let result = f
        .complete(&conflict_id, TransferConflictDecision::Skip)
        .await;
    assert_eq!(result.skipped, 2);
    assert!(result.conflict_id.is_none());
    assert_eq!(
        f.fs.lock().unwrap().entries["/out/second.txt"].bytes,
        b"hidden\0\xff"
    );
    Store::acknowledge(&host, conflict_id).await.unwrap();
    let bad = Target {
        connection: "not-live".into(),
        ..target
    };
    assert!(Store::start(
        &host,
        bad,
        Operation::Upload {
            directory: "/out".into(),
            paths: vec![local.to_string_lossy().into_owned()]
        }
    )
    .await
    .is_err());
    drop(host);
    f.close().await;
}

#[tokio::test]
async fn native_download_port_saves_binary_files_merges_directories_and_skips_links() {
    use fstty_core::{
        file_tasks::{Operation, Store},
        remote_browser::Target,
    };
    let f = Fixture::new().await;
    let mut services = crate::services::RuntimeServices::new(f.directory.join("native-download"));
    services.connection_manager = f.manager.clone();
    let host = crate::native::NativeHost::from_services(services);
    let t = Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };
    let single = f.directory.join("另存为.bin");
    let rx = Store::start(
        &host,
        t.clone(),
        Operation::Download {
            remote_path: "/tree/one.txt".into(),
            local_path: single.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();
    let id = rx.borrow().job_id.clone();
    let done = f.complete(&id, TransferConflictDecision::Skip).await;
    assert_eq!(done.downloaded, 1);
    Store::acknowledge(&host, id).await.unwrap();
    assert_eq!(tokio::fs::read(&single).await.unwrap(), b"one\0\xff");
    tokio::fs::write(&single, b"old-target").await.unwrap();
    let rx = Store::start(
        &host,
        t.clone(),
        Operation::Download {
            remote_path: "/tree/one.txt".into(),
            local_path: single.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();
    let id = rx.borrow().job_id.clone();
    let done = f.complete(&id, TransferConflictDecision::Overwrite).await;
    assert_eq!(done.state, TransferJobState::Completed);
    Store::acknowledge(&host, id).await.unwrap();
    assert_eq!(tokio::fs::read(&single).await.unwrap(), b"one\0\xff");
    f.fs.lock().unwrap().entries.insert(
        "/tree/中文 long file.txt".into(),
        Node {
            mode: 0o100644,
            bytes: "中文\0binary".as_bytes().to_vec(),
        },
    );
    let destination = f.directory.join("batch");
    tokio::fs::create_dir_all(destination.join("tree"))
        .await
        .unwrap();
    tokio::fs::write(destination.join("tree/extra.keep"), b"retained")
        .await
        .unwrap();
    let rx = Store::start(
        &host,
        t,
        Operation::DownloadBatch {
            remote_paths: vec!["/tree".into()],
            local_directory: destination.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();
    let id = rx.borrow().job_id.clone();
    let done = f.complete(&id, TransferConflictDecision::Skip).await;
    assert_eq!((done.downloaded, done.skipped, done.failed), (3, 1, 0));
    assert_eq!((done.batch_index, done.batch_total), (3, 3));
    assert_eq!(rx.borrow().state, TransferJobState::Completed);
    Store::acknowledge(&host, id).await.unwrap();
    assert!(destination.join("tree/empty").is_dir());
    assert_eq!(
        tokio::fs::read(destination.join("tree/.hidden"))
            .await
            .unwrap(),
        b"hidden"
    );
    assert_eq!(
        tokio::fs::read(destination.join("tree/中文 long file.txt"))
            .await
            .unwrap(),
        "中文\0binary".as_bytes()
    );
    assert_eq!(
        tokio::fs::read(destination.join("tree/extra.keep"))
            .await
            .unwrap(),
        b"retained"
    );
    assert!(!destination.join("tree/link").exists());
    drop(host);
    f.close().await;
}
#[tokio::test]
async fn native_batch_counts_ignore_failed_directories_and_include_blocked_files_once() {
    use fstty_core::{
        file_tasks::{Operation, Store},
        remote_browser::Target,
    };
    let f = Fixture::new().await;
    let host = f.native_host();
    let target = Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };

    // The root directory collides with a file, while the other root needs
    // a decision. Its children are still pending when that conflict opens.
    let folder = f.directory.join("one.txt");
    let hidden = f.directory.join(".hidden");
    tokio::fs::create_dir(&folder).await.unwrap();
    tokio::fs::write(folder.join("child"), b"blocked")
        .await
        .unwrap();
    tokio::fs::write(&hidden, b"new").await.unwrap();
    let upload = Operation::Upload {
        directory: "/tree".into(),
        paths: vec![
            folder.to_string_lossy().into_owned(),
            hidden.to_string_lossy().into_owned(),
        ],
    };

    // The download tree collides with a local file. Its link and empty
    // directory count as skipped items but never as queued files.
    let local = f.directory.join("batch");
    tokio::fs::create_dir(&local).await.unwrap();
    tokio::fs::write(local.join("tree"), b"keep").await.unwrap();
    tokio::fs::write(local.join("pending"), b"keep")
        .await
        .unwrap();
    f.fs.lock().unwrap().entries.insert(
        "/out/pending".into(),
        Node {
            mode: 0o100644,
            bytes: b"new".to_vec(),
        },
    );
    let download = Operation::DownloadBatch {
        remote_paths: vec!["/tree".into(), "/out/pending".into()],
        local_directory: local.to_string_lossy().into_owned(),
    };
    let mut counts = vec![];
    for operation in [upload, download] {
        let mut rx = host.start(target.clone(), operation).await.unwrap();
        let waiting = time::timeout(
            Duration::from_secs(5),
            rx.wait_for(|s| s.state == TransferJobState::WaitingForConflict),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        let done = f
            .complete(&waiting.job_id, TransferConflictDecision::Skip)
            .await;
        host.acknowledge(waiting.job_id).await.unwrap();
        assert_eq!(done.details.processed_items, done.details.item_total);
        counts.push((
            (
                waiting.batch_index,
                waiting.active_count,
                waiting.queued_count,
            ),
            (
                done.batch_index,
                done.batch_total,
                done.skipped,
                done.failed,
            ),
        ));
    }
    assert_eq!(
        tokio::fs::read(local.join("pending")).await.unwrap(),
        b"keep"
    );
    assert_eq!(
        f.fs.lock().unwrap().entries["/tree/.hidden"].bytes,
        b"hidden"
    );
    drop(host);
    f.close().await;
    assert_eq!(
        counts,
        [((1, 1, 1), (2, 2, 2, 1)), ((2, 1, 0), (3, 3, 5, 1))]
    );
}

mod batch_progress;
mod commit_cancellation;
#[cfg(windows)]
mod download_cleanup;
mod download_commit;
mod download_recheck;
mod download_slots;
mod interrupted_download;
mod interrupted_upload;
mod upload_commit;
mod upload_recheck;
mod upload_recovery;

#[tokio::test]
async fn native_download_cancel_port_waits_for_cleanup_and_keeps_existing_target() {
    use fstty_core::{
        file_tasks::{Operation, Store},
        remote_browser::Target,
    };
    use tokio_util::sync::CancellationToken;
    let f = Fixture::new().await;
    let mut services =
        crate::services::RuntimeServices::new(f.directory.join("native-download-cancel"));
    services.connection_manager = f.manager.clone();
    let host = crate::native::NativeHost::from_services(services);
    let target = f.directory.join("original.bin");
    tokio::fs::write(&target, b"original").await.unwrap();
    let reading = CancellationToken::new();
    let release = CancellationToken::new();
    f.fs.lock().unwrap().read_gate = Some((reading.clone(), release.clone()));
    let mut rx = Store::start(
        &host,
        Target {
            tab: Uuid::new_v4(),
            generation: 1,
            connection: f.connection.clone(),
        },
        Operation::Download {
            remote_path: "/tree/one.txt".into(),
            local_path: target.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();
    let id = rx.borrow().job_id.clone();
    time::timeout(Duration::from_secs(5), async {
        loop {
            if rx.borrow().state == TransferJobState::WaitingForConflict {
                break;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let token = rx.borrow().conflict_id.clone().unwrap();
    Store::control(
        &host,
        id.clone(),
        Some((token, TransferConflictDecision::Overwrite)),
    )
    .await
    .unwrap();
    time::timeout(Duration::from_secs(5), reading.cancelled())
        .await
        .unwrap();
    Store::control(&host, id.clone(), None).await.unwrap();
    release.cancel();
    assert_eq!(
        f.complete(&id, TransferConflictDecision::Cancel)
            .await
            .state,
        TransferJobState::Cancelled
    );
    Store::acknowledge(&host, id).await.unwrap();
    assert_eq!(tokio::fs::read(&target).await.unwrap(), b"original");
    assert!(!std::fs::read_dir(&f.directory).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".part")));
    drop(host);
    f.close().await;
}

#[tokio::test]
async fn native_permission_port_reads_real_modes_and_applies_recursive_partial_results() {
    use fstty_core::{
        file_tasks::{Operation, Store},
        remote_browser::Target,
    };
    let f = Fixture::new().await;
    let mut services =
        crate::services::RuntimeServices::new(f.directory.join("native-permissions"));
    services.connection_manager = f.manager.clone();
    let host = crate::native::NativeHost::from_services(services);
    let target = Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };
    let paths = vec!["/tree".into(), "/tree/one.txt".into(), "/tree/link".into()];
    let entries = fstty_core::permission_editor::Store::read(&host, target.clone(), paths.clone())
        .await
        .unwrap();
    assert_eq!(
        entries.iter().map(|e| e.path.clone()).collect::<Vec<_>>(),
        paths
    );
    assert_eq!(entries[0].mode.unwrap() & 0o7777, 0o2755);
    assert_eq!(entries[2].kind, FileKind::Symlink);
    f.fs.lock().unwrap().entries.insert(
        "/tree/denied".into(),
        Node {
            mode: 0o100644,
            bytes: vec![],
        },
    );
    let rx = Store::start(
        &host,
        target.clone(),
        Operation::Permissions {
            paths: vec!["/tree".into()],
            recursive: true,
            file_patch: PermissionPatch {
                mask: 0o020,
                value: 0o020,
            },
            directory_patch: PermissionPatch {
                mask: 0o777,
                value: 0o750,
            },
        },
    )
    .await
    .unwrap();
    let id = rx.borrow().job_id.clone();
    let result = f.complete(&id, TransferConflictDecision::Skip).await;
    assert_eq!(result.direction, TransferJobDirection::Permissions);
    assert_eq!(result.failed, 1);
    assert_eq!(result.details.changed_permissions, 4);
    Store::acknowledge(&host, id).await.unwrap();
    {
        let fs = f.fs.lock().unwrap();
        assert_eq!(fs.entries["/tree"].mode, 0o042750);
        assert_eq!(fs.entries["/tree/one.txt"].mode, 0o100664);
        assert_eq!(fs.entries["/tree/link"].mode, 0o120777);
        assert_eq!(fs.changes.last().unwrap(), "/tree");
    }
    assert!(
        fstty_core::permission_editor::Store::read(&host, target, vec!["/missing".into()])
            .await
            .is_err()
    );
    drop(host);
    f.close().await;
}
#[tokio::test]
async fn native_permission_cancel_port_keeps_completed_changes_and_blocks_new_file_job() {
    use fstty_core::{
        file_tasks::{Operation, Store},
        remote_browser::Target,
    };
    let f = Fixture::new().await;
    {
        let mut fs = f.fs.lock().unwrap();
        fs.permission_delay_ms = 40;
        for i in 0..15 {
            fs.entries.insert(
                format!("/tree/item{i}"),
                Node {
                    mode: 0o100644,
                    bytes: vec![],
                },
            );
        }
    }
    let mut services =
        crate::services::RuntimeServices::new(f.directory.join("native-permission-cancel"));
    services.connection_manager = f.manager.clone();
    let host = crate::native::NativeHost::from_services(services);
    let target = Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };
    let rx = Store::start(
        &host,
        target.clone(),
        Operation::Permissions {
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
    let id = rx.borrow().job_id.clone();
    time::timeout(Duration::from_secs(5), async {
        while f.fs.lock().unwrap().changes.is_empty() {
            time::sleep(Duration::from_millis(5)).await
        }
    })
    .await
    .unwrap();
    assert!(Store::start(
        &host,
        target,
        Operation::Download {
            remote_path: "/tree/one.txt".into(),
            local_path: f.directory.join("no-start").to_string_lossy().into_owned()
        }
    )
    .await
    .is_err());
    Store::control(&host, id.clone(), None).await.unwrap();
    let result = f.complete(&id, TransferConflictDecision::Skip).await;
    assert_eq!(result.state, TransferJobState::Cancelled);
    Store::acknowledge(&host, id).await.unwrap();
    assert!(result.details.changed_permissions > 0);
    assert_eq!(
        result.details.changed_permissions as usize,
        f.fs.lock().unwrap().changes.len()
    );
    assert!(!f.directory.join("no-start").exists());
    assert_eq!(f.fs.lock().unwrap().entries["/tree"].mode, 0o042755);
    drop(host);
    f.close().await;
}

#[tokio::test]
async fn native_file_edit_adapter_creates_renames_and_keeps_conflicting_targets() {
    use fstty_core::file_edit::{Operation, Store};
    let f = Fixture::new().await;
    let mut state = crate::services::RuntimeServices::new(f.directory.join("native-edits"));
    state.connection_manager = f.manager.clone();
    let host = crate::native::NativeHost::from_services(state);
    let target = fstty_core::remote_browser::Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };
    host.apply(
        target.clone(),
        Operation::Create {
            parent: "/tree".into(),
            name: "新建 中文".into(),
        },
    )
    .await
    .unwrap();
    assert!(f.fs.lock().unwrap().entries.contains_key("/tree/新建 中文"));
    assert!(host
        .apply(
            target.clone(),
            Operation::Create {
                parent: "/tree".into(),
                name: "one.txt".into()
            }
        )
        .await
        .is_err());
    assert!(host
        .apply(
            target.clone(),
            Operation::Rename {
                path: "/tree/one.txt".into(),
                name: ".hidden".into()
            }
        )
        .await
        .is_err());
    {
        let fs = f.fs.lock().unwrap();
        assert_eq!(fs.entries["/tree/one.txt"].bytes, b"one\0\xff");
        assert_eq!(fs.entries["/tree/.hidden"].bytes, b"hidden");
    }
    host.apply(
        target.clone(),
        Operation::Rename {
            path: "/tree/one.txt".into(),
            name: "重命名 二.txt".into(),
        },
    )
    .await
    .unwrap();
    {
        let fs = f.fs.lock().unwrap();
        assert!(!fs.entries.contains_key("/tree/one.txt"));
        assert_eq!(fs.entries["/tree/重命名 二.txt"].bytes, b"one\0\xff");
        assert_eq!(fs.entries["/tree/重命名 二.txt"].mode, 0o100644);
    }
    host.apply(
        target.clone(),
        Operation::Rename {
            path: "/tree/新建 中文".into(),
            name: "文件夹 renamed".into(),
        },
    )
    .await
    .unwrap();
    assert!(f
        .fs
        .lock()
        .unwrap()
        .entries
        .contains_key("/tree/文件夹 renamed"));
    let before = f.fs.lock().unwrap().entries.len();
    assert!(host
        .apply(
            target.clone(),
            Operation::Create {
                parent: "/tree".into(),
                name: "../escape".into()
            }
        )
        .await
        .is_err());
    f.manager
        .inner
        .registry
        .write()
        .await
        .closing
        .insert(f.connection.clone());
    assert!(host
        .apply(
            target,
            Operation::Create {
                parent: "/tree".into(),
                name: "after-close".into()
            }
        )
        .await
        .is_err());
    assert_eq!(f.fs.lock().unwrap().entries.len(), before);
    f.manager
        .inner
        .registry
        .write()
        .await
        .closing
        .remove(&f.connection);
    drop(host);
    f.close().await;
}

#[tokio::test]
async fn native_delete_cancellation_drains_directory_handle_before_stopping_without_writes() {
    use fstty_core::file_edit::{DeleteOutcome, Store};
    let f = Fixture::new().await;
    let started = tokio_util::sync::CancellationToken::new();
    let release = tokio_util::sync::CancellationToken::new();
    f.fs.lock().unwrap().directory_gate = Some((started.clone(), release.clone()));
    let mut state = crate::services::RuntimeServices::new(f.directory.join("delete"));
    state.connection_manager = f.manager.clone();
    let host = Arc::new(crate::native::NativeHost::from_services(state));
    let target = fstty_core::remote_browser::Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };
    let (tx, rx) = tokio::sync::watch::channel(false);
    let work = tokio::spawn({
        let host = host.clone();
        async move { host.delete(target, "/tree".into(), rx).await }
    });
    time::timeout(Duration::from_secs(5), started.cancelled())
        .await
        .unwrap();
    tx.send_replace(true);
    assert!(!work.is_finished());
    assert_eq!(f.fs.lock().unwrap().directory_closes, 0);
    release.cancel();
    assert_eq!(
        work.await.unwrap().unwrap(),
        DeleteOutcome::Stopped { modified: false }
    );
    {
        let fs = f.fs.lock().unwrap();
        assert_eq!(fs.directory_opens, fs.directory_closes);
        assert!(fs.removed.is_empty());
        assert!(fs.entries.contains_key("/tree/one.txt"));
    }
    drop(host);
    f.close().await;
}
#[tokio::test]
async fn native_delete_stop_preserves_acknowledged_child_deletions_and_untouched_siblings() {
    use fstty_core::file_edit::{DeleteOutcome, Store};
    let f = Fixture::new().await;
    let started = tokio_util::sync::CancellationToken::new();
    let release = tokio_util::sync::CancellationToken::new();
    f.fs.lock().unwrap().remove_gate = Some((started.clone(), release.clone()));
    let mut state = crate::services::RuntimeServices::new(f.directory.join("delete"));
    state.connection_manager = f.manager.clone();
    let host = Arc::new(crate::native::NativeHost::from_services(state));
    let target = fstty_core::remote_browser::Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };
    let (tx, rx) = tokio::sync::watch::channel(false);
    let work = tokio::spawn({
        let host = host.clone();
        async move { host.delete(target, "/tree".into(), rx).await }
    });
    time::timeout(Duration::from_secs(5), started.cancelled())
        .await
        .unwrap();
    tx.send_replace(true);
    assert!(!work.is_finished());
    release.cancel();
    assert_eq!(
        work.await.unwrap().unwrap(),
        DeleteOutcome::Stopped { modified: true }
    );
    {
        let fs = f.fs.lock().unwrap();
        assert_eq!(fs.removed.len(), 1);
        assert!(fs.entries.contains_key("/tree"));
        assert!(fs.entries.contains_key("/tree/.hidden"));
        assert_eq!(fs.directory_opens, fs.directory_closes);
    }
    drop(host);
    f.close().await;
}
#[tokio::test]
async fn native_delete_walk_keeps_postorder_hidden_entries_and_does_not_follow_directory_links() {
    use fstty_core::file_edit::{DeleteOutcome, Store};
    let f = Fixture::new().await;
    {
        let mut fs = f.fs.lock().unwrap();
        fs.follow_stat_links = true;
        fs.entries.insert(
            "/outside".into(),
            Node {
                mode: 0o040755,
                bytes: vec![],
            },
        );
        fs.entries.insert(
            "/outside/protected".into(),
            Node {
                mode: 0o100600,
                bytes: b"keep".to_vec(),
            },
        );
        fs.entries.insert(
            "/tree/empty/deep".into(),
            Node {
                mode: 0o100600,
                bytes: b"remove".to_vec(),
            },
        );
    }
    let mut state = crate::services::RuntimeServices::new(f.directory.join("delete"));
    state.connection_manager = f.manager.clone();
    let host = crate::native::NativeHost::from_services(state);
    let target = fstty_core::remote_browser::Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };
    let (_, rx) = tokio::sync::watch::channel(false);
    assert_eq!(
        host.delete(target, "/tree".into(), rx).await.unwrap(),
        DeleteOutcome::Deleted
    );
    {
        let fs = f.fs.lock().unwrap();
        assert!(!fs
            .entries
            .keys()
            .any(|p| p == "/tree" || p.starts_with("/tree/")));
        assert_eq!(fs.entries["/outside/protected"].bytes, b"keep");
        assert_eq!(fs.removed.last().unwrap(), "/tree");
        let deep = fs
            .removed
            .iter()
            .position(|p| p == "/tree/empty/deep")
            .unwrap();
        let empty = fs.removed.iter().position(|p| p == "/tree/empty").unwrap();
        assert!(deep < empty);
        assert!(fs.removed.iter().any(|p| p == "/tree/.hidden"));
        assert_eq!(fs.directory_opens, fs.directory_closes);
    }
    drop(host);
    f.close().await;
}

#[tokio::test]
async fn native_move_preserves_file_bytes_permissions_and_nested_hidden_directory_contents() {
    use fstty_core::file_edit::{Operation, Store};
    let f = Fixture::new().await;
    f.fs.lock().unwrap().entries.insert(
        "/out/归档 中文".into(),
        Node {
            mode: 0o040755,
            bytes: vec![],
        },
    );
    let mut state = crate::services::RuntimeServices::new(f.directory.join("move"));
    state.connection_manager = f.manager.clone();
    let host = crate::native::NativeHost::from_services(state);
    let t = fstty_core::remote_browser::Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };
    host.apply(
        t.clone(),
        Operation::Move {
            path: "/tree/one.txt".into(),
            destination: "/out/归档 中文".into(),
        },
    )
    .await
    .unwrap();
    {
        let fs = f.fs.lock().unwrap();
        assert!(!fs.entries.contains_key("/tree/one.txt"));
        assert_eq!(fs.entries["/out/归档 中文/one.txt"].bytes, b"one\0\xff");
        assert_eq!(fs.entries["/out/归档 中文/one.txt"].mode, 0o100644);
    }
    host.apply(
        t,
        Operation::Move {
            path: "/tree".into(),
            destination: "/out/归档 中文".into(),
        },
    )
    .await
    .unwrap();
    {
        let fs = f.fs.lock().unwrap();
        assert!(!fs
            .entries
            .keys()
            .any(|p| p == "/tree" || p.starts_with("/tree/")));
        assert_eq!(fs.entries["/out/归档 中文/tree"].mode, 0o042755);
        assert_eq!(fs.entries["/out/归档 中文/tree/.hidden"].bytes, b"hidden");
        assert!(fs.entries.contains_key("/out/归档 中文/tree/empty"));
        assert_eq!(fs.entries["/out/归档 中文/tree/link"].mode, 0o120777);
    }
    drop(host);
    f.close().await;
}
#[tokio::test]
async fn native_move_refuses_conflicts_links_missing_destinations_subtrees_and_closing_connections()
{
    use fstty_core::file_edit::{Operation, Store};
    let f = Fixture::new().await;
    {
        let mut fs = f.fs.lock().unwrap();
        fs.entries.insert(
            "/out/one.txt".into(),
            Node {
                mode: 0o100600,
                bytes: b"sentinel".to_vec(),
            },
        );
        fs.entries.insert(
            "/out/link".into(),
            Node {
                mode: 0o120777,
                bytes: b"/tree".to_vec(),
            },
        );
    }
    let initial = f.fs.lock().unwrap().entries.clone();
    let mut state = crate::services::RuntimeServices::new(f.directory.join("move"));
    state.connection_manager = f.manager.clone();
    let host = crate::native::NativeHost::from_services(state);
    let t = fstty_core::remote_browser::Target {
        tab: Uuid::new_v4(),
        generation: 1,
        connection: f.connection.clone(),
    };
    for (path, destination) in [
        ("/tree/one.txt", "/out"),
        ("/tree/link", "/out"),
        ("/tree/one.txt", "/out/link"),
        ("/tree/one.txt", "/missing"),
        ("/tree/one.txt", "/tree/.hidden"),
        ("/tree", "/tree/empty"),
        ("/tree", "/"),
        ("/", "/out"),
    ] {
        assert!(
            host.apply(
                t.clone(),
                Operation::Move {
                    path: path.into(),
                    destination: destination.into()
                }
            )
            .await
            .is_err(),
            "{path} -> {destination}"
        );
    }
    f.manager
        .inner
        .registry
        .write()
        .await
        .closing
        .insert(f.connection.clone());
    assert!(host
        .apply(
            t,
            Operation::Move {
                path: "/tree/empty".into(),
                destination: "/out".into()
            }
        )
        .await
        .is_err());
    {
        let fs = f.fs.lock().unwrap();
        assert_eq!(fs.entries.len(), initial.len());
        for (path, node) in &initial {
            assert_eq!(fs.entries[path].mode, node.mode);
            assert_eq!(fs.entries[path].bytes, node.bytes);
        }
    }
    f.manager
        .inner
        .registry
        .write()
        .await
        .closing
        .remove(&f.connection);
    drop(host);
    f.close().await;
}
