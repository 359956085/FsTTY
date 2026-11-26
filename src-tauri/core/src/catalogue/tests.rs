use super::*;
use crate::models::{CredentialState, SessionAuth, SessionProfile};
use preferences::{load, save, Preferences, FILE_NAME};
fn groups() -> Vec<WorkspaceSessionGroup> {
    vec![
        WorkspaceSessionGroup {
            name: "prod".into(),
            sessions: vec![WorkspaceSession::Ssh(SessionProfile {
                id: "server".into(),
                name: "Ubuntu".into(),
                host: "host.example".into(),
                port: 22,
                username: "alice".into(),
                group: "prod".into(),
                tags: vec!["Tokyo".into()],
                auth: SessionAuth::Password,
                credential_state: CredentialState::Missing,
                login_save_prompted: false,
            })],
        },
        WorkspaceSessionGroup {
            name: "local".into(),
            sessions: vec![WorkspaceSession::Local(LocalSession {
                id: "cmd".into(),
                name: "Saved CMD".into(),
                group: "local".into(),
                tags: vec![],
                shell: LocalShell::Cmd,
                starting_directory: "C:\\work".into(),
                run_as_admin: true,
            })],
        },
    ]
}
#[test]
fn ordered_groups_search_tags_favorites_and_collapse_intersect() {
    let c = Catalogue::new(groups()).unwrap();
    let p = Preferences::default();
    let rows = c.rows("", false, &p, false);
    assert_eq!(
        rows.iter()
            .filter(|r| r.header)
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["prod", "local", "快速启动"]
    );
    assert_eq!(c.rows(" tokYO ", false, &p, true)[1].key, "ssh:server");
    assert_eq!(c.rows("alice@HOST", false, &p, true)[1].key, "ssh:server");
    assert!(c.rows("", true, &p, true).is_empty());
    let p = p.toggled("ssh:server", false).unwrap();
    assert_eq!(c.rows("", true, &p, true).len(), 2);
    assert!(c.rows("CMD", true, &p, true).is_empty());
    let p = p.toggled("group:prod", true).unwrap();
    let rows = c.rows("Tokyo", true, &p, true);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].count, 1);
    assert!(rows[0].collapsed);
}
#[test]
fn stale_hidden_keys_do_not_launch_and_local_identity_is_snapshotted() {
    let c = Catalogue::new(groups()).unwrap();
    let p = Preferences::default();
    let visible = c.rows("Saved", false, &p, true);
    assert!(c.target("ssh:server", &visible).is_none());
    assert!(c.target("group:local", &visible).is_none());
    let Some(Target::Local(mut a)) = c.target("local:cmd", &visible) else {
        panic!()
    };
    assert!(a.run_as_admin);
    a.run_as_admin = false;
    let Some(Target::Local(b)) = c.target("local:cmd", &visible) else {
        panic!()
    };
    assert!(b.run_as_admin);
    assert_eq!(b.starting_directory, "C:\\work");
    let visible = c.rows("Git Bash", false, &p, true);
    assert!(matches!(
        c.target("quick:git-bash", &visible),
        Some(Target::Quick(LocalShell::GitBash, false))
    ));
}
#[test]
fn duplicate_source_ids_are_rejected() {
    let mut g = groups();
    let clone = g[0].sessions[0].clone();
    g[1].sessions.push(clone);
    assert!(Catalogue::new(g).is_err());
}
#[test]
fn launch_keys_guard_repeats_ime_modifiers_and_focus_transfer() {
    let mut gate = LaunchKeyGate::default();
    let m = Modifiers::default();
    assert_eq!(gate.key("Enter", m, false, false, true), (true, true));
    assert_eq!(gate.key("Enter", m, true, false, false), (true, false));
    assert_eq!(gate.key("Enter", m, false, false, false), (false, false));
    assert_eq!(gate.key("Space", m, false, true, true), (true, false));
    assert_eq!(gate.key("Space", m, true, false, true), (true, false));
    assert_eq!(
        gate.key("Space", Modifiers { ctrl: true, ..m }, false, false, true),
        (false, false)
    );
    assert_eq!(gate.key("Space", m, false, false, true), (true, true));
    gate.reset();
    assert_eq!(gate.key("Space", m, true, false, false), (false, false));
}
struct Directory(std::path::PathBuf);
impl Directory {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("fstty-list-test-{}", uuid::Uuid::new_v4()));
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
                    .is_some_and(|name| name.to_string_lossy().starts_with("fstty-list-test-"))
            {
                let _ = std::fs::remove_dir_all(target);
            }
        }
    }
}
#[test]
fn missing_defaults_bounds_versions_and_corruption_are_safe() {
    let d = Directory::new();
    assert_eq!(load(&d.0).unwrap(), Preferences::default());
    assert!(!d.0.join(FILE_NAME).exists());
    for bytes in [
        "{",
        "{\"version\":2}",
        "{\"version\":1,\"favorites\":[\"bad\"]}",
    ] {
        std::fs::write(d.0.join(FILE_NAME), bytes).unwrap();
        assert!(load(&d.0).is_err());
        assert!(save(&d.0, Preferences::default(), |_, _| panic!(
            "must not replace invalid primary"
        ))
        .is_err());
        assert_eq!(std::fs::read_to_string(d.0.join(FILE_NAME)).unwrap(), bytes);
    }
    std::fs::write(d.0.join(FILE_NAME), vec![b' '; 65537]).unwrap();
    assert!(load(&d.0).is_err());
    let mut p:Preferences=serde_json::from_value(serde_json::json!({"version":1,"favorites":(0..101).map(|i|format!("ssh:{i}")).collect::<Vec<_>>()})).unwrap();
    assert!(p.validate().is_err());
    p.favorites = vec!["ssh:a".into(), "ssh:a".into()];
    assert!(p.validate().is_err());
}
#[test]
fn atomic_failure_keeps_primary_cleans_own_temp_and_preserves_future_fields() {
    let d = Directory::new();
    let original = br#"{"version":1,"favorites":[],"layout":{"width":260}}"#;
    std::fs::write(d.0.join(FILE_NAME), original).unwrap();
    let p = load(&d.0).unwrap().toggled("quick:cmd", false).unwrap();
    assert!(save(&d.0, p.clone(), |_, _| Err(
        std::io::ErrorKind::PermissionDenied.into()
    ))
    .is_err());
    assert_eq!(std::fs::read(d.0.join(FILE_NAME)).unwrap(), original);
    assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 1);
    // Test replacement is injected; production uses existing platform atomic replace.
    save(&d.0, p, |source, dest| {
        assert!(!std::fs::read(source)?.is_empty());
        std::fs::remove_file(dest)?;
        std::fs::rename(source, dest)
    })
    .unwrap();
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(d.0.join(FILE_NAME)).unwrap()).unwrap();
    assert_eq!(json["layout"]["width"], 260);
    assert_eq!(load(&d.0).unwrap().favorites, ["quick:cmd"]);
}

#[test]
fn deleted_preference_keys_are_pruned_without_losing_filtered_or_collapsed_sources() {
    let catalogue = Catalogue::new(groups()).unwrap();
    let prefs = Preferences::default()
        .toggled("ssh:server", false)
        .unwrap()
        .toggled("ssh:deleted", false)
        .unwrap()
        .toggled("quick:cmd", false)
        .unwrap()
        .toggled("group:prod", true)
        .unwrap()
        .toggled("group:deleted", true)
        .unwrap();
    let next = catalogue.prune_preferences(&prefs);
    assert_eq!(next.favorites, ["ssh:server", "quick:cmd"]);
    assert_eq!(next.collapsed_groups, ["group:prod"]);
    assert!(catalogue.rows("not found", true, &next, true).is_empty());
    assert_eq!(catalogue.prune_preferences(&next), next);
}

#[test]
fn renamed_fold_preserves_favorites_and_unknown_preferences_without_duplicates() {
    let p:Preferences=serde_json::from_value(serde_json::json!({"version":1,"favorites":["quick:cmd"],"collapsedGroups":["group:old","group:new","group:other"],"layout":{"width":280}})).unwrap();
    let next = p.renamed_group("old", "new");
    next.validate().unwrap();
    assert_eq!(next.collapsed_groups, ["group:new", "group:other"]);
    assert_eq!(next.favorites, p.favorites);
    assert_eq!(serde_json::to_value(&next).unwrap()["layout"]["width"], 280);
    assert_eq!(next.renamed_group("old", "new"), next);
}
