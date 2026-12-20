pub use crate::services::credential_management::ServiceStatus as CredentialServiceStatus;
use crate::{
    models::{AppError, SessionProfile},
    services::AppState,
};
use tauri::State;
#[tauri::command]
pub async fn get_credential_service_status() -> CredentialServiceStatus {
    crate::services::credential_management::status().await
}
#[tauri::command]
pub async fn repair_credential_service() -> Result<(), AppError> {
    crate::services::credential_management::repair().await
}

#[tauri::command]
pub async fn migrate_ssh_credentials(
    state: State<'_, AppState>,
    session_ids: Vec<String>,
) -> Result<(), AppError> {
    #[cfg(all(windows, not(test)))]
    {
        state
            .session_service
            .lock()
            .await
            .migrate_batch_to_broker(&session_ids)
            .await
    }
    #[cfg(any(not(windows), test))]
    {
        let _ = (state, session_ids);
        Err(AppError::Validation(
            "仅 Windows 服务模式支持凭据迁移".into(),
        ))
    }
}

#[tauri::command]
pub async fn migrate_ssh_credential(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<SessionProfile, AppError> {
    #[cfg(all(windows, not(test)))]
    {
        state
            .session_service
            .lock()
            .await
            .migrate_to_broker(&session_id)
            .await
    }
    #[cfg(any(not(windows), test))]
    {
        let _ = (state, session_id);
        Err(AppError::Validation(
            "仅 Windows 服务模式支持凭据迁移".into(),
        ))
    }
}

#[tauri::command]
pub async fn manage_ssh_credential(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<SessionProfile, AppError> {
    #[cfg(all(windows, not(test)))]
    {
        let result = state
            .session_service
            .lock()
            .await
            .manage_broker_credential(&session_id)
            .await?;
        state
            .connection_manager
            .disconnect_session(&session_id)
            .await;
        Ok(result)
    }
    #[cfg(any(not(windows), test))]
    {
        let _ = (state, session_id);
        Err(AppError::Validation(
            "仅 Windows 服务模式支持安全窗口".into(),
        ))
    }
}
