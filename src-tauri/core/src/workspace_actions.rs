//! Stable-key workspace actions. No GUI objects or transport ownership.
#[derive(Clone, Copy, Debug)]
pub enum Close {
    Current,
    Others,
    All,
}
pub fn targets(order: &[String], anchor: &str, action: Close) -> Option<Vec<String>> {
    if !order.iter().any(|id| id == anchor) {
        return None;
    }
    Some(
        order
            .iter()
            .filter(|id| match action {
                Close::Current => id.as_str() == anchor,
                Close::Others => id.as_str() != anchor,
                Close::All => true,
            })
            .cloned()
            .collect(),
    )
}
pub fn selection_after_close(
    order: &[String],
    selected: &str,
    closed: &[String],
) -> Option<String> {
    let remaining: Vec<_> = order.iter().filter(|id| !closed.contains(id)).collect();
    if let Some(id) = remaining.iter().find(|id| id.as_str() == selected) {
        return Some((*id).clone());
    }
    let Some(old) = order.iter().position(|id| id == selected) else {
        return remaining.first().map(|id| (*id).clone());
    };
    order
        .iter()
        .skip(old + 1)
        .chain(order[..old.min(order.len())].iter().rev())
        .find(|id| !closed.contains(id))
        .cloned()
        .or_else(|| remaining.first().map(|id| (*id).clone()))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn order() -> Vec<String> {
        ["a", "b", "c", "d"].map(String::from).into()
    }
    #[test]
    fn close_actions_use_current_keys_and_reject_removed_anchor() {
        let o = order();
        assert_eq!(targets(&o, "b", Close::Current).unwrap(), ["b"]);
        assert_eq!(targets(&o, "b", Close::Others).unwrap(), ["a", "c", "d"]);
        assert_eq!(targets(&o, "b", Close::All).unwrap(), o);
        assert!(targets(&o, "removed", Close::All).is_none());
    }
    #[test]
    fn closing_an_inactive_tab_keeps_active_key_and_chooses_nearest_neighbor() {
        let o = order();
        assert_eq!(
            selection_after_close(&o, "c", &["a".into()]).as_deref(),
            Some("c")
        );
        assert_eq!(
            selection_after_close(&o, "b", &["b".into()]).as_deref(),
            Some("c")
        );
        assert_eq!(
            selection_after_close(&o, "d", &["d".into()]).as_deref(),
            Some("c")
        );
        assert!(selection_after_close(&o, "a", &o).is_none());
        assert!(selection_after_close(&[], "", &[]).is_none());
        assert_eq!(
            selection_after_close(&o, "missing", &[]).as_deref(),
            Some("a")
        );
    }
    #[test]
    fn close_others_preserves_menu_anchor_even_when_another_tab_is_active() {
        let o = order();
        let closed = targets(&o, "b", Close::Others).unwrap();
        assert_eq!(
            selection_after_close(&o, "d", &closed).as_deref(),
            Some("b")
        );
    }
}
