//! Native adapter; transaction ownership stays in the shared service.
use super::NativeHost;
use crate::models::AppError;
use fstty_core::mcp_transport::{Action, Store, Task};
impl NativeHost {
    pub(super) fn checked_stdio(&self) -> Result<crate::mcp_runtime::McpStdioLaunchSpec, String> {
        #[cfg(windows)]
        let hash = self
            .installed
            .as_ref()
            .map(|desktop| desktop.recheck(false).map(|record| record.sha256.as_str()))
            .transpose()?;
        #[cfg(not(windows))]
        let hash = None;
        crate::mcp_runtime::prepared_launch(&self.state.app_data_directory, hash)
    }

    pub async fn start_mcp_http(&self) -> Result<(), AppError> {
        crate::services::mcp_transport::start_saved(&self.state).await
    }
}
impl Store for NativeHost {
    fn run(&self, action: Action) -> Task<'_> {
        let host = self.clone();
        Box::pin(crate::services::mcp_transport::perform(
            &self.state,
            action,
            move || host.checked_stdio(),
        ))
    }
}
#[cfg(test)]
mod tests;
