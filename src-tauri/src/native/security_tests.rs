//! Native facade over real loopback SSH; credentials stay in the test-only memory store.
//! This deliberately does not stand in for the installed Windows Broker or a real Zsh.
use super::*;
use crate::{
    models::{CreateSessionPayload, CredentialAction, SessionAuthInput},
    services::CredentialService,
};
use russh::{server, Channel, ChannelId};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use tokio::{
    net::TcpListener,
    task::JoinHandle,
    time::{timeout, Duration},
};
use zeroize::Zeroizing;

#[path = "../../network/tests/support/mod.rs"]
mod proxy_fixture;

const PASSWORD: &str = "回环测试专用密码";
#[derive(Default)]
struct Observed {
    active: AtomicUsize,
    passwords: AtomicUsize,
    shells: AtomicUsize,
    channels: AtomicUsize,
    resizes: AtomicUsize,
    input: Mutex<Vec<Vec<u8>>>,
}
struct Peer {
    observed: Arc<Observed>,
    channels: Vec<Channel<server::Msg>>,
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.observed.active.fetch_sub(1, Ordering::SeqCst);
    }
}
impl server::Handler for Peer {
    type Error = russh::Error;
    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        self.observed.passwords.fetch_add(1, Ordering::SeqCst);
        Ok(if user == "fixture" && password == PASSWORD {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }
    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.observed.channels.fetch_add(1, Ordering::SeqCst);
        self.channels.push(channel);
        reply.accept().await;
        Ok(())
    }
    async fn pty_request(
        &mut self,
        id: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(id)
    }
    async fn shell_request(
        &mut self,
        id: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.observed.shells.fetch_add(1, Ordering::SeqCst);
        session.channel_success(id)?;
        session.data(id, b"native-loopback\r\n".to_vec())
    }
    async fn window_change_request(
        &mut self,
        _: ChannelId,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.observed.resizes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn data(
        &mut self,
        id: ChannelId,
        bytes: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.observed.input.lock().unwrap().push(bytes.to_vec());
        session.data(id, bytes.to_vec())
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        _: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(id)?;
        session.eof(id)?;
        session.close(id)
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        _: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        // A metadata response, not a running interpreter or Zsh integration acceptance.
        session.channel_success(id)?;
        session.data(id, b"/bin/zsh\n".to_vec())?;
        session.exit_status_request(id, 0)?;
        session.eof(id)?;
        session.close(id)
    }
}
struct Loopback {
    port: u16,
    config: Arc<Mutex<Arc<server::Config>>>,
    observed: Arc<Observed>,
    task: JoinHandle<()>,
}
impl Loopback {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = Arc::new(Mutex::new(fstty_broker::proxy::server_config().unwrap()));
        let current = config.clone();
        let observed = Arc::new(Observed::default());
        let counts = observed.clone();
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted=listener.accept()=>{
                        let (socket,_)=accepted.unwrap();
                        let config=current.lock().unwrap().clone();
                        counts.active.fetch_add(1, Ordering::SeqCst);
                        let peer = Peer { observed: counts.clone(), channels: vec![] };
                        connections.spawn(async move {
                            if let Ok(connection) = server::run_stream(config, socket, peer).await {
                                let _ = connection.await;
                            }
                        });
                    },
                    _=connections.join_next(), if !connections.is_empty()=>{},
                }
            }
        });
        Self {
            port,
            config,
            observed,
            task,
        }
    }
}
impl Drop for Loopback {
    fn drop(&mut self) {
        self.task.abort();
    }
}
struct Harness {
    host: NativeHost,
    services: RuntimeServices,
    id: String,
    directory: PathBuf,
    peer: Loopback,
}
impl Harness {
    async fn new(password: &str) -> Self {
        let peer = Loopback::start().await;
        let directory =
            std::env::temp_dir().join(format!("fstty-native-security-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        let mut services = RuntimeServices::new(directory.clone());
        services.credential_service = CredentialService::memory_for_test();
        let profile = services
            .session_service
            .lock()
            .await
            .create(
                CreateSessionPayload {
                    name: "isolated native SSH".into(),
                    host: "127.0.0.1".into(),
                    port: peer.port,
                    username: "fixture".into(),
                    group: String::new(),
                    tags: vec![],
                    auth: SessionAuthInput::Password,
                    credential: CredentialAction::Replace {
                        value: Zeroizing::new(password.into()),
                    },
                },
                &services.credential_service,
            )
            .await
            .unwrap();
        Self {
            host: NativeHost::from_services(services.clone()),
            services,
            id: profile.id,
            directory,
            peer,
        }
    }
    async fn open(
        &self,
    ) -> Result<(ConnectResult, tokio::sync::mpsc::Receiver<TerminalOutput>), AppError> {
        let (sender, receiver) = terminal_channel();
        self.host
            .open_ssh(&self.id, 100, 30, sender)
            .await
            .map(|result| (result, receiver))
    }
    async fn trust(&self) -> String {
        let (result, _) = self.open().await.unwrap();
        let challenge = match result {
            ConnectResult::HostKeyRequired { challenge } => challenge,
            other => panic!("expected host challenge, got {other:?}"),
        };
        assert_eq!(self.peer.observed.passwords.load(Ordering::SeqCst), 0);
        let stored = self
            .services
            .session_service
            .lock()
            .await
            .find(&self.id)
            .unwrap();
        self.services
            .connection_manager
            .trust_host_key(&stored, &challenge.challenge_id)
            .await
            .unwrap();
        challenge.challenge_id
    }
    async fn finish(self) {
        self.host.shutdown().await;
        let Self {
            host,
            services,
            directory,
            mut peer,
            ..
        } = self;
        drop(host);
        drop(services);
        eventually(|| peer.observed.active.load(Ordering::SeqCst) == 0).await;
        peer.task.abort();
        let _ = (&mut peer.task).await;
        drop(peer);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
async fn eventually(mut ready: impl FnMut() -> bool) {
    timeout(Duration::from_secs(3), async {
        while !ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn bytes(receiver: &mut tokio::sync::mpsc::Receiver<TerminalOutput>, want: &[u8]) {
    timeout(Duration::from_secs(3), async {
        let mut found = Vec::new();
        while !found.windows(want.len()).any(|w| w == want) {
            match receiver.recv().await.unwrap() {
                TerminalOutput::Data(b) => found.extend(b),
                other => panic!("output ended early: {other:?}"),
            }
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn native_password_proxy_sessions_preserve_trust_raw_io_and_cleanup() {
    timeout(Duration::from_secs(30), async {
        for socks in [false, true] {
            let h = Harness::new(PASSWORD).await;
            let (proxy, count, proxy_task) = proxy_fixture::tunnel(h.peer.port, socks).await;
            h.services
                .settings_service
                .lock()
                .unwrap()
                .set_proxy_settings(true, proxy.0)
                .unwrap();
            h.trust().await;
            let (result, mut output) = timeout(Duration::from_secs(4), h.open())
                .await
                .expect("explicit SFTP rejection must not wait for the initialization timeout")
                .unwrap();
            let connection = match result {
                ConnectResult::Connected { connection } => connection,
                other => panic!("expected connection: {other:?}"),
            };
            assert_eq!(connection.shell_name, Some(crate::models::ShellName::Zsh));
            assert!(!connection.sftp_available);
            bytes(&mut output, b"native-loopback\r\n").await;
            let raw = vec![0, 255, 27, 91, 77, 128, 129];
            h.host
                .write(&connection.connection_id, raw.clone())
                .await
                .unwrap();
            bytes(&mut output, &raw).await;
            eventually(|| {
                h.peer
                    .observed
                    .input
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|b| b == &raw)
            })
            .await;
            h.host
                .resize(&connection.connection_id, 120, 40)
                .await
                .unwrap();
            eventually(|| h.peer.observed.resizes.load(Ordering::SeqCst) > 0).await;
            let (a, b) = tokio::join!(
                h.host.close(&connection.connection_id),
                h.host.close(&connection.connection_id)
            );
            a.unwrap();
            b.unwrap();
            assert!(h
                .host
                .write(&connection.connection_id, b"late".to_vec())
                .await
                .is_err());
            assert_eq!(h.peer.observed.shells.load(Ordering::SeqCst), 1);
            assert_eq!(h.peer.observed.passwords.load(Ordering::SeqCst), 1);
            assert!(count.load(Ordering::SeqCst) >= 2);
            drop(output);
            h.finish().await;
            proxy_task.abort();
            let _ = proxy_task.await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn native_failed_password_and_changed_host_key_never_open_a_shell() {
    timeout(Duration::from_secs(20), async {
        let h = Harness::new("wrong-test-password").await;
        let challenge = h.trust().await;
        h.services.credential_service.delete(&h.id).await.unwrap();
        assert!(matches!(
            h.open().await.unwrap().0,
            ConnectResult::CredentialRequired { .. }
        ));
        assert_eq!(h.peer.observed.passwords.load(Ordering::SeqCst), 0);
        h.services
            .credential_service
            .set(&h.id, Zeroizing::new("wrong-test-password".into()))
            .await
            .unwrap();
        assert!(matches!(
            h.open().await,
            Err(AppError::AuthenticationRejected(_))
        ));
        let attempts = h.peer.observed.passwords.load(Ordering::SeqCst);
        assert!(attempts > 0);
        assert_eq!(h.peer.observed.shells.load(Ordering::SeqCst), 0);
        assert_eq!(h.peer.observed.channels.load(Ordering::SeqCst), 0);
        let known = std::fs::read(h.directory.join("known_hosts")).unwrap();
        *h.peer.config.lock().unwrap() = fstty_broker::proxy::server_config().unwrap();
        let (result, _) = h.open().await.unwrap();
        match result {
            ConnectResult::HostKeyChanged { change } => {
                assert_ne!(change.old_fingerprint, change.new_fingerprint)
            }
            other => panic!("expected host-key change: {other:?}"),
        };
        assert_eq!(h.peer.observed.passwords.load(Ordering::SeqCst), attempts);
        assert_eq!(h.peer.observed.shells.load(Ordering::SeqCst), 0);
        assert_eq!(
            std::fs::read(h.directory.join("known_hosts")).unwrap(),
            known
        );
        let stored = h.services.session_service.lock().await.find(&h.id).unwrap();
        assert!(h
            .services
            .connection_manager
            .trust_host_key(&stored, &challenge)
            .await
            .is_err());
        h.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_proxy_rejection_never_falls_back_to_direct_ssh() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    timeout(Duration::from_secs(20), async {
        let h = Harness::new(PASSWORD).await;
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = proxy.local_addr().unwrap();
        let target_port = h.peer.port;
        let rejecting = tokio::spawn(async move {
            let (mut stream, _) = proxy.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert!(request.len() < 4096);
                request.push(stream.read_u8().await.unwrap());
            }
            assert!(String::from_utf8(request)
                .unwrap()
                .starts_with(&format!("CONNECT 127.0.0.1:{target_port} HTTP/1.1")));
            stream
                .write_all(
                    b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n",
                )
                .await
                .unwrap();
        });
        h.services
            .settings_service
            .lock()
            .unwrap()
            .set_proxy_settings(true, format!("http://{address}"))
            .unwrap();
        assert!(matches!(h.open().await, Err(AppError::Connection(_))));
        rejecting.await.unwrap();
        assert_eq!(h.peer.observed.passwords.load(Ordering::SeqCst), 0);
        assert_eq!(h.peer.observed.channels.load(Ordering::SeqCst), 0);
        assert!(!h.directory.join("known_hosts").exists());
        // A failed attempt must release its cancellation slot; explicit retry can challenge safely.
        h.services
            .settings_service
            .lock()
            .unwrap()
            .set_proxy_settings(false, String::new())
            .unwrap();
        h.trust().await;
        h.finish().await;
    })
    .await
    .unwrap();
}
