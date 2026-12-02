use super::*;
use russh::{server, ChannelId};
use tokio_util::sync::CancellationToken;

struct Peer {
    early_sftp: bool,
    channels: Vec<russh::Channel<server::Msg>>,
    input: mpsc::UnboundedSender<Vec<u8>>,
    flood: CancellationToken,
}

impl server::Handler for Peer {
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
        session.channel_success(id)?;
        session.data(id, b"native>\x00\xff".to_vec())?;
        let handle = session.handle();
        let flood = self.flood.clone();
        tokio::spawn(async move {
            flood.cancelled().await;
            for _ in 0..256 {
                if handle.data(id, vec![b'x'; 16 * 1024]).await.is_err() {
                    break;
                }
            }
        });
        Ok(())
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        _: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.early_sftp {
            session.data(id, vec![0, 0, 0, 5, 2, 0, 0, 0, 3])?;
            return session.channel_success(id);
        }
        session.channel_failure(id)?;
        session.close(id)
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        _: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(id)?;
        session.data(id, b"/bin/bash\n".to_vec())?;
        session.exit_status_request(id, 0)?;
        session.close(id)
    }
    async fn data(
        &mut self,
        _: ChannelId,
        bytes: &[u8],
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let _ = self.input.send(bytes.to_vec());
        Ok(())
    }
}

#[tokio::test]
async fn native_ssh_preserves_binary_and_closes_with_a_full_output_queue() {
    time::timeout(Duration::from_secs(15), async {
        let directory = std::env::temp_dir().join(format!("fstty-native-{}", Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let config = fstty_broker::proxy::server_config().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        learn_known_hosts_path(
            "127.0.0.1",
            address.port(),
            config.keys[0].public_key(),
            directory.join("known_hosts"),
        )
        .unwrap();
        let (input, mut received) = mpsc::unbounded_channel();
        let flood = CancellationToken::new();
        let peer = Peer {
            early_sftp: false,
            channels: vec![],
            input,
            flood: flood.clone(),
        };
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            if let Ok(session) = server::run_stream(config, socket, peer).await {
                let _ = session.await;
            }
        });
        let session = StoredSession {
            id: Uuid::new_v4().to_string(),
            name: "fixture".into(),
            host: "127.0.0.1".into(),
            port: address.port(),
            username: "fixture".into(),
            group: String::new(),
            tags: vec![],
            auth: crate::models::SessionAuth::Password,
            login_save_prompted: false,
        };
        let manager = ConnectionManager::new(&directory);
        let (output, mut bytes) = fstty_core::terminal_channel();
        let connection = match manager
            .connect(
                session,
                100,
                30,
                output,
                &CredentialService::memory_for_test(),
                None,
            )
            .await
            .unwrap()
        {
            ConnectResult::Connected { connection } => connection.connection_id,
            other => panic!("unexpected connection result: {other:?}"),
        };
        match bytes.recv().await.unwrap() {
            fstty_core::TerminalOutput::Data(bytes) => assert_eq!(bytes, b"native>\x00\xff"),
            event => panic!("unexpected output: {event:?}"),
        }
        let input = vec![0, 255, 27, 91, 77, 0x80, 0x81];
        manager
            .write_terminal_bytes(&connection, input.clone())
            .await
            .unwrap();
        assert_eq!(received.recv().await.unwrap(), input);
        flood.cancel();
        while bytes.len() < fstty_core::TERMINAL_QUEUE_FRAMES {
            tokio::task::yield_now().await;
        }
        time::timeout(Duration::from_secs(2), async {
            let (first, second) = tokio::join!(
                manager.disconnect(&connection),
                manager.disconnect(&connection)
            );
            first.unwrap();
            second.unwrap();
        })
        .await
        .unwrap();
        assert!(manager.entry(&connection).await.is_err());
        server.abort();
        std::fs::remove_dir_all(directory).unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shutdown_cancels_all_pending_native_connection_attempts() {
    let directory = std::env::temp_dir().join(format!("fstty-native-shutdown-{}", Uuid::new_v4()));
    std::fs::create_dir(&directory).unwrap();
    let manager = ConnectionManager::new(&directory);
    let first = manager
        .begin_connection_attempt(&Uuid::new_v4().to_string())
        .await;
    let second = manager
        .begin_connection_attempt(&Uuid::new_v4().to_string())
        .await;
    manager.shutdown().await;
    assert!(first.cancelled.load(Ordering::Acquire));
    assert!(second.cancelled.load(Ordering::Acquire));
    drop(manager);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn sftp_startup_bytes_before_success_are_preserved() {
    time::timeout(Duration::from_secs(10), async {
        let directory = std::env::temp_dir().join(format!("fstty-sftp-early-{}", Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let config = fstty_broker::proxy::server_config().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        learn_known_hosts_path(
            "127.0.0.1",
            address.port(),
            config.keys[0].public_key(),
            directory.join("known_hosts"),
        )
        .unwrap();
        let (input, mut received) = mpsc::unbounded_channel();
        let peer = Peer {
            early_sftp: true,
            channels: vec![],
            input,
            flood: CancellationToken::new(),
        };
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            if let Ok(connection) = server::run_stream(config, socket, peer).await {
                let _ = connection.await;
            }
        });
        let stored = StoredSession {
            id: Uuid::new_v4().to_string(),
            name: "early-sftp".into(),
            host: "127.0.0.1".into(),
            port: address.port(),
            username: "fixture".into(),
            group: String::new(),
            tags: vec![],
            auth: crate::models::SessionAuth::Password,
            login_save_prompted: false,
        };
        let manager = ConnectionManager::new(&directory);
        let mut client = manager
            .open_transport(&stored)
            .await
            .unwrap_or_else(|_| panic!("loopback connect failed"));
        assert!(client.authenticate_none("fixture").await.unwrap().success());
        let sftp = time::timeout(Duration::from_secs(3), open_sftp_with_handle(&mut client))
            .await
            .unwrap()
            .unwrap();
        let mut init = Vec::new();
        while init.len() < 9 {
            init.extend(received.recv().await.unwrap());
        }
        assert_eq!(&init[..9], &[0, 0, 0, 5, 1, 0, 0, 0, 3]);
        drop(sftp);
        client
            .disconnect(Disconnect::ByApplication, "", "")
            .await
            .unwrap();
        server.abort();
        let _ = server.await;
        drop(client);
        drop(manager);
        std::fs::remove_dir_all(directory).unwrap();
    })
    .await
    .unwrap();
}
