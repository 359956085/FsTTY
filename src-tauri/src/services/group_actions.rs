//! Shared GUI group transactions. Native and Tauri keep the same permission boundary.
use super::RuntimeServices;
use crate::models::AppError;
fn combined(operation: AppError, rollback: AppError) -> AppError {
    AppError::Persistence(format!(
        "{operation}；恢复失败，请刷新核对实际状态：{rollback}"
    ))
}
pub async fn rename(state: &RuntimeServices, old: &str, new: &str) -> Result<(), AppError> {
    let _configuration = state.mcp_configuration_lock.lock().await;
    let mut sessions = state.session_service.lock().await;
    let mut policy = state
        .mcp_command_policy_service
        .lock()
        .map_err(|_| AppError::Internal("MCP 策略服务锁定失败".into()))?;
    // A pre-existing detached policy must never grant its rights to the renamed group.
    if new.trim() != old
        && policy
            .list_permissions()?
            .iter()
            .any(|p| p.group_name == new.trim())
    {
        return Err(AppError::Validation("目标分组名称已有 MCP 权限配置".into()));
    }
    sessions.rename_workspace_group(old, new)?;
    let result = policy.rename_group(old, new);
    if let Err(error) = result {
        return match sessions.rename_workspace_group(new.trim(), old) {
            Ok(()) => Err(error),
            Err(rollback) => Err(combined(error, rollback)),
        };
    }
    Ok(())
}
pub struct Deleted {
    pub ids: Vec<String>,
    pub keys: Vec<String>,
}
pub async fn delete(state: &RuntimeServices, group: &str) -> Result<Deleted, AppError> {
    delete_expected(state, group, None).await
}
pub async fn delete_expected(
    state: &RuntimeServices,
    group: &str,
    expected: Option<&[String]>,
) -> Result<Deleted, AppError> {
    let _configuration = state.mcp_configuration_lock.lock().await;
    let mut sessions = state.session_service.lock().await;
    let ids = sessions.workspace_ids_in_group(group)?;
    let keys: Vec<String> = ids
        .iter()
        .map(|id| {
            if sessions.find_local(id).is_ok() {
                format!("local:{id}")
            } else {
                format!("ssh:{id}")
            }
        })
        .collect();
    if let Some(expected) = expected {
        let actual = keys.iter().collect::<std::collections::HashSet<_>>();
        if expected.len() != keys.len()
            || expected.iter().collect::<std::collections::HashSet<_>>() != actual
        {
            return Err(AppError::Conflict(
                "分组成员已变化，请取消并重新打开确认窗口".into(),
            ));
        }
    }
    let previous = state
        .mcp_command_policy_service
        .lock()
        .map_err(|_| AppError::Internal("MCP 策略服务锁定失败".into()))?
        .list_permissions()?;
    state
        .mcp_command_policy_service
        .lock()
        .map_err(|_| AppError::Internal("MCP 策略服务锁定失败".into()))?
        .delete_group(group)?;
    state
        .connection_manager
        .disconnect_sessions(&ids.iter().map(String::as_str).collect::<Vec<_>>())
        .await;
    match sessions
        .delete_workspace_group(group, &state.credential_service)
        .await
    {
        Ok(ids) => {
            for id in &ids {
                state.local_terminal_service.stop_session(id);
            }
            Ok(Deleted { ids, keys })
        }
        Err(error) => {
            let rollback = state
                .mcp_command_policy_service
                .lock()
                .map_err(|_| AppError::Internal("MCP 策略服务锁定失败".into()))?
                .replace_all(previous);
            match rollback {
                Ok(_) => Err(error),
                Err(rollback) => Err(combined(error, rollback)),
            }
        }
    }
}
#[cfg(test)]
mod tests;
