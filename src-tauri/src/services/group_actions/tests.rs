use super::*;
use crate::models::{LocalSessionPayload, LocalShell, McpGroupPermission};
use std::path::PathBuf;
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("fstty-group-actions-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        if let (Ok(root), Ok(target)) = (std::env::temp_dir().canonicalize(), self.0.canonicalize())
        {
            if target.starts_with(root)
                && target
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("fstty-group-actions-")
            {
                let _ = std::fs::remove_dir_all(target);
            }
        }
    }
}
fn permission(group: &str) -> McpGroupPermission {
    serde_json::from_value(
        serde_json::json!({"groupName":group,"enabled":true,"commandExecute":true}),
    )
    .unwrap()
}
async fn seed(state: &RuntimeServices, group: &str) -> String {
    state
        .session_service
        .lock()
        .await
        .save_local(LocalSessionPayload {
            id: None,
            name: "CMD".into(),
            group: group.into(),
            shell: LocalShell::Cmd,
            starting_directory: String::new(),
            run_as_admin: false,
        })
        .unwrap()
        .id
}
#[tokio::test]
async fn rename_moves_members_and_permissions_without_changing_other_groups() {
    let d = Directory::new();
    let state = RuntimeServices::new(d.0.clone());
    let id = seed(&state, "old").await;
    state
        .mcp_command_policy_service
        .lock()
        .unwrap()
        .replace_all(vec![permission("old"), permission("other")])
        .unwrap();
    rename(&state, "old", "new").await.unwrap();
    assert_eq!(
        state
            .session_service
            .lock()
            .await
            .find_local(&id)
            .unwrap()
            .group,
        "new"
    );
    let p = state
        .mcp_command_policy_service
        .lock()
        .unwrap()
        .list_permissions()
        .unwrap();
    assert!(p.iter().any(|p| p.group_name == "new" && p.command_execute));
    assert!(p.iter().any(|p| p.group_name == "other"));
    assert!(!p.iter().any(|p| p.group_name == "old"));
}
#[tokio::test]
async fn detached_policy_collision_cannot_temporarily_grant_other_rights() {
    let d = Directory::new();
    let state = RuntimeServices::new(d.0.clone());
    let id = seed(&state, "old").await;
    state
        .mcp_command_policy_service
        .lock()
        .unwrap()
        .replace_all(vec![permission("target")])
        .unwrap();
    let original = std::fs::read(d.0.join("sessions.v2.json")).unwrap();
    assert!(rename(&state, "old", "target").await.is_err());
    assert_eq!(
        std::fs::read(d.0.join("sessions.v2.json")).unwrap(),
        original
    );
    assert_eq!(
        state
            .session_service
            .lock()
            .await
            .find_local(&id)
            .unwrap()
            .group,
        "old"
    );
}
#[tokio::test]
async fn sql_rename_failure_restores_session_membership() {
    let d = Directory::new();
    let state = RuntimeServices::new(d.0.clone());
    let id = seed(&state, "old").await;
    state
        .mcp_command_policy_service
        .lock()
        .unwrap()
        .replace_all(vec![permission("old")])
        .unwrap();
    let db = rusqlite::Connection::open(d.0.join("mcp-command-policy.v1.db")).unwrap();
    db.execute_batch("CREATE TRIGGER deny_rename BEFORE UPDATE ON mcp_group_permissions BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(rename(&state, "old", "new").await.is_err());
    assert_eq!(
        state
            .session_service
            .lock()
            .await
            .find_local(&id)
            .unwrap()
            .group,
        "old"
    );
    assert_eq!(
        state
            .mcp_command_policy_service
            .lock()
            .unwrap()
            .list_permissions()
            .unwrap()[0]
            .group_name,
        "old"
    );
}
#[tokio::test]
async fn failed_delete_restores_permission_rows_and_success_removes_only_members() {
    let d = Directory::new();
    let state = RuntimeServices::new(d.0.clone());
    let a = seed(&state, "A").await;
    let b = seed(&state, "B").await;
    let expected = vec![permission("A"), permission("B")];
    state
        .mcp_command_policy_service
        .lock()
        .unwrap()
        .replace_all(expected.clone())
        .unwrap();
    let original = std::fs::read(d.0.join("sessions.v2.json")).unwrap();
    std::fs::create_dir(d.0.join("sessions.v2.json.tmp")).unwrap();
    assert!(delete(&state, "A").await.is_err());
    assert_eq!(
        std::fs::read(d.0.join("sessions.v2.json")).unwrap(),
        original
    );
    assert_eq!(
        state
            .mcp_command_policy_service
            .lock()
            .unwrap()
            .list_permissions()
            .unwrap(),
        expected
    );
    std::fs::remove_dir(d.0.join("sessions.v2.json.tmp")).unwrap();
    let result = delete(&state, "A").await.unwrap();
    assert_eq!(result.ids.as_slice(), std::slice::from_ref(&a));
    assert_eq!(result.keys, [format!("local:{a}")]);
    assert!(state.session_service.lock().await.find_local(&a).is_err());
    assert!(state.session_service.lock().await.find_local(&b).is_ok());
    let p = state
        .mcp_command_policy_service
        .lock()
        .unwrap()
        .list_permissions()
        .unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].group_name, "B");
}
#[tokio::test]
async fn default_group_and_existing_name_are_protected() {
    let d = Directory::new();
    let state = RuntimeServices::new(d.0.clone());
    seed(&state, "未分组").await;
    seed(&state, "A").await;
    seed(&state, "B").await;
    assert!(rename(&state, "未分组", "C").await.is_err());
    assert!(rename(&state, "A", "B").await.is_err());
    assert!(delete(&state, "未分组").await.is_err());
}

#[tokio::test]
async fn changed_confirmation_membership_rejects_before_any_write() {
    let d = Directory::new();
    let state = RuntimeServices::new(d.0.clone());
    let a = seed(&state, "A").await;
    state
        .mcp_command_policy_service
        .lock()
        .unwrap()
        .replace_all(vec![permission("A")])
        .unwrap();
    let expected = vec![format!("local:{a}")];
    let b = seed(&state, "A").await;
    let original = std::fs::read(d.0.join("sessions.v2.json")).unwrap();
    assert!(matches!(
        delete_expected(&state, "A", Some(&expected)).await,
        Err(AppError::Conflict(_))
    ));
    assert_eq!(
        std::fs::read(d.0.join("sessions.v2.json")).unwrap(),
        original
    );
    assert_eq!(
        state
            .mcp_command_policy_service
            .lock()
            .unwrap()
            .list_permissions()
            .unwrap(),
        vec![permission("A")]
    );
    let confirmed = vec![format!("local:{b}"), format!("local:{a}")];
    assert_eq!(
        delete_expected(&state, "A", Some(&confirmed))
            .await
            .unwrap()
            .keys
            .len(),
        2
    );
}
