//! FsTTY business/security adapter. The SDK never owns a remote or local host.
use crate::runtime::{Host, Open, Opened};
use fstty_backend::native::{ConnectResult, NativeHost, TerminalOutputSender};
use slint_term::core::TerminalSize;
use slint_term_transport::async_trait;
use std::io;
use uuid::Uuid;

#[async_trait]
impl Host for NativeHost {
    fn report_terminal_error(&self, terminal: Uuid, message: &str) {
        NativeHost::report_terminal_error(self, &terminal.to_string(), message);
    }
    async fn open(
        &self,
        target: Open,
        runtime: Uuid,
        output: TerminalOutputSender,
    ) -> io::Result<Opened> {
        let (connection, title) = match target {
            Open::Ssh(id) => match self
                .open_ssh(&id, 100, 30, output)
                .await
                .map_err(io::Error::other)?
            {
                ConnectResult::Connected { connection } => (connection, "SSH".into()),
                ConnectResult::HostKeyRequired { .. } | ConnectResult::HostKeyChanged { .. } => {
                    return Err(io::Error::other("请先在编辑终端窗口核对主机指纹"))
                }
                ConnectResult::CredentialRequired { .. } => {
                    return Err(io::Error::other("请先通过安全确认窗口配置凭据"))
                }
            },
            Open::Local(session) | Open::Quick(session) => {
                let title = session.name.clone();
                (
                    self.open_local(session, runtime.to_string(), output)
                        .await
                        .map_err(io::Error::other)?,
                    title,
                )
            }
        };
        let local_token = connection.local.as_ref().and_then(|local| {
            local
                .highlight
                .as_ref()
                .map(|info| info.token.clone())
                .or_else(|| local.history.as_ref().map(|info| info.token.clone()))
                .or_else(|| local.commands.as_ref().map(|info| info.token.clone()))
        });
        let remote = connection
            .local
            .is_none()
            .then(|| crate::runtime::RemoteMetadata {
                home_path: connection.home_path.clone(),
                shell_name: connection.shell_name,
            });
        Ok(Opened {
            remote,
            connection: connection.connection_id,
            title,
            local_token,
            local: connection.local.is_some(),
        })
    }
    async fn write(&self, id: &str, bytes: Vec<u8>) -> io::Result<()> {
        NativeHost::write(self, id, bytes)
            .await
            .map_err(io::Error::other)
    }
    async fn resize(&self, id: &str, size: TerminalSize) -> io::Result<()> {
        NativeHost::resize(self, id, size.cols().into(), size.rows().into())
            .await
            .map_err(io::Error::other)
    }
    async fn close(&self, id: &str) -> io::Result<()> {
        NativeHost::close(self, id).await.map_err(io::Error::other)
    }
    async fn shutdown(&self) {
        NativeHost::shutdown(self).await;
    }
    async fn record_command(&self, command: String) -> io::Result<()> {
        self.record_remote_command(command)
            .await
            .map_err(io::Error::other)
    }
}

#[cfg(test)]
mod service_tests {
    use super::*;
    #[tokio::test]
    async fn injected_business_graph_shares_confirmed_settings_and_history_without_a_gui() {
        let directory =
            std::env::temp_dir().join(format!("fstty-native-service-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        let services = fstty_backend::RuntimeServices::new(directory.clone());
        let host = NativeHost::from_services(services.clone());
        services
            .settings_service
            .lock()
            .unwrap()
            .set_proxy_address("http://127.0.0.1:7897".into())
            .unwrap();
        host.save_appearance(fstty_core::appearance::Change::Size(22))
            .await
            .unwrap();
        let settings = services.settings_service.lock().unwrap().get();
        assert_eq!(settings.terminal_font_size, 22);
        assert_eq!(settings.proxy_address, "http://127.0.0.1:7897");
        assert_eq!(host.settings().unwrap().terminal_font_size, 22);
        host.record_command("echo shared core".into())
            .await
            .unwrap();
        let stats = host
            .manage_command_history(fstty_core::history_management::Action::Load)
            .await
            .unwrap();
        assert_eq!(stats.settings.entry_count, 1);
        services
            .settings_service
            .lock()
            .unwrap()
            .set_terminal_font_size(24)
            .unwrap();
        assert_eq!(host.settings().unwrap().terminal_font_size, 24);
        drop(host);
        drop(services);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
