use super::*;
use crate::services::{McpCommandPolicyService, RuntimeServices};
use fstty_core::{
    mcp_permissions::permission,
    models::{SessionAuth, StoredSession, UpdateSourcePreference},
};
struct Directory(std::path::PathBuf);
impl Directory {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("fstty-native-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        let d = Self(p);
        d.group("prod");
        d
    }
    fn group(&self, name: &str) {
        let s = StoredSession {
            id: "b4193c72-889d-4c8a-9443-303f50111a96".into(),
            name: "test".into(),
            host: "127.0.0.1".into(),
            port: 22,
            username: "test".into(),
            group: name.into(),
            tags: vec![],
            auth: SessionAuth::Password,
            login_save_prompted: false,
        };
        std::fs::write(
            self.0.join("sessions.v2.json"),
            serde_json::to_vec(&serde_json::json!({"version":2,"sessions":[s]})).unwrap(),
        )
        .unwrap();
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[tokio::test]
async fn native_permission_commit_is_durable_immediate_and_preserves_settings_and_hidden_fields() {
    let d = Directory::new();
    let host = NativeHost::from_services(RuntimeServices::new(d.0.clone()));
    {
        let mut s = host.state.settings_service.lock().unwrap();
        s.update(false, true, UpdateSourcePreference::Mirror)
            .unwrap();
        s.set_terminal_font_size(22).unwrap();
    }
    let mut legacy = permission(&[], "prod");
    legacy.session_read = false;
    legacy.command_policy.enabled = true;
    let orphan = permission(&[], "old");
    host.state
        .mcp_command_policy_service
        .lock()
        .unwrap()
        .replace_all(vec![legacy.clone(), orphan.clone()])
        .unwrap();
    let bytes = std::fs::read(d.0.join("settings.v1.json")).unwrap();
    let snap = Store::read(&host).await.unwrap();
    assert_eq!(snap.groups, vec!["prod"]);
    assert_eq!(snap.catalog.len(), 6);
    assert!(snap
        .catalog
        .iter()
        .any(|p| p.key == "commandExecute" && p.tools.contains(&"execute_command".into())));
    let mut next = snap.permissions.clone();
    next[0].enabled = true;
    next[0].file_write = true;
    let saved = Store::save(&host, snap, next).await.unwrap();
    let reader = McpCommandPolicyService::load(&d.0, vec![]);
    assert!(reader.permission("prod").unwrap().unwrap().file_write);
    assert_eq!(saved.permissions[0].command_policy, legacy.command_policy);
    assert!(!saved.permissions[0].session_read);
    assert_eq!(saved.permissions[1], orphan);
    assert_eq!(bytes, std::fs::read(d.0.join("settings.v1.json")).unwrap());
    assert_eq!(host.settings().unwrap().terminal_font_size, 22);
    assert!(!host.settings().unwrap().mcp_http_enabled);
    assert_eq!(
        host.settings().unwrap().mcp_group_permissions,
        saved.permissions
    );
}
#[tokio::test]
async fn independent_writer_and_session_group_changes_reject_stale_gui_drafts() {
    let d = Directory::new();
    let host = NativeHost::from_services(RuntimeServices::new(d.0.clone()));
    let snap = Store::read(&host).await.unwrap();
    let mut p = permission(&[], "prod");
    p.enabled = true;
    let mut writer = McpCommandPolicyService::load(&d.0, vec![]);
    writer.replace_all(vec![p.clone()]).unwrap();
    assert!(matches!(
        Store::save(&host, snap, vec![]).await,
        Err(AppError::Busy(_))
    ));
    let snap = Store::read(&host).await.unwrap();
    d.group("moved");
    assert!(matches!(
        Store::save(&host, snap, vec![p.clone()]).await,
        Err(AppError::Busy(_))
    ));
    assert!(writer.permission("prod").unwrap().unwrap().enabled);
    std::fs::write(d.0.join("sessions.v2.json"), b"broken").unwrap();
    assert!(Store::read(&host).await.is_err());
}
#[tokio::test]
async fn sqlite_write_failure_rolls_back_all_rows_and_retry_preserves_json() {
    let d = Directory::new();
    let host = NativeHost::from_services(RuntimeServices::new(d.0.clone()));
    let p = permission(&[], "prod");
    host.state
        .mcp_command_policy_service
        .lock()
        .unwrap()
        .replace_all(vec![p])
        .unwrap();
    let snapshot = Store::read(&host).await.unwrap();
    let mut draft = snapshot.permissions.clone();
    draft[0].enabled = true;
    let db = rusqlite::Connection::open(d.0.join("mcp-command-policy.v1.db")).unwrap();
    db.execute_batch("CREATE TRIGGER reject_gui_insert BEFORE INSERT ON mcp_group_permissions BEGIN SELECT RAISE(FAIL, 'test disk failure'); END;").unwrap();
    assert!(Store::save(&host, snapshot.clone(), draft.clone())
        .await
        .is_err());
    assert_eq!(
        Store::read(&host).await.unwrap().permissions,
        snapshot.permissions
    );
    db.execute_batch("DROP TRIGGER reject_gui_insert;").unwrap();
    let saved = Store::save(&host, snapshot, draft).await.unwrap();
    assert!(saved.permissions[0].enabled);
    assert!(!d.0.join("settings.v1.json").exists());
}

#[tokio::test]
async fn normalized_policy_commit_merges_with_appearance_and_keeps_legacy_and_orphan_rows() {
    use fstty_core::{
        appearance::Change,
        mcp_command_policy::{evaluate_command_policy, CommandPolicyDecision},
        models::{McpCommandMatchType, McpCommandRule},
    };
    let d = Directory::new();
    let host = NativeHost::from_services(RuntimeServices::new(d.0.clone()));
    let mut old = permission(&[], "prod");
    old.session_read = false;
    host.state
        .mcp_command_policy_service
        .lock()
        .unwrap()
        .replace_all(vec![old, permission(&[], "orphan")])
        .unwrap();
    let snapshot = Store::read(&host).await.unwrap();
    let mut next = snapshot.permissions.clone();
    next[0].enabled = true;
    next[0].command_execute = true;
    next[0].command_policy.enabled = true;
    next[0].command_policy.allow_rules.push(McpCommandRule {
        match_type: McpCommandMatchType::Exact,
        pattern: " pwd ".into(),
    });
    let (save, size) = tokio::join!(
        Store::save(&host, snapshot, next),
        host.save_appearance(Change::Size(24))
    );
    let saved = save.unwrap();
    size.unwrap();
    let reader = McpCommandPolicyService::load(&d.0, vec![]);
    let policy = reader.permission("prod").unwrap().unwrap();
    assert!(!policy.session_read);
    assert_eq!(policy.command_policy.allow_rules[0].pattern, "pwd");
    assert_eq!(
        evaluate_command_policy(&policy.command_policy, "pwd"),
        CommandPolicyDecision::Allowed
    );
    assert_eq!(
        evaluate_command_policy(&policy.command_policy, "whoami"),
        CommandPolicyDecision::Denied
    );
    assert_eq!(saved.permissions[1].group_name, "orphan");
    assert_eq!(host.settings().unwrap().terminal_font_size, 24);
}
