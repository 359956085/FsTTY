//! Shared platform boundary for both desktop entry points. Never exposes credential material.
use crate::models::AppError;
use serde::Serialize;
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStatus {
    pub required: bool,
    pub available: bool,
    pub message: Option<String>,
}
pub async fn status() -> ServiceStatus {
    #[cfg(windows)]
    {
        let result = fstty_broker::windows::request(&fstty_broker::protocol::Request::Status).await;
        ServiceStatus {
            required: true,
            available: result.is_ok(),
            message: result.err(),
        }
    }
    #[cfg(not(windows))]
    {
        ServiceStatus {
            required: false,
            available: true,
            message: None,
        }
    }
}
pub async fn repair() -> Result<(), AppError> {
    #[cfg(windows)]
    {
        tokio::task::spawn_blocking(fstty_broker::windows::repair)
            .await
            .map_err(|_| AppError::Credential("无法启动服务修复窗口".into()))?
            .map_err(AppError::Credential)
    }
    #[cfg(not(windows))]
    {
        Err(AppError::Validation("仅 Windows 支持凭据服务修复".into()))
    }
}
