pub mod app_paths;
#[cfg(feature = "tauri-ui")]
mod commands;
mod entry;
mod event_sink;
#[cfg(feature = "tauri-ui")]
mod gui_events;
#[cfg(feature = "tauri-ui")]
mod gui_lifecycle;
#[cfg(feature = "tauri-ui")]
mod gui_startup;
pub mod installation;
pub mod local_agent_setup;
pub mod logging;
pub mod mcp;
mod mcp_command_policy;
mod mcp_runtime;
mod mcp_transfer;
mod models;
pub mod native;
pub mod services;
mod terminal_events;
#[cfg(all(windows, feature = "tauri-ui"))]
pub(crate) use entry::show_gui_error;
pub use entry::{run_local_terminal_host, run_mcp_stdio, ProcessEntry};
pub use event_sink::EventSink;
pub use services::RuntimeServices;

// Tauri command macros require their original crate-root lexical scope.
#[cfg(feature = "tauri-ui")]
include!("tauri_app.rs");
