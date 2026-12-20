//! Large model in the compiled viewport. Controlled rows, real pointer dispatch and tab switches.
use super::*;
use fstty_core::models::{FileEntry, FileKind};

pub(super) const PATH: &str = "/large";
const COUNT: usize = 10_000;

pub(super) fn entries() -> Vec<FileEntry> {
    (0..COUNT)
        .map(|i| {
            let suffix = if matches!(i, 1 | 2 | 5002) {
                "-同一项目的长文件名-012345678901234567890123456789-最终确认版"
            } else {
                ""
            };
            edit::entry(&format!("{PATH}/条目-{i:04}{suffix}.txt"), FileKind::File)
        })
        .collect()
}
fn check(view: &View, index: usize) {
    assert_eq!(view.points.len(), COUNT);
    let (_, _, _, height) = view.bounds;
    assert!(view.rendered_rows > 0 && view.rendered_rows <= (height / 28.).ceil() as i32 + 2);
    let (_, _, y) = view.points[index];
    assert!(
        y >= view.bounds.1 + 24. && y < view.bounds.1 + height,
        "row {index}, center {y}, bounds {:?}",
        view.bounds
    );
}

pub(super) async fn exercise(d: &Driver, f: &Fixture, a: Uuid, b: Uuid) -> io::Result<()> {
    d.send(Command::Navigate(PATH)).await?;
    let top = d.settled(PATH).await?;
    check(&top, 0);
    let writes = f.writes.lock().unwrap().len();
    let (_, x, y) = top.points[0];
    d.send(Command::Pointer(x, y, 0)).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(d.send(Command::Read).await?.file_hint.is_empty());
    for i in [1, 2] {
        let (path, x, y) = &top.points[i];
        d.send(Command::Pointer(*x, *y, 0)).await?;
        tokio::time::sleep(Duration::from_millis(550)).await;
        let hovered = d.send(Command::Read).await?;
        assert_eq!(hovered.file_hint, path.rsplit('/').next().unwrap());
        assert_eq!(hovered.selected, top.selected);
    }
    d.send(Command::Capture("file-name-hint")).await?;
    d.send(Command::Scroll(-28. * 5000. - 3.5)).await?;
    let middle = d.send(Command::Read).await?;
    assert!(middle.file_hint.is_empty(), "stale hint after scroll");
    check(&middle, 5002);
    let (path, x, y) = middle.points[5002].clone();
    d.send(Command::Pointer(x, y, 0)).await?;
    tokio::time::sleep(Duration::from_millis(550)).await;
    assert_eq!(
        d.send(Command::Read).await?.file_hint,
        path.rsplit('/').next().unwrap()
    );
    d.send(Command::Pointer(x, y, 1)).await?;
    d.send(Command::Pointer(x, y, 2)).await?;
    assert!(d.send(Command::Read).await?.file_hint.is_empty());
    assert_eq!(
        d.send(Command::Read).await?.selected.as_slice(),
        std::slice::from_ref(&path)
    );
    d.send(Command::Tab(b)).await?;
    assert!(d.settled("/home/B").await?.selected.is_empty());
    d.send(Command::Tab(a)).await?;
    let restored = d.settled(PATH).await?;
    check(&restored, 5002);
    assert_eq!(restored.selected, [path]);
    d.send(Command::Blur).await?;
    d.send(Command::HostKey("End", false, false)).await?;
    let last = d.send(Command::Read).await?;
    check(&last, COUNT - 1);
    let bottom = last.points[COUNT - 1].2 + 14.;
    assert!(
        (bottom - last.bounds.1 - last.bounds.3).abs() < 1.,
        "End must reveal the entire last row above the horizontal bar"
    );
    assert_eq!(last.selected, ["/large/条目-9999.txt"]);
    d.send(Command::Capture("large-directory-end")).await?;
    d.send(Command::Resize).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let small = loop {
        let v = d.send(Command::Read).await?;
        if v.bounds.3 < last.bounds.3
            && (v.points[COUNT - 1].2 + 14. - v.bounds.1 - v.bounds.3).abs() < 1.
        {
            break v;
        }
        if tokio::time::Instant::now() > deadline {
            return Err(io::Error::other(format!(
                "End after resize: height {} -> {}, last row bottom {}",
                last.bounds.3,
                v.bounds.3,
                v.points[COUNT - 1].2 + 14. - v.bounds.1
            )));
        }
    };
    assert_eq!(small.active_row, (COUNT - 1) as i32);
    assert_eq!(small.selected, last.selected);
    d.send(Command::Capture("large-narrow-end")).await?;
    let page = ((small.bounds.3 - 24.) / 28.).floor() as usize;
    let ctrl = fstty_core::font_input::Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let shift = fstty_core::font_input::Modifiers {
        shift: true,
        ..Default::default()
    };
    let up = d.send(Command::ModifiedKey("PageUp", ctrl)).await?;
    assert_eq!(up.active_row as usize, COUNT - 1 - page);
    check(&up, COUNT - 1 - page);
    assert_eq!(up.selected, last.selected);
    d.send(Command::HostKey("PageDown", false, true)).await?;
    assert_eq!(d.send(Command::Read).await?.active_row, up.active_row);
    let range = d.send(Command::ModifiedKey("PageUp", shift)).await?;
    assert_eq!(range.selected.len(), 2 * page + 1);
    let shorter = d.send(Command::ModifiedKey("PageDown", shift)).await?;
    assert_eq!(shorter.selected.len(), page + 1);
    d.send(Command::HostKey("PageDown", true, false)).await?;
    assert_eq!(d.send(Command::Read).await?.selected, last.selected);
    d.send(Command::SelectAll).await?;
    assert_eq!(d.send(Command::Read).await?.selected.len(), COUNT);
    d.send(Command::HostKey("Home", false, false)).await?;
    let first = d.send(Command::Read).await?;
    check(&first, 0);
    assert_eq!(first.selected, ["/large/条目-0000.txt"]);
    assert_eq!(f.queries().iter().filter(|(_, p)| p == PATH).count(), 1);
    assert_eq!(f.writes.lock().unwrap().len(), writes);
    println!("Large directory: {COUNT} entries, {} rendered rows at {:.1}px view height, middle click, restored scroll, resize, paging, End, Ctrl+A and Home passed.",first.rendered_rows,first.bounds.3);
    Ok(())
}
