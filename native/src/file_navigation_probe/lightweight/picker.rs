//! Exercise the real local picker and a controlled directory at the enumeration limit.
use super::{upload, NativeWindow};
use fstty_core::font_input::Modifiers;
use slint::{
    platform::{PointerEventButton, WindowEvent},
    ComponentHandle, LogicalPosition, Model,
};

#[derive(Default)]
pub(super) enum Probe {
    #[default]
    Mixed,
    Child,
    Parent,
    Reentered,
    Settled(std::time::Instant),
    KeyboardParent,
    KeyboardChild,
    Large,
    Middle,
    Hover(std::time::Instant),
    Recycled(LogicalPosition),
    Select,
    ReadFailed(slint::SharedString),
    Retried(slint::SharedString),
    Reordered(slint::SharedString),
    Refreshed(slint::SharedString),
    Basket,
    BasketHint(std::time::Instant),
    ScrolledUp,
    RemoveLast,
    Removed,
    Bottom,
    NarrowBottom,
    PageUp(usize),
    PageDown,
    Top,
}

fn click_position(ui: &NativeWindow) -> LogicalPosition {
    LogicalPosition::new(ui.get_upload_rows_x() + 14., ui.get_upload_rows_y() + 76.)
}

fn press(ui: &NativeWindow, position: LogicalPosition) {
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
}
fn release(ui: &NativeWindow, position: LogicalPosition) {
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

fn scroll_basket(ui: &NativeWindow, delta_y: f32) {
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(
            ui.get_upload_remove_right() - 100.,
            ui.get_upload_basket_y() + 72.,
        ),
        delta_x: 0.,
        delta_y,
    });
}

fn up(ui: &NativeWindow, key: &crate::KeyHandler) {
    assert!(key(
        ui,
        "ArrowUp",
        Modifiers {
            alt: true,
            ..Default::default()
        },
        false,
        false
    ));
}

impl Probe {
    pub(super) fn advance(
        &mut self,
        ui: &NativeWindow,
        key: &crate::KeyHandler,
        port: &upload::Fixture,
    ) -> bool {
        let rows = ui.get_upload_rows();
        if ui.get_upload_loading() || rows.row_count() == 0 {
            return false;
        }
        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        if !matches!(
            self,
            Self::Mixed
                | Self::Child
                | Self::Parent
                | Self::Reentered
                | Self::Settled(_)
                | Self::KeyboardParent
                | Self::KeyboardChild
        ) {
            if rows.row_count() != 10_000 {
                return false;
            }
            assert!(ui.get_upload_truncated());
            assert!(ui.get_upload_rendered_rows() > 0);
            assert!(
                ui.get_upload_rendered_rows()
                    <= (ui.get_upload_rows_height() / 32.).ceil() as i32 + 2
            );
        }
        *self = match *self {
            Self::Mixed => {
                upload::pointer(ui, "目录中文", true);
                upload::pointer(ui, "a.txt", true);
                assert_eq!(ui.get_upload_basket().row_count(), 2);
                upload::pointer(ui, "目录中文", true);
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                key(ui, "KeyA", ctrl, false, false);
                assert_eq!(ui.get_upload_basket().row_count(), rows.row_count());
                ui.invoke_upload_clear();
                upload::pointer(ui, "目录中文", false);
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                upload::pointer(ui, "目录中文", false);
                Self::Child
            }
            Self::Child => {
                if !ui.get_upload_directory().ends_with("目录中文") {
                    return false;
                }
                assert_eq!(ui.get_upload_basket().row_count(), 0);
                upload::pointer(ui, "child.txt", true);
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                up(ui, key);
                Self::Parent
            }
            Self::Parent => {
                if !rows.iter().any(|r| r.name == "目录中文") {
                    return false;
                }
                upload::pointer(ui, "a.txt", true);
                assert_eq!(ui.get_upload_basket().row_count(), 2);
                upload::pointer(ui, "目录中文", false);
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                assert!(ui.get_upload_basket().row_data(0).unwrap().directory);
                upload::pointer(ui, "目录中文", false);
                Self::Reentered
            }
            Self::Reentered => {
                if !ui.get_upload_directory().ends_with("目录中文") {
                    return false;
                }
                Self::Settled(std::time::Instant::now())
            }
            Self::Settled(since) => {
                // Let Fluent finish the checkbox color transition on recycled rows.
                if since.elapsed() < std::time::Duration::from_millis(250) {
                    return false;
                }
                let basket = ui.get_upload_basket();
                assert_eq!(basket.row_count(), 2);
                assert!(rows.iter().any(|r| r.name == "child.txt" && r.selected));
                assert_eq!(rows.iter().filter(|r| r.selected).count(), 1);
                assert!(basket.iter().all(|r| !r.directory));
                assert!(crate::workspace_probe::capture(
                    ui,
                    "upload-folder-reentered"
                ));
                let sibling = basket.iter().find(|r| r.name == "a.txt").unwrap();
                ui.invoke_upload_remove(sibling.path);
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                up(ui, key);
                Self::KeyboardParent
            }
            Self::KeyboardParent => {
                if !rows.iter().any(|r| r.name == "目录中文") {
                    return false;
                }
                ui.invoke_focus_upload_list();
                assert!(key(ui, "Home", ctrl, false, false));
                assert_eq!(
                    rows.row_data(ui.get_upload_active() as usize).unwrap().name,
                    "目录中文"
                );
                assert_eq!(
                    ui.get_upload_basket().row_data(0).unwrap().name,
                    "child.txt"
                );
                assert!(key(ui, "Space", Modifiers::default(), false, false));
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                assert_eq!(ui.get_upload_basket().row_data(0).unwrap().name, "目录中文");
                assert!(key(ui, "Enter", Modifiers::default(), false, false));
                Self::KeyboardChild
            }
            Self::KeyboardChild => {
                if !ui.get_upload_directory().ends_with("目录中文") {
                    return false;
                }
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                assert_eq!(ui.get_upload_basket().row_data(0).unwrap().name, "目录中文");
                ui.invoke_upload_clear();
                upload::pointer(ui, "child.txt", true);
                ui.invoke_upload_navigate(port.stress_path().into());
                Self::Large
            }
            Self::Large => {
                ui.invoke_focus_upload_list();
                let shift = Modifiers {
                    shift: true,
                    ..Default::default()
                };
                let page = (ui.get_upload_rows_height() / 32.).floor() as usize;
                assert!(page > 1);
                assert!(key(ui, "Home", ctrl, false, false));
                assert_eq!(ui.get_upload_active(), 0);
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                assert!(key(ui, "PageDown", shift, false, false));
                assert_eq!(ui.get_upload_active() as usize, page);
                let checked = rows.iter().filter(|r| r.selected).count();
                println!("Picker keyboard range: 0..={page}, checked={checked}");
                assert_eq!(
                    checked,
                    page + 1,
                    "range must include the first focused row"
                );
                assert!(rows.iter().take(page + 1).all(|r| r.selected));
                assert_eq!(ui.get_upload_basket().row_count(), page + 2);
                assert!(ui.get_upload_basket().iter().any(|r| r.name == "child.txt"));
                assert!(crate::workspace_probe::capture(ui, "upload-keyboard-range"));
                assert!(key(ui, "End", shift, false, false));
                assert!(ui.get_upload_error().contains("256"));
                assert_eq!(ui.get_upload_basket().row_count(), page + 2);
                assert!(key(ui, "Home", shift, false, false));
                assert_eq!(ui.get_upload_basket().row_count(), 2);
                assert!(rows.row_data(0).unwrap().selected);
                assert!(key(ui, "Space", ctrl, false, false));
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                key(ui, "KeyA", ctrl, false, false);
                assert!(ui.get_upload_error().contains("256"));
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                assert_eq!(
                    ui.get_upload_basket().row_data(0).unwrap().name,
                    "child.txt"
                );
                ui.set_upload_scroll_y(-5000. * 32. - 4.);
                Self::Middle
            }
            Self::Middle => {
                assert_eq!(ui.get_upload_scroll_y(), -160004.);
                super::point(ui, ui.get_upload_rows_x() + 65., click_position(ui).y);
                Self::Hover(std::time::Instant::now())
            }
            Self::Hover(start) => {
                if start.elapsed() < std::time::Duration::from_millis(550) {
                    return false;
                }
                assert_eq!(ui.get_upload_hint(), rows.row_data(5002).unwrap().name);
                assert_eq!(ui.get_upload_basket().row_count(), 1);
                assert!(crate::workspace_probe::capture(ui, "upload-name-hint"));
                let position = click_position(ui);
                press(ui, position);
                ui.set_upload_scroll_y(-7000. * 32. - 4.);
                Self::Recycled(position)
            }
            Self::Recycled(position) => {
                assert!(ui.get_upload_hint().is_empty());
                release(ui, position);
                assert_eq!(
                    ui.get_upload_basket().row_count(),
                    1,
                    "recycled row selected on release"
                );
                Self::Select
            }
            Self::Select => {
                let position = click_position(ui);
                press(ui, position);
                release(ui, position);
                assert!(rows.row_data(7002).unwrap().selected);
                assert_eq!(ui.get_upload_basket().row_count(), 2);
                assert!(ui.get_upload_error().is_empty());
                assert!(crate::workspace_probe::capture(ui, "upload-large"));
                let missing = format!("{}/missing", port.stress_path());
                let token = rows.row_data(7002).unwrap().token;
                ui.set_upload_path(missing.clone().into());
                ui.invoke_upload_navigate(missing.into());
                Self::ReadFailed(token)
            }
            Self::ReadFailed(ref old) => {
                let row = rows.row_data(7002).unwrap();
                if row.token == *old {
                    return false;
                }
                assert!(!ui.get_upload_error().is_empty());
                assert_eq!(ui.get_upload_directory(), port.stress_path());
                assert!(ui.get_upload_path().ends_with("/missing"));
                assert!(row.selected);
                assert_eq!(ui.get_upload_basket().row_count(), 2);
                println!(
                    "Picker after failed navigation: active={}, y={}",
                    ui.get_upload_active(),
                    ui.get_upload_scroll_y()
                );
                assert!(crate::workspace_probe::capture(ui, "upload-read-failure"));
                assert_eq!(ui.get_upload_active(), 7002);
                assert_eq!(ui.get_upload_scroll_y(), -224004.);
                // A delayed click from before the failed read must not toggle this entry.
                ui.invoke_upload_select(row.path, old.clone(), true, false);
                assert!(rows.row_data(7002).unwrap().selected);
                assert!(key(ui, "Space", ctrl, false, false));
                assert!(!rows.row_data(7002).unwrap().selected);
                assert!(ui.get_upload_path().ends_with("/missing"));
                assert!(!ui.get_upload_error().is_empty());
                assert!(key(ui, "Space", ctrl, false, false));
                assert_eq!(ui.get_upload_basket().row_count(), 2);
                ui.invoke_upload_refresh();
                Self::Retried(row.token)
            }
            Self::Retried(ref old) => {
                let row = rows.row_data(7002).unwrap();
                if row.token == *old {
                    return false;
                }
                assert!(!ui.get_upload_error().is_empty());
                assert!(ui.get_upload_path().ends_with("/missing"));
                assert_eq!(ui.get_upload_active(), 7002);
                assert_eq!(ui.get_upload_scroll_y(), -224004.);
                ui.set_upload_path(port.stress_path().into());
                port.reverse_next_list();
                ui.invoke_upload_refresh();
                Self::Reordered(row.token)
            }
            Self::Reordered(ref old) => {
                let row = rows.row_data(2997).unwrap();
                if row.token == *old {
                    return false;
                }
                assert!(ui.get_upload_error().is_empty());
                assert_eq!(ui.get_upload_active(), 2997);
                assert_eq!(row.name, "本地文件-07002.txt");
                assert!(row.selected);
                assert!(!rows.row_data(7002).unwrap().selected);
                let top = 2997. * 32. + ui.get_upload_scroll_y();
                assert_eq!(top, 60.);
                println!("Picker after reordered refresh: active=2997, original file at {top}px");
                assert!(crate::workspace_probe::capture(ui, "upload-read-reordered"));
                ui.invoke_upload_refresh();
                Self::Refreshed(row.token)
            }
            Self::Refreshed(ref old) => {
                let row = rows.row_data(7002).unwrap();
                if row.token == *old {
                    return false;
                }
                assert!(ui.get_upload_error().is_empty());
                assert_eq!(ui.get_upload_path(), port.stress_path());
                assert_eq!(ui.get_upload_active(), 7002);
                assert_eq!(ui.get_upload_scroll_y(), -224004.);
                assert!(row.selected);
                assert_eq!(ui.get_upload_basket().row_count(), 2);
                assert!(crate::workspace_probe::capture(ui, "upload-read-recovered"));
                for i in [7000, 7001, 7003, 5002] {
                    let row = rows.row_data(i).unwrap();
                    ui.invoke_upload_select(row.path, row.token, true, false);
                }
                Self::Basket
            }
            Self::Basket => {
                assert_eq!(ui.get_upload_basket().row_count(), 6);
                assert_eq!(ui.get_upload_basket_offset(), -82.);
                assert_eq!(
                    ui.get_upload_basket_right() - ui.get_upload_remove_right(),
                    18.
                );
                super::point(
                    ui,
                    ui.get_upload_basket_x() + 3.,
                    ui.get_upload_basket_y() + 72.,
                );
                Self::BasketHint(std::time::Instant::now())
            }
            Self::BasketHint(start) => {
                if start.elapsed() < std::time::Duration::from_millis(550) {
                    return false;
                }
                assert_eq!(ui.get_upload_hint(), rows.row_data(5002).unwrap().path);
                assert!(crate::workspace_probe::capture(ui, "upload-basket-hint"));
                scroll_basket(ui, 250.);
                Self::ScrolledUp
            }
            Self::ScrolledUp => {
                assert!(ui.get_upload_hint().is_empty());
                assert_eq!(ui.get_upload_basket_offset(), 0.);
                assert_eq!(ui.get_upload_scroll_y(), -224004.);
                scroll_basket(ui, -250.);
                Self::RemoveLast
            }
            Self::RemoveLast => {
                assert_eq!(ui.get_upload_basket_offset(), -82.);
                // Near the edge previously covered by the vertical bar.
                let p = LogicalPosition::new(
                    ui.get_upload_remove_right() - 3.,
                    ui.get_upload_basket_y() + 72.,
                );
                press(ui, p);
                release(ui, p);
                Self::Removed
            }
            Self::Removed => {
                assert_eq!(ui.get_upload_basket().row_count(), 5);
                assert!(!rows.row_data(5002).unwrap().selected);
                assert_eq!(ui.get_upload_basket_offset(), -54.);
                for i in [7000, 7001, 7003] {
                    ui.invoke_upload_remove(rows.row_data(i).unwrap().path);
                }
                assert_eq!(ui.get_upload_basket_offset(), 0.);
                assert_eq!(
                    ui.get_upload_basket_right() - ui.get_upload_remove_right(),
                    4.
                );
                assert!(rows.row_data(7002).unwrap().selected);
                assert!(ui.get_upload_basket().iter().any(|r| r.name == "child.txt"));
                ui.invoke_focus_upload_list();
                key(ui, "End", ctrl, false, false);
                Self::Bottom
            }
            Self::Bottom => {
                assert_eq!(ui.get_upload_active(), 9999);
                assert!(ui.get_upload_scroll_y() + 320000. <= ui.get_upload_rows_height() + 1.);
                ui.window().set_size(slint::LogicalSize::new(960., 640.));
                Self::NarrowBottom
            }
            Self::NarrowBottom => {
                if ui.window().size().height as f32 / ui.window().scale_factor() > 641. {
                    return false;
                }
                let bottom = ui.get_upload_scroll_y() + 320000.;
                let height = ui.get_upload_rows_height();
                println!("Picker after resize: last row bottom={bottom}, viewport={height}");
                assert!(crate::workspace_probe::capture(ui, "upload-narrow-end"));
                assert!(
                    (bottom - height).abs() < 1.,
                    "focused last row outside resized viewport"
                );
                assert_eq!(ui.get_upload_active(), 9999);
                let page = (height / 32.).floor() as usize;
                assert!(page > 1);
                assert!(key(ui, "PageUp", ctrl, false, false));
                Self::PageUp(9999 - page)
            }
            Self::PageUp(i) => {
                assert_eq!(ui.get_upload_active() as usize, i);
                assert_eq!(ui.get_upload_basket().row_count(), 2);
                let y = ui.get_upload_scroll_y() + i as f32 * 32.;
                assert!(y >= 0. && y + 32. <= ui.get_upload_rows_height() + 1.);
                assert!(key(ui, "PageDown", ctrl, true, false));
                Self::PageDown
            }
            Self::PageDown => {
                assert_eq!(ui.get_upload_active(), 9999);
                assert_eq!(ui.get_upload_basket().row_count(), 2);
                assert!(ui.get_upload_basket().iter().any(|r| r.name == "child.txt"));
                assert!(ui.get_upload_rows().row_data(7002).unwrap().selected);
                ui.window().set_size(slint::LogicalSize::new(1440., 920.));
                key(ui, "Home", ctrl, false, false);
                Self::Top
            }
            Self::Top => {
                assert_eq!(ui.get_upload_active(), 0);
                assert_eq!(ui.get_upload_scroll_y(), 0.);
                assert_eq!(ui.get_upload_basket().row_count(), 2);
                println!("picker: mixed selection, double click and child only, 10000 entries, {} live rows, atomic limit, recycled press, basket hint, scroll and removal, resize, paging and Home/End passed",ui.get_upload_rendered_rows());
                return true;
            }
        };
        false
    }
}
