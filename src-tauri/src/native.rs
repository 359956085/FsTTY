//! Native host facade. Transport and security stay in the existing services.
mod agent_setup;
mod credentials;
mod desktop;
mod device;
mod files;
mod general;
mod installation;
mod instance;
mod mcp_permissions;
mod mcp_transport;
mod policy_files;
mod startup;
mod tray;
#[cfg(windows)]
pub mod updates;
pub use crate::models::{
    AppError, AppSettings, ConnectResult, LocalSession, LocalShell, SshConnection,
    WorkspaceSession, WorkspaceSessionGroup,
};
use crate::services::RuntimeServices;
pub use fstty_core::{terminal_channel, TerminalOutput, TerminalOutputSender};
pub use instance::DesktopInstance;
pub use startup::InstalledDesktop;
use std::path::PathBuf;
pub use tray::{NativeTray, TrayEvent};

#[derive(Clone)]
pub struct NativeHost {
    state: RuntimeServices,
    installed: Option<InstalledDesktop>,
}

impl NativeHost {
    /// Configure an explicitly opted-in diagnostic process before creating threads.
    /// The child Host inherits this private selector; no settings or IPC format changes.
    #[cfg(all(windows, feature = "native-runtime-probe"))]
    pub fn configure_git_runtime_probe(root: Option<&std::path::Path>) -> Result<(), String> {
        crate::services::local_terminal_service::configure_git_runtime_probe(root)
    }

    /// Inject an existing business graph; no GUI, logger reset or duplicate stores.
    pub fn from_services(state: RuntimeServices) -> Self {
        Self {
            state,
            installed: None,
        }
    }
    pub fn new(directory: PathBuf) -> Result<Self, AppError> {
        let logs = directory.join("logs");
        crate::logging::prepare_log_directory(&directory, &logs).map_err(AppError::Internal)?;
        crate::logging::init_stdio(logs).map_err(AppError::Internal)?;
        Ok(Self::from_services(RuntimeServices::new(directory)))
    }

    /// A second service graph with dedicated data, sharing this process's initialized logger.
    /// Does not reconfigure global logging or share local-history stores.
    pub fn with_isolated_data(&self, directory: PathBuf) -> Self {
        Self::from_services(RuntimeServices::new(directory))
    }

    pub async fn desktop_action(
        &self,
        request: fstty_core::desktop_actions::Request,
    ) -> Result<fstty_core::desktop_actions::Outcome, AppError> {
        desktop::perform(request, self.state.log_directory.clone()).await
    }

    pub fn lightweight_preferences(&self) -> Result<(bool, bool), AppError> {
        self.state.lightweight_mode_service.native_preferences()
    }
    pub async fn save_lightweight_preferences(
        &self,
        active: bool,
        suppress: bool,
    ) -> Result<(), AppError> {
        let service = self.state.lightweight_mode_service.clone();
        tokio::task::spawn_blocking(move || service.native_save_preferences(active, suppress))
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?
    }
    pub fn settings(&self) -> Result<AppSettings, AppError> {
        self.state
            .settings_service
            .lock()
            .map(|service| service.get())
            .map_err(|_| AppError::Internal("设置服务不可用".into()))
    }

    pub fn system_uses_dark_theme(&self) -> bool {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Registry::{
                RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
            };
            let key: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let name: Vec<u16> = "AppsUseLightTheme".encode_utf16().chain(Some(0)).collect();
            let mut value = 1_u32;
            let mut size = 4_u32;
            unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    RRF_RT_REG_DWORD,
                    std::ptr::null_mut(),
                    (&mut value as *mut u32).cast(),
                    &mut size,
                ) == 0
                    && value == 0
            }
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub async fn save_appearance(
        &self,
        change: fstty_core::appearance::Change,
    ) -> Result<(), AppError> {
        let settings = self.state.settings_service.clone();
        let result = tokio::task::spawn_blocking(move || {
            let mut service = settings
                .lock()
                .map_err(|_| AppError::Internal("设置服务不可用".into()))?;
            use fstty_core::appearance::Change;
            match change {
                Change::Theme(value) => service.set_theme(value),
                Change::Font(value) => service.set_font_family(value),
                Change::Size(value) => service.set_terminal_font_size(value),
                Change::Colors(value) => service.set_terminal_color_scheme(value),
            }
            .map(|_| ())
        })
        .await
        .map_err(|error| AppError::Internal(error.to_string()))?;
        if let Err(error) = &result {
            log::error!("native appearance save failed: {error}");
        }
        result
    }

    pub async fn save_shortcuts(
        &self,
        shortcuts: crate::models::ShortcutSettings,
    ) -> Result<(), AppError> {
        let settings = self.state.settings_service.clone();
        let result = tokio::task::spawn_blocking(move || {
            settings
                .lock()
                .map_err(|_| AppError::Internal("设置服务不可用".into()))?
                .update_shortcut_settings(shortcuts)
                .map(|_| ())
        })
        .await
        .map_err(|error| AppError::Internal(error.to_string()))?;
        if let Err(error) = &result {
            log::error!("native shortcut save failed: {error}");
        }
        result
    }
    pub fn workspace_preferences(
        &self,
    ) -> Result<fstty_core::catalogue::preferences::Preferences, AppError> {
        fstty_core::catalogue::preferences::load(&self.state.app_data_directory)
    }
    pub async fn save_workspace_preferences(
        &self,
        value: fstty_core::catalogue::preferences::Preferences,
    ) -> Result<(), AppError> {
        let directory = self.state.app_data_directory.clone();
        tokio::task::spawn_blocking(move || {
            fstty_core::catalogue::preferences::save(
                &directory,
                value,
                crate::mcp_runtime::replace_file,
            )
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
    }

    pub fn native_layout(&self) -> Result<fstty_core::workspace_state::Preferences, AppError> {
        fstty_core::workspace_state::load(&self.state.app_data_directory)
    }
    pub async fn save_native_layout(
        &self,
        value: fstty_core::workspace_state::Preferences,
    ) -> Result<(), AppError> {
        let directory = self.state.app_data_directory.clone();
        tokio::task::spawn_blocking(move || {
            fstty_core::workspace_state::save(&directory, value, crate::mcp_runtime::replace_file)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
    }
    pub fn window_preferences(
        &self,
    ) -> Result<fstty_core::window_preferences::Preferences, AppError> {
        fstty_core::window_preferences::load(&self.state.app_data_directory)
    }
    pub async fn save_window_preferences(
        &self,
        value: fstty_core::window_preferences::Preferences,
    ) -> Result<(), AppError> {
        let directory = self.state.app_data_directory.clone();
        tokio::task::spawn_blocking(move || {
            fstty_core::window_preferences::save(
                &directory,
                value,
                crate::mcp_runtime::replace_file,
            )
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
    }
    pub async fn manage_command_history(
        &self,
        action: fstty_core::history_management::Action,
    ) -> Result<fstty_core::history_management::Outcome, AppError> {
        let history = self.state.command_history_service.clone();
        tokio::task::spawn_blocking(move || {
            use fstty_core::history_management::{Action, Outcome};
            let mut service = history
                .lock()
                .map_err(|_| AppError::Internal("命令历史服务不可用".into()))?;
            let imported = match action {
                Action::Load => None,
                Action::Deduplicate(enabled) => {
                    service.update_deduplication(enabled)?;
                    None
                }
                Action::Clear => {
                    service.clear()?;
                    None
                }
                Action::Import(path) => Some(service.import(std::path::Path::new(&path))?),
                Action::Export(path) => {
                    service.export(std::path::Path::new(&path))?;
                    None
                }
            };
            Ok(Outcome {
                settings: service.settings()?,
                imported,
            })
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
    }
    pub async fn sessions(&self) -> Result<Vec<WorkspaceSessionGroup>, AppError> {
        self.state
            .session_service
            .lock()
            .await
            .list_workspace(&self.state.credential_service)
            .await
    }

    pub async fn group_sources(&self, group: &str) -> Result<Vec<String>, AppError> {
        let service = self.state.session_service.lock().await;
        let ids = service.workspace_ids_in_group(group)?;
        Ok(ids
            .into_iter()
            .map(|id| {
                if service.find_local(&id).is_ok() {
                    format!("local:{id}")
                } else {
                    format!("ssh:{id}")
                }
            })
            .collect())
    }
    /// Internal native entry: delegate validation, credential approval and commits to existing services.
    pub async fn mutate_session(
        &self,
        action: fstty_core::session_editor::Action,
    ) -> Result<fstty_core::session_editor::Change, AppError> {
        use crate::models::{
            CreateSessionPayload, CredentialAction, PrivateKeyMaterialAction, PrivateKeySource,
            SessionAuthInput, UpdateSessionPayload,
        };
        use fstty_core::session_editor::{Action, Change, Kind};
        let mut change = Change {
            key: String::new(),
            created: false,
            deleted: false,
            invalidated: false,
            saved: None,
            removed_keys: vec![],
            renamed_group: None,
        };
        match action {
            Action::Save(draft) => {
                draft.validate()?;
                change.created = draft.id.is_none();
                if draft.kind != Kind::Ssh {
                    let saved = self
                        .state
                        .session_service
                        .lock()
                        .await
                        .save_local(draft.local_payload()?)?;
                    change.key = format!("local:{}", saved.id);
                    change.saved = Some(WorkspaceSession::Local(saved));
                } else {
                    let name = if draft.name.trim().is_empty() {
                        draft.host.trim().into()
                    } else {
                        draft.name.trim().into()
                    };
                    let auth = if draft.private_key {
                        SessionAuthInput::PrivateKey {
                            source: PrivateKeySource::Inline,
                            path: None,
                            material: Some(PrivateKeyMaterialAction::Preserve),
                        }
                    } else {
                        SessionAuthInput::Password
                    };
                    let port = draft
                        .port
                        .trim()
                        .parse()
                        .map_err(|_| AppError::Validation("端口无效".into()))?;
                    let mut service = self.state.session_service.lock().await;
                    let saved = if let Some(id) = draft.id {
                        let (profile, invalidated) = service
                            .update(
                                UpdateSessionPayload {
                                    id,
                                    name,
                                    host: draft.host,
                                    port,
                                    username: draft.username,
                                    group: draft.group,
                                    tags: draft.tags,
                                    auth,
                                    credential: CredentialAction::Preserve,
                                },
                                &self.state.credential_service,
                            )
                            .await?;
                        change.invalidated = invalidated;
                        profile
                    } else {
                        service
                            .create(
                                CreateSessionPayload {
                                    name,
                                    host: draft.host,
                                    port,
                                    username: draft.username,
                                    group: draft.group,
                                    tags: draft.tags,
                                    auth,
                                    credential: CredentialAction::Preserve,
                                },
                                &self.state.credential_service,
                            )
                            .await?
                    };
                    drop(service);
                    if change.invalidated {
                        self.state
                            .connection_manager
                            .disconnect_session(&saved.id)
                            .await;
                    }
                    change.key = format!("ssh:{}", saved.id);
                    change.saved = Some(WorkspaceSession::Ssh(saved));
                }
            }
            Action::Delete(key) => {
                let (kind, id) = key
                    .split_once(':')
                    .ok_or_else(|| AppError::Validation("会话标识无效".into()))?;
                if kind == "local" {
                    self.state.session_service.lock().await.delete_local(id)?;
                    self.state.local_terminal_service.stop_session(id);
                } else if kind == "ssh" {
                    self.state.session_service.lock().await.find(id)?;
                    self.state.connection_manager.disconnect_session(id).await;
                    self.state
                        .session_service
                        .lock()
                        .await
                        .delete(id, &self.state.credential_service)
                        .await?;
                } else {
                    return Err(AppError::Validation("会话类型无效".into()));
                }
                change.key = key;
                change.deleted = true;
            }
            Action::Verify(key) => {
                let id = key
                    .strip_prefix("ssh:")
                    .ok_or_else(|| AppError::Validation("不是 SSH 会话".into()))?;
                let session = self.state.session_service.lock().await.find(id)?;
                self.state
                    .connection_manager
                    .forget_host_key(&session)
                    .await?;
                change.key = key;
            }
            Action::Credentials(key) => {
                let id = key
                    .strip_prefix("ssh:")
                    .ok_or_else(|| AppError::Validation("不是 SSH 会话".into()))?;
                #[cfg(all(windows, not(test)))]
                {
                    let saved = self
                        .state
                        .session_service
                        .lock()
                        .await
                        .manage_broker_credential(id)
                        .await?;
                    self.state.connection_manager.disconnect_session(id).await;
                    change.saved = Some(WorkspaceSession::Ssh(saved));
                    change.invalidated = true;
                }
                #[cfg(any(not(windows), test))]
                {
                    let _ = id;
                    return Err(AppError::Validation(
                        "仅 Windows 服务模式支持安全窗口".into(),
                    ));
                }
                #[cfg(all(windows, not(test)))]
                {
                    change.key = key;
                }
            }
            Action::RenameGroup { group, new_name } => {
                crate::services::group_actions::rename(&self.state, &group, &new_name).await?;
                change.key = format!("group:{}", new_name.trim());
                change.renamed_group = Some((group, new_name.trim().into()));
            }
            Action::DeleteGroup { group, members } => {
                let deleted = crate::services::group_actions::delete_expected(
                    &self.state,
                    &group,
                    Some(&members),
                )
                .await?;
                change.key = format!("group:{group}");
                change.deleted = true;
                change.removed_keys = deleted.keys;
            }
            Action::ReorderGroup { group, index } => {
                self.state
                    .session_service
                    .lock()
                    .await
                    .reorder_workspace_group(&group, index)?;
                change.key = format!("group:{group}");
            }
            Action::ReorderSession { key, group, index } => {
                let (_, id) = key
                    .split_once(':')
                    .ok_or_else(|| AppError::Validation("会话标识无效".into()))?;
                self.state
                    .session_service
                    .lock()
                    .await
                    .reorder_workspace_session(id, &group, index)?;
                change.key = key;
            }
            Action::Refresh => return Err(AppError::Validation("刷新不属于写操作".into())),
        }
        Ok(change)
    }

    pub async fn open_ssh(
        &self,
        id: &str,
        columns: u32,
        rows: u32,
        output: TerminalOutputSender,
    ) -> Result<ConnectResult, AppError> {
        #[cfg(all(windows, not(test)))]
        self.state
            .session_service
            .lock()
            .await
            .migrate_to_broker(id)
            .await?;
        let session = self.state.session_service.lock().await.find(id)?;
        self.state
            .connection_manager
            .connect(
                session,
                columns,
                rows,
                output,
                &self.state.credential_service,
                None,
            )
            .await
    }

    pub async fn open_local(
        &self,
        session: LocalSession,
        runtime_id: String,
        output: TerminalOutputSender,
    ) -> Result<SshConnection, AppError> {
        let highlight = self
            .state
            .settings_service
            .lock()
            .map_err(|_| AppError::Internal("设置服务不可用".into()))?
            .get()
            .local_terminal_highlight_enabled;
        self.state
            .local_terminal_service
            .start(
                session,
                runtime_id,
                uuid::Uuid::new_v4().to_string(),
                100,
                30,
                None,
                output,
                highlight,
            )
            .await
    }

    pub async fn write(&self, id: &str, bytes: Vec<u8>) -> Result<(), AppError> {
        if self.state.local_terminal_service.contains(id) {
            self.state
                .local_terminal_service
                .write_bytes(id, bytes)
                .await
        } else {
            self.state
                .connection_manager
                .write_terminal_bytes(id, bytes)
                .await
        }
    }

    pub async fn resize(&self, id: &str, columns: u32, rows: u32) -> Result<(), AppError> {
        if self.state.local_terminal_service.contains(id) {
            self.state
                .local_terminal_service
                .resize(id, columns, rows)
                .await
        } else {
            self.state
                .connection_manager
                .resize_terminal(id, columns, rows)
                .await
        }
    }

    pub async fn close(&self, id: &str) -> Result<(), AppError> {
        if self.state.local_terminal_service.contains(id) {
            self.state.local_terminal_service.stop_and_wait(id).await
        } else {
            self.state.connection_manager.disconnect(id).await
        }
    }

    /// Read-only native GUI browse, using an already-open SSH connection.
    /// This does not connect, obtain credentials, or bypass the SFTP path/type checks.
    pub async fn read_remote_directory(
        &self,
        connection: &str,
        path: &str,
    ) -> Result<fstty_core::remote_browser::Directory, AppError> {
        self.state
            .connection_manager
            .browse_directory(connection, path)
            .await
    }

    /// Read-only GUI history query, sharing the existing database and pagination contract.
    pub async fn list_command_history(
        &self,
        query: String,
        before: Option<String>,
    ) -> Result<crate::models::CommandHistoryPage, AppError> {
        let history = self.state.command_history_service.clone();
        tokio::task::spawn_blocking(move || {
            history
                .lock()
                .map_err(|_| AppError::Internal("命令历史服务不可用".into()))?
                .list(&query, before.as_deref())
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
    }

    /// Local history is recorded by the Host's structured messages, never twice via OSC.
    pub async fn record_remote_command(&self, command: String) -> Result<(), AppError> {
        let history = self.state.command_history_service.clone();
        tokio::task::spawn_blocking(move || {
            history
                .lock()
                .map_err(|_| AppError::Internal("命令历史服务不可用".into()))?
                .add(&command)
        })
        .await
        .map_err(|error| AppError::Internal(error.to_string()))?
    }

    pub fn report_terminal_error(&self, terminal: &str, message: &str) {
        log::error!("native terminal {terminal}: {message}");
    }

    pub async fn shutdown(&self) {
        self.state.mcp_http_runtime.stop().await;
        let local = self.state.local_terminal_service.connection_ids();
        self.state.local_terminal_service.shutdown();
        for id in local {
            if let Err(error) = self.state.local_terminal_service.stop_and_wait(&id).await {
                log::error!("local terminal cleanup failed: {error}");
            }
        }
        self.state.connection_manager.shutdown().await;
        self.state
            .local_terminal_service
            .drain_command_history()
            .await;
    }
}

impl fstty_core::remote_browser::Store for NativeHost {
    fn list(
        &self,
        target: fstty_core::remote_browser::Target,
        path: String,
    ) -> fstty_core::remote_browser::DirectoryFuture<'_> {
        Box::pin(async move { self.read_remote_directory(&target.connection, &path).await })
    }
}

#[cfg(test)]
mod security_tests;
