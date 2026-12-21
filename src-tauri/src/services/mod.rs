#[cfg(feature = "tauri-ui")]
mod app_update_service;
mod autostart_service;
#[cfg(all(windows, not(test)))]
pub(crate) mod broker_service;
mod command_history_service;
mod connection_manager;
mod connection_paths;
pub(crate) mod credential_management;
mod credential_service;
mod device_metrics_service;
mod device_service;
pub mod group_actions;
mod lightweight_mode_service;
pub mod local_files;
pub(crate) mod local_terminal_service;
mod mcp_command_policy_service;
mod mcp_support_service;
mod session_service;
mod session_structure;
mod settings_service;
mod transfer_job_service;
#[cfg(any(windows, feature = "tauri-ui"))]
pub(crate) mod update_policy;

#[cfg(feature = "tauri-ui")]
pub use app_update_service::AppUpdateService;
pub use autostart_service::AutostartService;
pub use connection_manager::{ConnectionManager, OneTimeLogin};
pub use credential_service::CredentialService;
pub use device_service::DeviceService;
pub use lightweight_mode_service::LightweightModeService;
pub use local_terminal_service::LocalTerminalService;
pub use mcp_command_policy_service::McpCommandPolicyService;
pub use mcp_support_service::{McpAuditService, McpOperationLock, McpOperationLockService};
pub use session_service::SessionService;
pub use settings_service::SettingsService;
pub use transfer_job_service::TransferJobService;

pub use command_history_service::CommandHistoryService;
mod runtime_state;
pub use runtime_state::RuntimeServices;
#[cfg(feature = "tauri-ui")]
mod gui_state;
#[cfg(feature = "tauri-ui")]
pub use gui_state::AppState;
#[cfg(not(feature = "tauri-ui"))]
pub type AppState = RuntimeServices;

pub(crate) mod mcp_client_config;

pub(crate) mod mcp_transport;
