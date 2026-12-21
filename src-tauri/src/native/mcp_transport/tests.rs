use super::*;
use crate::services::RuntimeServices;
use fstty_core::mcp_transport::Transport;
use fstty_core::mcp_transport::{Client, Outcome};
use std::{fs, path::PathBuf};
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("fstty-native-mcp-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[tokio::test]
async fn transport_patch_preserves_permissions_and_appearance_and_runtime_switch_failure_rolls_back(
) {
    let dir = Directory::new();
    let host = NativeHost::from_services(RuntimeServices::new(dir.0.clone()));
    host.save_appearance(fstty_core::appearance::Change::Size(22))
        .await
        .unwrap();
    let policies = fs::read(dir.0.join("mcp-command-policy.v1.db")).unwrap();
    Store::run(&host, Action::Stdio(true)).await.unwrap();
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = occupied.local_addr().unwrap().port();
    Store::run(&host, Action::Port(port)).await.unwrap();
    assert!(Store::run(&host, Action::Http(true)).await.is_err());
    let Outcome::Values(v) = Store::run(&host, Action::Read).await.unwrap() else {
        panic!()
    };
    assert!(v.stdio);
    assert!(!v.http);
    assert!(!v.running);
    assert_eq!(v.port, port);
    assert_eq!(host.settings().unwrap().terminal_font_size, 22);
    assert_eq!(
        fs::read(dir.0.join("mcp-command-policy.v1.db")).unwrap(),
        policies
    );
    assert!(Store::run(&host, Action::Port(0)).await.is_err());
}
#[tokio::test]
async fn real_http_start_rotate_config_and_stop_share_existing_runtime() {
    let dir = Directory::new();
    let host = NativeHost::from_services(RuntimeServices::new(dir.0.clone()));
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    Store::run(&host, Action::Port(port)).await.unwrap();
    Store::run(&host, Action::Http(true)).await.unwrap();
    assert_eq!(host.state.mcp_http_runtime.running_port().await, Some(port));
    let old = crate::mcp::get_http_token(&host.state)
        .await
        .unwrap()
        .unwrap();
    for i in 0..7 {
        let client = Client::from_index(i).unwrap();
        let Outcome::Preview(config) = Store::run(&host, Action::Preview(Transport::Http, client))
            .await
            .unwrap()
        else {
            panic!()
        };
        assert!(config.contains(old.as_str()));
        assert!(config.contains("<FSTTY_HOST_IP>"));
    }
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    assert!(
        Store::run(&host, Action::Port(occupied.local_addr().unwrap().port()))
            .await
            .is_err()
    );
    assert_eq!(host.state.mcp_http_runtime.running_port().await, Some(port));
    assert_eq!(host.settings().unwrap().mcp_http_port, port);
    assert!(
        tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .is_ok()
    );
    Store::run(&host, Action::Rotate).await.unwrap();
    assert_ne!(
        old.as_str(),
        crate::mcp::get_http_token(&host.state)
            .await
            .unwrap()
            .unwrap()
            .as_str()
    );
    host.shutdown().await;
    assert!(!host.state.mcp_http_runtime.is_running().await);
    host.start_mcp_http().await.unwrap();
    assert!(host.state.mcp_http_runtime.is_running().await);
    Store::run(&host, Action::Http(false)).await.unwrap();
    assert!(!host.state.mcp_http_runtime.is_running().await);
}
#[tokio::test]
async fn stdio_preview_never_prepares_or_replaces_runtime_and_uses_existing_formats() {
    let dir = Directory::new();
    let host = NativeHost::from_services(RuntimeServices::new(dir.0.clone()));
    assert!(
        Store::run(&host, Action::Preview(Transport::Stdio, Client::Codex))
            .await
            .is_err()
    );
    assert!(!dir.0.join("mcp-runtime").exists());
    fs::create_dir_all(dir.0.join("mcp-runtime")).unwrap();
    let path = dir.0.join("mcp-runtime/fstty-mcp.cmd");
    fs::write(&path, b"existing launcher").unwrap();
    assert!(
        Store::run(&host, Action::Preview(Transport::Stdio, Client::Codex))
            .await
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), b"existing launcher");
    assert_eq!(fs::read_dir(dir.0.join("mcp-runtime")).unwrap().count(), 1);
    let source = dir.0.join("fixture.exe");
    fs::write(&source, b"application fixture").unwrap();
    crate::mcp_runtime::prepare(&dir.0, &source).unwrap();
    let launcher = fs::read(&path).unwrap();
    for i in 0..7 {
        assert!(matches!(
            Store::run(
                &host,
                Action::Preview(Transport::Stdio, Client::from_index(i).unwrap())
            )
            .await,
            Ok(Outcome::Preview(_))
        ));
    }
    assert_eq!(fs::read(&path).unwrap(), launcher);
}

#[tokio::test]
async fn failed_settings_commit_keeps_memory_and_retry_merges_with_appearance() {
    let dir = Directory::new();
    let host = NativeHost::from_services(RuntimeServices::new(dir.0.clone()));
    Store::run(&host, Action::Stdio(false)).await.unwrap();
    let before = fs::read(dir.0.join("settings.v1.json")).unwrap();
    fs::create_dir(dir.0.join("settings.v1.json.tmp")).unwrap();
    assert!(Store::run(&host, Action::Stdio(true)).await.is_err());
    assert!(!host.settings().unwrap().mcp_enabled);
    assert_eq!(before, fs::read(dir.0.join("settings.v1.json")).unwrap());
    fs::remove_dir(dir.0.join("settings.v1.json.tmp")).unwrap();
    let (transport, appearance) = tokio::join!(
        Store::run(&host, Action::Stdio(true)),
        host.save_appearance(fstty_core::appearance::Change::Size(24))
    );
    transport.unwrap();
    appearance.unwrap();
    let disk = RuntimeServices::new(dir.0.clone());
    let saved = disk.settings_service.lock().unwrap().get();
    assert!(saved.mcp_enabled);
    assert_eq!(saved.terminal_font_size, 24);
}
