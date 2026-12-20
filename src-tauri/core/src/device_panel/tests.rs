use super::*;
use crate::models::{AppError, DeviceMetricSample};
use tokio::sync::oneshot;
type Reply = oneshot::Sender<Result<DeviceMetricsSnapshot, AppError>>;
#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<(Target, Reply)>>,
}
impl Store for Fake {
    fn snapshot(&self, t: Target) -> FutureResult<'_, DeviceMetricsSnapshot> {
        let (tx, rx) = oneshot::channel();
        self.calls.lock().unwrap().push((t, tx));
        Box::pin(async { rx.await.unwrap() })
    }
}
fn target() -> Target {
    Target {
        tab: uuid::Uuid::new_v4(),
        generation: 1,
        connection: uuid::Uuid::new_v4().to_string(),
    }
}
fn setup() -> (Controller, Arc<Fake>, Target) {
    let f = Arc::new(Fake::default());
    (
        Controller::new(f.clone(), tokio::runtime::Handle::current()),
        f,
        target(),
    )
}
fn sample(t: u64, v: Option<u8>) -> DeviceMetricSample {
    DeviceMetricSample {
        sampled_at_ms: t,
        cpu_percent: v,
        memory_percent: v,
        network_download_bytes_per_second: None,
        network_upload_bytes_per_second: None,
    }
}
fn snapshot(t: &Target, end: u64) -> DeviceMetricsSnapshot {
    DeviceMetricsSnapshot {
        connection_id: t.connection.clone(),
        status: None,
        history: vec![sample(end, Some(50))],
        window_end_ms: end,
    }
}
async fn until(mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::task::yield_now().await
    }
    assert!(f())
}
async fn reply(c: &Controller, f: &Fake, t: &Target, v: DeviceMetricsSnapshot) {
    let rev = c.status(t).revision;
    until(|| !f.calls.lock().unwrap().is_empty()).await;
    f.calls.lock().unwrap().remove(0).1.send(Ok(v)).unwrap();
    until(|| c.status(t).revision != rev).await;
}
#[tokio::test(start_paused = true)]
async fn initial_retry_is_fast_bounded_and_regular_reads_never_overlap() {
    let (c, f, t) = setup();
    let live = [t.clone()];
    c.tick(Some(t.clone()), &live);
    until(|| f.calls.lock().unwrap().len() == 1).await;
    for _ in 0..20 {
        c.tick(Some(t.clone()), &live)
    }
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    reply(
        &c,
        &f,
        &t,
        DeviceMetricsSnapshot {
            connection_id: t.connection.clone(),
            status: None,
            history: vec![],
            window_end_ms: 0,
        },
    )
    .await;
    assert!(c.status(&t).loading);
    tokio::time::advance(INITIAL).await;
    c.tick(Some(t.clone()), &live);
    reply(&c, &f, &t, snapshot(&t, 5)).await;
    assert!(!c.status(&t).loading);
    c.tick(Some(t.clone()), &live);
    assert!(f.calls.lock().unwrap().is_empty());
    tokio::time::advance(POLL).await;
    c.tick(Some(t.clone()), &live);
    until(|| f.calls.lock().unwrap().len() == 1).await;
}
#[tokio::test(start_paused = true)]
async fn hung_read_times_out_loading_without_cancel_or_overlapping_requests() {
    let (c, f, t) = setup();
    c.tick(Some(t.clone()), std::slice::from_ref(&t));
    until(|| f.calls.lock().unwrap().len() == 1).await;
    tokio::time::advance(DEADLINE).await;
    c.tick(Some(t.clone()), std::slice::from_ref(&t));
    assert!(!c.status(&t).loading);
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    reply(&c, &f, &t, snapshot(&t, 10)).await;
    assert!(c.status(&t).snapshot.is_some());
}
#[tokio::test(start_paused = true)]
async fn hidden_and_rebound_views_reuse_one_pending_read_and_complete_history() {
    let (c, f, t) = setup();
    let live = [t.clone()];
    c.tick(Some(t.clone()), &live);
    until(|| f.calls.lock().unwrap().len() == 1).await;
    c.pause();
    tokio::time::advance(POLL).await;
    c.tick(None, &live);
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    let view = c.clone();
    view.tick(Some(t.clone()), &live);
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    reply(&c, &f, &t, snapshot(&t, 20)).await;
    view.pause();
    tokio::time::advance(POLL).await;
    view.tick(Some(t.clone()), &live);
    let v = snapshot(&t, 25);
    reply(&view, &f, &t, v).await;
    assert_eq!(view.status(&t).snapshot.unwrap().history.len(), 1);
}
#[tokio::test(start_paused = true)]
async fn old_connection_and_removed_tabs_cannot_publish_or_clear_new_requests() {
    let (c, f, t) = setup();
    c.tick(Some(t.clone()), std::slice::from_ref(&t));
    until(|| f.calls.lock().unwrap().len() == 1).await;
    let old = f.calls.lock().unwrap().remove(0).1;
    let mut next = t.clone();
    next.connection = "new".into();
    next.generation += 1;
    c.tick(Some(next.clone()), &[next.clone()]);
    until(|| f.calls.lock().unwrap().len() == 1).await;
    old.send(Ok(snapshot(&t, 100))).unwrap();
    tokio::task::yield_now().await;
    assert!(c.status(&next).snapshot.is_none());
    reply(&c, &f, &next, snapshot(&next, 5)).await;
    assert_eq!(c.status(&next).snapshot.unwrap().connection_id, "new");
    tokio::time::advance(POLL).await;
    c.tick(Some(next.clone()), &[next.clone()]);
    until(|| f.calls.lock().unwrap().len() == 1).await;
    c.tick(None, &[]);
    let old = f.calls.lock().unwrap().remove(0).1;
    old.send(Ok(snapshot(&next, 10))).unwrap();
    tokio::task::yield_now().await;
    assert!(c.status(&next).snapshot.is_none());
}
#[tokio::test(start_paused = true)]
async fn two_tabs_keep_independent_cache_and_stale_empty_or_failed_reads_keep_last_result() {
    let (c, f, a) = setup();
    let b = target();
    let live = [a.clone(), b.clone()];
    c.tick(Some(a.clone()), &live);
    reply(&c, &f, &a, snapshot(&a, 40)).await;
    c.tick(Some(b.clone()), &live);
    reply(&c, &f, &b, snapshot(&b, 10)).await;
    assert_eq!(c.status(&a).snapshot.unwrap().window_end_ms, 40);
    c.tick(Some(a.clone()), &live);
    until(|| !f.calls.lock().unwrap().is_empty()).await;
    f.calls
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Ok(snapshot(&b, 99)))
        .unwrap();
    tokio::task::yield_now().await;
    assert_eq!(c.status(&a).snapshot.unwrap().window_end_ms, 40);
    for v in [
        snapshot(&a, 39),
        DeviceMetricsSnapshot {
            connection_id: a.connection.clone(),
            status: None,
            history: vec![],
            window_end_ms: 50,
        },
    ] {
        tokio::time::advance(POLL).await;
        c.tick(Some(a.clone()), &live);
        until(|| !f.calls.lock().unwrap().is_empty()).await;
        f.calls.lock().unwrap().remove(0).1.send(Ok(v)).unwrap();
        tokio::task::yield_now().await;
        assert_eq!(c.status(&a).snapshot.unwrap().window_end_ms, 40);
    }
    tokio::time::advance(POLL).await;
    c.tick(Some(a.clone()), &live);
    until(|| !f.calls.lock().unwrap().is_empty()).await;
    f.calls
        .lock()
        .unwrap()
        .remove(0)
        .1
        .send(Err(AppError::Internal("cache unavailable".into())))
        .unwrap();
    tokio::task::yield_now().await;
    assert_eq!(c.status(&a).snapshot.unwrap().window_end_ms, 40);
}
#[test]
fn plots_use_backend_clock_preserve_gaps_and_never_stretch_short_histories() {
    let t = target();
    let mut s = snapshot(&t, 100);
    s.history = vec![
        sample(0, Some(0)),
        sample(50, None),
        sample(75, Some(255)),
        sample(100, Some(50)),
        sample(101, Some(0)),
    ];
    let lines = sparkline(&s, false);
    assert_eq!(lines.len(), 3);
    assert!(lines[0].x1 > 0.99);
    assert!(lines[1].dot);
    assert_eq!(lines[1].y1, 0.);
    assert!(!lines[2].dot);
    assert_eq!(lines[2].x2, 1.);
    assert_eq!(lines[2].y2, 0.5);
    s.window_end_ms = HISTORY_MS + 100;
    assert_eq!(sparkline(&s, true).len(), 2);
    assert_eq!(sparkline(&s, true)[0].x1, 0.);
    s.history.clear();
    assert!(sparkline(&s, false).is_empty());
}

#[tokio::test(start_paused = true)]
async fn cache_history_remains_bounded_and_backend_timestamps_are_not_rebased() {
    let (c, f, t) = setup();
    c.tick(Some(t.clone()), std::slice::from_ref(&t));
    let mut v = snapshot(&t, 700_000);
    v.history = (0..1000).map(|i| sample(i * 1000, Some(1))).collect();
    reply(&c, &f, &t, v).await;
    let s = c.status(&t).snapshot.unwrap();
    assert_eq!(s.history.len(), 121);
    assert_eq!(s.history[0].sampled_at_ms, 580_000);
    assert_eq!(s.history.last().unwrap().sampled_at_ms, 700_000);
    assert_eq!(s.window_end_ms, 700_000);
}
