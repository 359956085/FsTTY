use super::NativeHost;
use fstty_core::{
    models::AppError,
    policy_files::{Action, Outcome, ResultFuture, Store},
};
impl Store for NativeHost {
    fn run(&self, action: Action) -> ResultFuture<'_> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || match action {
                Action::Import(path) => {
                    fstty_core::mcp_command_policy::import_policy(std::path::Path::new(&path))
                        .map(Outcome::Imported)
                }
                Action::Export(path, policy) => fstty_core::mcp_command_policy::export_policy(
                    std::path::Path::new(&path),
                    policy,
                )
                .map(|()| Outcome::Exported),
            })
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?
        })
    }
}

#[cfg(test)]
mod tests;
