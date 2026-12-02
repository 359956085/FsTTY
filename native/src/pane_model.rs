//! Publish changed pane metadata; SDK band models notify their own row changes.
use crate::TerminalPane;
use slint::Model;

pub fn publish(model: &impl Model<Data = TerminalPane>, index: usize, next: TerminalPane) -> bool {
    let Some(current) = model.row_data(index) else {
        return false;
    };
    if current == next {
        return false;
    }
    model.set_row_data(index, next);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::{Image, ModelRc, ModelTracker, SharedPixelBuffer, VecModel};
    use std::{cell::RefCell, rc::Rc};
    struct Observed {
        rows: VecModel<TerminalPane>,
        writes: RefCell<Vec<usize>>,
    }
    impl Observed {
        fn new(pane: TerminalPane) -> Self {
            Self {
                rows: VecModel::from(vec![pane]),
                writes: Default::default(),
            }
        }
    }
    impl Model for Observed {
        type Data = TerminalPane;
        fn row_count(&self) -> usize {
            self.rows.row_count()
        }
        fn row_data(&self, row: usize) -> Option<TerminalPane> {
            self.rows.row_data(row)
        }
        fn model_tracker(&self) -> &dyn ModelTracker {
            self.rows.model_tracker()
        }
        fn set_row_data(&self, row: usize, data: TerminalPane) {
            self.writes.borrow_mut().push(row);
            self.rows.set_row_data(row, data);
        }
    }
    fn pane() -> TerminalPane {
        TerminalPane {
            key: "stable-tab".into(),
            title: "CMD".into(),
            kind: crate::TerminalKind::Cmd,
            line_height: 16.,
            cell_width: 8.,
            ..Default::default()
        }
    }
    #[test]
    fn idle_callbacks_do_not_publish_redundant_rows() {
        let p = pane();
        let model = Observed::new(p.clone());
        for _ in 0..3600 {
            publish(&model, 0, p.clone());
        }
        assert!(
            model.writes.borrow().is_empty(),
            "unchanged frames must not notify the pane model"
        );
        assert_eq!(model.row_data(0), Some(p));
    }
    #[test]
    fn metadata_geometry_cursor_history_and_composition_changes_are_published() {
        let model = Observed::new(pane());
        let mutations: [fn(&mut TerminalPane); 12] = [
            |p| p.title = "中文长标题".into(),
            |p| p.kind = crate::TerminalKind::Ssh,
            |p| p.administrator = true,
            |p| p.status = crate::TabStatus::Failed,
            |p| p.status_label = "连接已断开".into(),
            |p| p.line_height = 20.,
            |p| p.cell_width = 10.,
            |p| p.col = 20,
            |p| p.row = 4,
            |p| p.history = 100,
            |p| p.offset = 50,
            |p| p.preedit = "拼音".into(),
        ];
        for mutate in mutations {
            let mut next = model.row_data(0).unwrap();
            mutate(&mut next);
            let before = model.writes.borrow().len();
            assert!(publish(&model, 0, next.clone()));
            assert_eq!(model.row_data(0), Some(next.clone()));
            assert!(!publish(&model, 0, next));
            assert_eq!(model.writes.borrow().len(), before + 1);
        }
    }
    #[test]
    fn live_sdk_band_changes_remain_visible_without_replacing_the_pane() {
        let bands = Rc::new(VecModel::from(vec![Image::from_rgba8(
            SharedPixelBuffer::new(1, 1),
        )]));
        let p = TerminalPane {
            bands: ModelRc::from(bands.clone()),
            ..pane()
        };
        let model = Observed::new(p.clone());
        bands.set_row_data(0, Image::from_rgba8(SharedPixelBuffer::new(2, 1)));
        assert!(!publish(&model, 0, p));
        let current = model.row_data(0).unwrap();
        assert_eq!(current.bands.row_data(0).unwrap().size().width, 2);
        assert!(model.writes.borrow().is_empty());
    }
    #[test]
    fn rebind_with_a_new_band_model_is_published_even_when_both_are_empty() {
        let p = TerminalPane {
            bands: Rc::new(VecModel::<Image>::default()).into(),
            ..pane()
        };
        let model = Observed::new(p.clone());
        let next = TerminalPane {
            bands: Rc::new(VecModel::<Image>::default()).into(),
            ..p
        };
        assert!(publish(&model, 0, next.clone()));
        assert_eq!(model.row_data(0), Some(next.clone()));
        assert!(!publish(&model, 0, next));
        assert_eq!(*model.writes.borrow(), vec![0]);
    }
    #[test]
    fn removed_indices_cannot_be_republished() {
        let model = Observed::new(pane());
        model.rows.remove(0);
        assert!(!publish(&model, 0, pane()));
        assert!(model.writes.borrow().is_empty());
        assert_eq!(model.row_count(), 0);
    }
}
