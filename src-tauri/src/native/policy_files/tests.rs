use super::*;
use fstty_core::models::{
    McpCommandMatchType, McpCommandPolicy, McpCommandPolicyMode, McpCommandRule,
};
struct Directory(std::path::PathBuf);
impl Directory {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("fstty-policy-files-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[tokio::test]
async fn native_json_roundtrip_preserves_both_lists_and_invalid_export_keeps_existing_file() {
    let d = Directory::new();
    let host = NativeHost::from_services(crate::services::RuntimeServices::new(d.0.clone()));
    let path = d.0.join("中文-policy.json");
    let policy = McpCommandPolicy {
        enabled: true,
        mode: McpCommandPolicyMode::Exclude,
        allow_rules: vec![McpCommandRule {
            match_type: McpCommandMatchType::Exact,
            pattern: " pwd ".into(),
        }],
        exclude_rules: vec![McpCommandRule {
            match_type: McpCommandMatchType::Glob,
            pattern: "rm *".into(),
        }],
    };
    Store::run(
        &host,
        Action::Export(path.to_string_lossy().into(), policy.clone()),
    )
    .await
    .unwrap();
    let before = std::fs::read(&path).unwrap();
    let Outcome::Imported(imported) =
        Store::run(&host, Action::Import(path.to_string_lossy().into()))
            .await
            .unwrap()
    else {
        panic!("wrong reply")
    };
    assert_eq!(imported.allow_rules[0].pattern, "pwd");
    assert_eq!(imported.exclude_rules, policy.exclude_rules);
    assert_eq!(imported.mode, policy.mode);
    let mut bad = policy;
    bad.exclude_rules[0].pattern = "bad\ncommand".into();
    assert!(
        Store::run(&host, Action::Export(path.to_string_lossy().into(), bad))
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(!d.0.join("settings.v1.json").exists());
    assert!(host.settings().unwrap().mcp_group_permissions.is_empty());
}
#[tokio::test]
async fn invalid_oversized_or_missing_import_never_changes_authorization() {
    let d = Directory::new();
    let host = NativeHost::from_services(crate::services::RuntimeServices::new(d.0.clone()));
    let path = d.0.join("bad.json");
    for body in [
        "broken",
        r#"{"version":99,"enabled":true,"mode":"allow","allowRules":[],"excludeRules":[]}"#,
    ] {
        std::fs::write(&path, body).unwrap();
        assert!(
            Store::run(&host, Action::Import(path.to_string_lossy().into()))
                .await
                .is_err()
        );
    }
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(16 * 1024 * 1024 + 1).unwrap();
    drop(file);
    assert!(
        Store::run(&host, Action::Import(path.to_string_lossy().into()))
            .await
            .is_err()
    );
    assert!(Store::run(
        &host,
        Action::Import(d.0.join("missing.json").to_string_lossy().into())
    )
    .await
    .is_err());
    assert!(host.settings().unwrap().mcp_group_permissions.is_empty());
}
