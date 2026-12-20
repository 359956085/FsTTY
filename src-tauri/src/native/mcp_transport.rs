//! Native adapter; transaction ownership stays in the shared service.
use super::NativeHost;
use crate::models::AppError;
use fstty_core::mcp_transport::{Action, Store, Task};
impl NativeHost {
    pub async fn start_mcp_http(&self) -> Result<(), AppError> {
        crate::services::mcp_transport::start_saved(&self.state).await
    }
}
impl Store for NativeHost {
    fn run(&self, action: Action) -> Task<'_> {
        Box::pin(crate::services::mcp_transport::perform(&self.state, action))
    }
}
#[cfg(test)]
mod tests;
