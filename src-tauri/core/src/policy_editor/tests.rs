use super::*;
use crate::mcp_permissions::{permission, Snapshot};
use std::sync::Arc;
fn status() -> Status {
    Status {
        snapshot: Some(Arc::new(Snapshot {
            groups: vec!["prod".into()],
            permissions: vec![],
            catalog: vec![],
        })),
        revision: 9,
        ..Default::default()
    }
}
#[test]
fn modes_keep_both_lists_and_local_edits_do_not_touch_parent() {
    let s = status();
    let mut d = Draft::open(&s, "prod").unwrap();
    d.value.enabled = true;
    d.add().unwrap();
    d.edit(0, Some(1), Some("  ls *  ".into())).unwrap();
    d.mode(1).unwrap();
    assert!(d.rules().is_empty());
    d.add().unwrap();
    d.edit(0, Some(0), Some("rm -rf /".into())).unwrap();
    d.mode(0).unwrap();
    assert_eq!(d.rules()[0].pattern, "  ls *  ");
    let n = d.normalized().unwrap();
    assert_eq!(n.allow_rules[0].pattern, "ls *");
    assert_eq!(n.exclude_rules[0].pattern, "rm -rf /");
    assert!(!permission(&s.draft, "prod").command_policy.enabled);
    assert_eq!((d.group.as_str(), d.revision), ("prod", 9));
}
#[test]
fn limits_invalid_indices_and_types_do_not_remove_other_rules() {
    let mut d = Draft::open(&status(), "prod").unwrap();
    assert!(d.remove(0).is_err());
    assert!(d.edit(0, None, Some("x".into())).is_err());
    for _ in 0..1000 {
        d.add().unwrap();
    }
    assert!(d.add().is_err());
    assert!(d.edit(0, Some(99), None).is_err());
    assert!(d.mode(99).is_err());
    assert_eq!(d.rules().len(), 1000);
    d.remove(0).unwrap();
    assert_eq!(d.add().unwrap(), 999);
}
#[test]
fn validation_applies_to_disabled_and_inactive_lists_and_import_failure_is_non_destructive() {
    let mut d = Draft::open(&status(), "prod").unwrap();
    d.add().unwrap();
    assert!(d.normalized().is_err());
    d.edit(0, None, Some("pwd".into())).unwrap();
    d.add().unwrap();
    d.edit(1, None, Some(" pwd ".into())).unwrap();
    assert!(d.normalized().is_err());
    d.remove(1).unwrap();
    let previous = d.value.clone();
    let mut invalid = previous.clone();
    invalid.exclude_rules.push(McpCommandRule {
        match_type: McpCommandMatchType::Exact,
        pattern: "bad\ncommand".into(),
    });
    assert!(d.import(invalid).is_err());
    assert_eq!(d.value, previous);
    d.edit(0, None, Some("中".repeat(1366))).unwrap();
    assert!(d.normalized().is_err());
}
#[test]
fn invalid_parent_cannot_open_and_empty_lists_keep_original_policy_semantics() {
    let mut s = status();
    s.stale = true;
    assert!(Draft::open(&s, "prod").is_err());
    assert!(Draft::open(&status(), "other").is_err());
    let mut d = Draft::open(&status(), "prod").unwrap();
    d.value.enabled = true;
    assert_eq!(
        crate::mcp_command_policy::evaluate_command_policy(&d.normalized().unwrap(), "pwd"),
        crate::mcp_command_policy::CommandPolicyDecision::Denied
    );
    d.mode(1).unwrap();
    assert_eq!(
        crate::mcp_command_policy::evaluate_command_policy(&d.normalized().unwrap(), "pwd"),
        crate::mcp_command_policy::CommandPolicyDecision::Allowed
    );
}
