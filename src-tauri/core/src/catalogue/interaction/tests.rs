use super::*;
use crate::{
    catalogue::preferences::Preferences,
    models::{LocalSession, LocalShell, WorkspaceSession, WorkspaceSessionGroup},
};
fn fixture() -> Catalogue {
    Catalogue::new(vec![
        WorkspaceSessionGroup {
            name: "A".into(),
            sessions: ["a", "b", "c"]
                .map(|id| {
                    WorkspaceSession::Local(LocalSession {
                        id: id.into(),
                        name: id.into(),
                        group: "A".into(),
                        tags: vec![],
                        shell: LocalShell::Cmd,
                        starting_directory: String::new(),
                        run_as_admin: false,
                    })
                })
                .into(),
        },
        WorkspaceSessionGroup {
            name: "B".into(),
            sessions: vec![WorkspaceSession::Local(LocalSession {
                id: "d".into(),
                name: "Unique D".into(),
                group: "B".into(),
                tags: vec![],
                shell: LocalShell::Cmd,
                starting_directory: String::new(),
                run_as_admin: false,
            })],
        },
    ])
    .unwrap()
}
#[test]
fn navigation_clamps_and_respects_collapsed_and_filtered_rows() {
    let c = fixture();
    let rows = c.rows("", false, &Preferences::default(), true);
    assert_eq!(
        c.navigation(&rows, "", Direction::Down).unwrap().key,
        "group:A"
    );
    assert_eq!(
        c.navigation(&rows, "group:A", Direction::Up).unwrap().key,
        "group:A"
    );
    assert_eq!(
        c.navigation(&rows, "group:A", Direction::Right)
            .unwrap()
            .key,
        "local:a"
    );
    assert_eq!(
        c.navigation(&rows, "local:b", Direction::Left).unwrap().key,
        "group:A"
    );
    assert_eq!(
        c.navigation(&rows, "group:A", Direction::Left)
            .unwrap()
            .fold,
        Some(true)
    );
    let p = Preferences::default().toggled("group:A", true).unwrap();
    let rows = c.rows("", false, &p, true);
    assert_eq!(
        c.navigation(&rows, "group:A", Direction::Right)
            .unwrap()
            .fold,
        Some(false)
    );
    assert_eq!(
        c.navigation(&rows, "group:A", Direction::Down).unwrap().key,
        "group:B"
    );
    assert!(c.navigation(&[], "", Direction::Home).is_none());
}
#[test]
fn drops_compute_after_removal_indices_and_allow_cross_group_append() {
    let c = fixture();
    let rows = c.rows("", false, &Preferences::default(), true);
    let Some(Action::ReorderSession { group, index, .. }) =
        c.drop_action("local:a", "local:c", true, &rows)
    else {
        panic!()
    };
    assert_eq!((group.as_str(), index), ("A", 2));
    let Some(Action::ReorderSession { group, index, .. }) =
        c.drop_action("local:a", "group:B", false, &rows)
    else {
        panic!()
    };
    assert_eq!((group.as_str(), index), ("B", 1));
    assert!(c.drop_action("local:b", "local:b", true, &rows).is_none());
    assert!(c.drop_action("local:b", "local:c", false, &rows).is_none());
    let Some(Action::ReorderGroup { index, .. }) = c.drop_action("group:A", "group:B", true, &rows)
    else {
        panic!()
    };
    assert_eq!(index, 1);
    assert!(c.drop_action("group:A", "local:d", true, &rows).is_none());
}
#[test]
fn hidden_stale_and_synthetic_targets_are_rejected() {
    let c = fixture();
    let rows = c.rows("Unique", false, &Preferences::default(), true);
    assert!(c.drop_action("local:a", "local:d", false, &rows).is_none());
    let rows = c.rows("", false, &Preferences::default(), true);
    assert!(c
        .drop_action("quick:cmd", "group:A", false, &rows)
        .is_none());
    assert!(c
        .drop_action("local:a", "quick:group", false, &rows)
        .is_none());
    assert!(c.group("quick:group", &rows).is_none());
}
#[test]
fn geometry_uses_logical_bounds_scroll_and_fixed_row_metrics() {
    let c = fixture();
    let rows = c.rows("", false, &Preferences::default(), true);
    let g = Geometry {
        x: 10.,
        y: 100.,
        width: 200.,
        height: 400.,
        content_y: 50.,
        header: 32.,
        entry: 60.,
        gap: 2.,
    };
    assert_eq!(g.hit(&rows, 20., 100.).unwrap().0, "local:a");
    assert!(g.hit(&rows, 5., 110.).is_none());
    assert!(g.hit(&rows, 20., 90.).is_none());
    assert!(g.hit(&rows, 20., 82.).is_none());
    assert_eq!(g.row(&rows, "local:b"), Some((146., 60.)));
    assert!(g.hit(&rows, f32::NAN, 110.).is_none());
}
#[test]
fn drag_threshold_cancel_and_epoch_preserve_click_suppression() {
    let mut g = Gesture::default();
    g.begin("local:a".into(), 0., 0., 1, true);
    assert!(g.motion(3., 3., 1).is_none());
    assert_eq!(g.motion(3., 4., 1), Some("local:a"));
    g.cancel();
    assert!(g.suppressed());
    assert!(g.release(1).is_none());
    g.begin("local:b".into(), 0., 0., 2, false);
    assert!(!g.suppressed());
    assert!(!g.active());
    g.begin("local:b".into(), 0., 0., 2, true);
    g.motion(10., 0., 2);
    assert!(g.release(3).is_none());
    assert!(g.suppressed());
    g.clear_suppression();
    assert!(!g.suppressed());
}
