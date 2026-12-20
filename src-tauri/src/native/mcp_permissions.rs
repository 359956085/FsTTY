//! GUI-only permission drafts use the existing policy database; transports are left untouched.
use super::NativeHost;
use fstty_core::{
    mcp_permissions::{self, Descriptor, ResultFuture, Snapshot, Store},
    models::{AppError, McpGroupPermission},
};
fn groups(sessions: Vec<crate::models::StoredSession>) -> Vec<String> {
    let mut names: Vec<_> = sessions.into_iter().map(|s| s.group).collect();
    names.sort();
    names.dedup();
    names
}
fn catalog() -> Vec<Descriptor> {
    crate::mcp::permission_catalog()
        .into_iter()
        .map(|p| Descriptor {
            key: p.key().into(),
            tools: p.tools().iter().map(|t| (*t).into()).collect(),
        })
        .collect()
}
impl Store for NativeHost {
    fn read(&self) -> ResultFuture<'_> {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let mut sessions = state.session_service.blocking_lock();
                let groups = groups(sessions.current_sessions()?);
                let permissions = state
                    .mcp_command_policy_service
                    .lock()
                    .map_err(|_| {
                        AppError::Internal(
                            "MCP policy service unavailable / MCP 策略服务不可用".into(),
                        )
                    })?
                    .list_permissions()?;
                Ok(Snapshot {
                    groups,
                    permissions,
                    catalog: catalog(),
                })
            })
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?
        })
    }
    fn save(&self, expected: Snapshot, next: Vec<McpGroupPermission>) -> ResultFuture<'_> {
        let state = self.state.clone();
        Box::pin(async move {
            let _configuration = state.mcp_configuration_lock.lock().await;
            let services = state.clone();
            tokio::task::spawn_blocking(move || {
                let mut sessions = services.session_service.blocking_lock();
                let groups = groups(sessions.current_sessions()?);
                if groups != expected.groups {
                    return Err(AppError::Busy(
                        "Session groups changed; reload before saving / 会话分组已变化，请重新读取"
                            .into(),
                    ));
                }
                mcp_permissions::validate_draft(&expected, &next)?;
                let mut policies = services.mcp_command_policy_service.lock().map_err(|_| {
                    AppError::Internal("MCP policy service unavailable / MCP 策略服务不可用".into())
                })?;
                let mut settings = services.settings_service.lock().map_err(|_| {
                    AppError::Internal("Settings service unavailable / 设置服务不可用".into())
                })?;
                let permissions = policies.replace_if_current(&expected.permissions, next)?;
                settings.set_mcp_permissions_in_memory(permissions.clone());
                Ok(Snapshot {
                    groups,
                    permissions,
                    catalog: catalog(),
                })
            })
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?
        })
    }
}
#[cfg(test)]
mod tests;
