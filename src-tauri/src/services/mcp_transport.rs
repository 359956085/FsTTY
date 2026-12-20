//! Shared transport transaction, independent of GUI framework.
use crate::{
    models::{AppError, AppSettings},
    services::RuntimeServices,
};
use fstty_core::mcp_transport::{Action, Outcome, Transport, Values};
fn settings(state: &RuntimeServices) -> Result<AppSettings, AppError> {
    Ok(state
        .settings_service
        .lock()
        .map_err(|_| AppError::Internal("Settings unavailable / 设置服务不可用".into()))?
        .get())
}
pub(crate) async fn snapshot(state: &RuntimeServices) -> Result<Values, AppError> {
    let s = settings(state)?;
    let port = state.mcp_http_runtime.running_port().await;
    Ok(Values {
        stdio: s.mcp_enabled,
        http: s.mcp_http_enabled,
        port: s.mcp_http_port,
        running: port.is_some(),
        running_port: port,
    })
}
async fn start_http(state: &RuntimeServices, s: &AppSettings) -> Result<(), AppError> {
    let token = crate::mcp::get_or_create_http_token(state).await?;
    state
        .mcp_http_runtime
        .start(state.clone(), s.mcp_http_port, token.to_string())
        .await
}

pub(crate) async fn start_saved(state: &RuntimeServices) -> Result<(), AppError> {
    let _lock = state.mcp_configuration_lock.lock().await;
    let s = settings(state)?;
    if s.mcp_http_enabled {
        start_http(state, &s).await?;
    }
    Ok(())
}
async fn commit_locked(
    state: &RuntimeServices,
    previous: AppSettings,
    next: AppSettings,
    sync_http: bool,
) -> Result<AppSettings, AppError> {
    let services = state.clone();
    let (stdio, http, port) = (next.mcp_enabled, next.mcp_http_enabled, next.mcp_http_port);
    tokio::task::spawn_blocking(move || {
        services
            .settings_service
            .lock()
            .map_err(|_| AppError::Internal("Settings unavailable".into()))?
            .update_mcp_transport(stdio, http, port)
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;
    if sync_http {
        let result = if next.mcp_http_enabled {
            start_http(state, &next).await
        } else {
            state.mcp_http_runtime.stop().await;
            Ok(())
        };
        if let Err(error) = result {
            let services = state.clone();
            let restored = tokio::task::spawn_blocking(move || {
                services
                    .settings_service
                    .lock()
                    .map_err(|_| AppError::Internal("Settings unavailable".into()))?
                    .update_mcp_transport(
                        previous.mcp_enabled,
                        previous.mcp_http_enabled,
                        previous.mcp_http_port,
                    )
            })
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?;
            return match restored{Ok(_)=>Err(error),Err(rollback)=>Err(AppError::Internal(format!("MCP transition failed: {error}; settings rollback unconfirmed: {rollback} / 设置回滚未确认")))};
        }
    }
    settings(state)
}
#[cfg(feature = "tauri-ui")]
pub(crate) async fn replace_locked(
    state: &RuntimeServices,
    stdio: bool,
    http: bool,
    port: u16,
) -> Result<AppSettings, AppError> {
    let previous = settings(state)?;
    let mut next = previous.clone();
    next.mcp_enabled = stdio;
    next.mcp_http_enabled = http;
    next.mcp_http_port = port;
    commit_locked(state, previous, next, true).await
}
pub(crate) async fn perform(state: &RuntimeServices, action: Action) -> Result<Outcome, AppError> {
    let _configuration = state.mcp_configuration_lock.lock().await;
    match action {
        Action::Read => {}
        Action::Preview(transport, client) => {
            let s = settings(state)?;
            let text = match transport {
                Transport::Http => {
                    let token = crate::mcp::get_or_create_http_token(state).await?;
                    crate::services::mcp_client_config::build_mcp_http_client_config(
                        s.mcp_http_port,
                        token.as_str(),
                        client,
                    )?
                }
                Transport::Stdio => {
                    let dir = state.app_data_directory.clone();
                    tokio::task::spawn_blocking(move||{
      if !dir.join("mcp-runtime/fstty-mcp.cmd").is_file(){return Err(AppError::Validation("No prepared STDIO runtime. Use the existing desktop app to prepare it; this native preview does not replace installed runtimes / 尚无已准备的 STDIO 运行时。请使用现有桌面版准备；原生预览不替换已安装运行时".into()));}
      crate::services::mcp_client_config::build_mcp_stdio_client_config(&crate::mcp_runtime::launch_spec(&dir),client)
    }).await.map_err(|e|AppError::Internal(e.to_string()))??
                }
            };
            return Ok(Outcome::Preview(text));
        }
        Action::Rotate => {
            let s = settings(state)?;
            let token = crate::mcp::rotate_http_token(state).await?;
            if s.mcp_http_enabled {
                state
                    .mcp_http_runtime
                    .start(state.clone(), s.mcp_http_port, token.to_string())
                    .await?;
            }
        }
        patch => {
            let previous = settings(state)?;
            let mut next = previous.clone();
            match patch {
                Action::Stdio(v) => next.mcp_enabled = v,
                Action::Http(v) => next.mcp_http_enabled = v,
                Action::Port(v) if v > 0 => next.mcp_http_port = v,
                _ => {
                    return Err(AppError::Validation(
                        "Invalid MCP transport request / MCP 传输请求无效".into(),
                    ))
                }
            }
            commit_locked(state, previous, next, !matches!(patch, Action::Stdio(_))).await?;
        }
    }
    Ok(Outcome::Values(snapshot(state).await?))
}

/// Caller holds the common configuration lock. Never includes permission drafts.
pub(crate) async fn enable_locked(
    state: &RuntimeServices,
    transport: fstty_core::mcp_transport::Transport,
) -> Result<AppSettings, AppError> {
    let previous = settings(state)?;
    let mut next = previous.clone();
    let http = transport == fstty_core::mcp_transport::Transport::Http;
    if http {
        next.mcp_http_enabled = true;
    } else {
        next.mcp_enabled = true;
    }
    commit_locked(state, previous, next, http).await
}
