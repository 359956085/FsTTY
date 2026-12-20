use super::NativeHost;
use fstty_core::{
    credential_management::{Entry, Operation, ResultFuture, Snapshot, Store},
    models::AppError,
};
fn validate(operation: &Operation) -> Result<(), AppError> {
    let ids = match operation {
        Operation::Repair => return Ok(()),
        Operation::One(id) => std::slice::from_ref(id),
        Operation::Batch(ids) => ids.as_slice(),
    };
    let mut seen = std::collections::HashSet::new();
    if ids.is_empty()
        || ids.len() > 32
        || ids
            .iter()
            .any(|id| uuid::Uuid::parse_str(id).is_err() || !seen.insert(id))
    {
        return Err(AppError::Validation(
            "Invalid credential migration IDs / 凭据迁移会话无效".into(),
        ));
    }
    Ok(())
}
impl Store for NativeHost {
    fn snapshot(&self) -> ResultFuture<'_, Snapshot> {
        Box::pin(async move {
            let status = crate::services::credential_management::status().await;
            let entries = if status.available {
                self.state
                    .session_service
                    .lock()
                    .await
                    .list_groups(&self.state.credential_service)
                    .await?
                    .into_iter()
                    .flat_map(|g| g.sessions)
                    .map(|s| Entry {
                        id: s.id,
                        name: s.name,
                        state: s.credential_state,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            Ok(Snapshot {
                required: status.required,
                available: status.available,
                message: status.message,
                entries,
            })
        })
    }
    fn apply(&self, operation: Operation) -> ResultFuture<'_, ()> {
        Box::pin(async move {
            validate(&operation)?;
            match operation {
                Operation::Repair => crate::services::credential_management::repair().await,
                Operation::One(id) => {
                    #[cfg(all(windows, not(test)))]
                    {
                        self.state
                            .session_service
                            .lock()
                            .await
                            .migrate_to_broker(&id)
                            .await
                            .map(|_| ())
                    }
                    #[cfg(any(not(windows), test))]
                    {
                        let _ = id;
                        Err(AppError::Validation(
                            "仅 Windows 服务模式支持凭据迁移".into(),
                        ))
                    }
                }
                Operation::Batch(ids) => {
                    #[cfg(all(windows, not(test)))]
                    {
                        self.state
                            .session_service
                            .lock()
                            .await
                            .migrate_batch_to_broker(&ids)
                            .await
                    }
                    #[cfg(any(not(windows), test))]
                    {
                        let _ = ids;
                        Err(AppError::Validation(
                            "仅 Windows 服务模式支持凭据迁移".into(),
                        ))
                    }
                }
            }
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_migration_ids_are_rejected_before_platform_calls() {
        assert!(validate(&Operation::Batch(vec![])).is_err());
        assert!(validate(&Operation::One("not-an-id".into())).is_err());
        let id = uuid::Uuid::new_v4().to_string();
        assert!(validate(&Operation::Batch(vec![id.clone(); 33])).is_err());
        assert!(validate(&Operation::Batch(vec![id.clone(); 2])).is_err());
        assert!(validate(&Operation::One(id)).is_ok());
    }
    #[tokio::test]
    async fn test_build_never_migrates_host_credentials() {
        let root =
            std::env::temp_dir().join(format!("fstty-native-credential-{}", uuid::Uuid::new_v4()));
        let host = NativeHost::from_services(crate::services::RuntimeServices::new(root.clone()));
        let result = Store::apply(&host, Operation::One(uuid::Uuid::new_v4().to_string())).await;
        assert!(matches!(result, Err(AppError::Validation(_))));
        let _ = std::fs::remove_dir_all(root);
    }
}
