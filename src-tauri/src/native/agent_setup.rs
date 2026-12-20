//! GUI adapter; shared checked writers own client configuration. No native runtime replacement.
use super::NativeHost;
use crate::{
    local_agent_setup::{self, LocalAgentHttpConfig},
    models::AppError,
    services::{mcp_transport, RuntimeServices},
};
use fstty_core::{
    agent_setup::{Action, LocalAgentTransport, Outcome, Store, Task},
    mcp_transport::Transport,
};
use std::path::PathBuf;
impl NativeHost {
    pub fn agent_prompt(&self) -> String {
        crate::mcp::mcp_agent_prompt()
    }
}
impl Store for NativeHost {
    fn run(&self, action: Action) -> Task<'_> {
        Box::pin(perform(self.state.clone(), action, None))
    }
}
async fn perform(
    state: RuntimeServices,
    action: Action,
    home: Option<PathBuf>,
) -> Result<Outcome, AppError> {
    let configuration = state.mcp_configuration_lock.clone().lock_owned().await;
    let home = home
        .map(Ok)
        .unwrap_or_else(local_agent_setup::native_home)
        .map_err(AppError::Internal)?;
    let values = mcp_transport::snapshot(&state).await?;
    match action {
        Action::Inspect(transport) => {
            let http = if transport == LocalAgentTransport::Http {
                Some(
                    LocalAgentHttpConfig::new(
                        values.port,
                        crate::mcp::get_http_token(&state).await?,
                    )
                    .map_err(AppError::Validation)?,
                )
            } else {
                None
            };
            let directory = state.app_data_directory.clone();
            tokio::task::spawn_blocking(move || {
                let _configuration = configuration;
                let runtime_ready =
                    http.is_some() || crate::mcp_runtime::prepared_launch(&directory).is_ok();
                let capabilities = local_agent_setup::inspect_at(&home, &directory, http);
                Ok(Outcome::Inspected {
                    capabilities,
                    values,
                    runtime_ready,
                })
            })
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?
        }
        Action::Configure {
            transport,
            targets,
            expected_port,
        } => {
            if targets.is_empty() || targets.len() > 8 {
                return Err(AppError::Validation(
                    "Select 1–8 local clients / 请选择 1～8 个本地客户端".into(),
                ));
            }
            let mut unique = Vec::new();
            for target in targets {
                if !unique.contains(&target) {
                    unique.push(target);
                }
            }
            if values.port != expected_port {
                return Err(AppError::Busy(
                    "MCP port changed; inspect again / MCP 端口已变化，请重新检测".into(),
                ));
            }
            let launch = if transport == LocalAgentTransport::Stdio {
                let dir = state.app_data_directory.clone();
                Some(
                    tokio::task::spawn_blocking(move || crate::mcp_runtime::prepared_launch(&dir))
                        .await
                        .map_err(|e| AppError::Internal(e.to_string()))?
                        .map_err(AppError::Validation)?,
                )
            } else {
                None
            };
            mcp_transport::enable_locked(
                &state,
                if transport == LocalAgentTransport::Http {
                    Transport::Http
                } else {
                    Transport::Stdio
                },
            )
            .await?;
            let values = mcp_transport::snapshot(&state).await?;
            let http = if transport == LocalAgentTransport::Http {
                Some(
                    LocalAgentHttpConfig::new(
                        values.port,
                        Some(crate::mcp::get_http_token(&state).await?.ok_or_else(|| {
                            AppError::Internal("HTTP token unavailable / HTTP 令牌不可用".into())
                        })?),
                    )
                    .map_err(AppError::Validation)?,
                )
            } else {
                None
            };
            let prompt = crate::mcp::mcp_agent_prompt();
            tokio::task::spawn_blocking(move || {
                let _configuration = configuration;
                let results =
                    local_agent_setup::configure_at(&home, launch.as_ref(), unique, &prompt, http);
                Ok(Outcome::Configured { results, values })
            })
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?
        }
    }
}
#[cfg(test)]
mod tests;
