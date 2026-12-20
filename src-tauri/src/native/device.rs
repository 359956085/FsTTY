//! Reads only the existing GUI connection cache; never starts another sampler.
use super::NativeHost;
use fstty_core::{
    device_panel::Store, file_tasks::FutureResult, models::DeviceMetricsSnapshot,
    remote_browser::Target,
};
impl Store for NativeHost {
    fn snapshot(&self, target: Target) -> FutureResult<'_, DeviceMetricsSnapshot> {
        Box::pin(async move {
            self.state
                .connection_manager
                .device_metrics_snapshot(&target.connection)
                .await
        })
    }
}
