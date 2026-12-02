//! Pending input is cancelled by the close request, independently of Host cleanup duration.
use super::*;

async fn blocked_history() -> (Arc<FakeHost>, Workspace, TerminalHandle) {
    let host = Arc::new(FakeHost::default());
    host.record_gate.send_replace(false);
    host.close_gate.send_replace(false);
    let app = workspace(&host, false);
    let terminal = running(&app).await;
    let records = (0..1000)
        .map(|i| format!("\x1b]633;B\x07\x1b]633;E;echo {i}\x07\x1b]633;C\x07"))
        .collect::<String>();
    output(&host, &terminal)
        .data(records.as_bytes())
        .await
        .unwrap();
    // This observes a suspended submit, not merely a momentarily full queue.
    eventually(|| app.history_writer.blocked()).await;
    (host, app, terminal)
}
async fn cleanup(host: &FakeHost, app: &Workspace, terminal: &TerminalHandle) {
    host.close_gate.send_replace(true);
    host.record_gate.send_replace(true);
    timeout(Duration::from_secs(3), terminal.closed())
        .await
        .unwrap()
        .unwrap();
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn enqueued_input_replies_stop_before_the_host_close_finishes() {
    let (host, app, terminal) = blocked_history().await;
    let screen = terminal.screen().unwrap();
    let size = screen.lock().unwrap().size();
    let capacity = terminal.0.input.capacity();
    let mut calls = Vec::new();
    for input in [
        TerminalInput::Write(vec![0, 255, 27, 91, 77, 128]),
        TerminalInput::History("echo pending history".into()),
        TerminalInput::Resize(TerminalSize::new(90, 20)),
    ] {
        let t = terminal.clone();
        calls.push(tokio::spawn(async move { t.input(input).await }));
    }
    eventually(|| terminal.0.input.capacity() == capacity - calls.len()).await;
    terminal.request_close();
    eventually(|| host.closes.load(Ordering::SeqCst) == 1).await;
    let mut observed = Vec::new();
    for call in &mut calls {
        observed.push(timeout(Duration::from_millis(150), call).await);
    }
    let still_closing = terminal.0.completion.borrow().is_none();
    cleanup(&host, &app, &terminal).await;
    for (call, result) in calls.into_iter().zip(observed) {
        if result.is_err() {
            assert!(call.await.unwrap().is_err());
        }
        assert!(
            matches!(result,Ok(Ok(Err(ref error))) if error.kind()==io::ErrorKind::BrokenPipe),
            "input reply waited for Host cleanup: {result:?}"
        );
    }
    assert!(still_closing);
    assert!(host.writes.lock().unwrap().is_empty());
    assert_eq!(screen.lock().unwrap().size(), size);
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn full_input_queue_stays_close_interruptible_and_repeated_close_sends_nothing() {
    let (host, app, terminal) = blocked_history().await;
    for _ in 0..terminal.0.input.max_capacity() {
        terminal.try_input(TerminalInput::Write(vec![42])).unwrap();
    }
    assert_eq!(terminal.0.input.capacity(), 0);
    assert_eq!(
        terminal
            .try_input(TerminalInput::Write(vec![43]))
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    let t = terminal.clone();
    let (started, ready) = oneshot::channel();
    let mut call = tokio::spawn(async move {
        started.send(()).unwrap();
        t.input(TerminalInput::Write(vec![44])).await
    });
    ready.await.unwrap();
    assert!(!call.is_finished());
    terminal.request_close();
    terminal.request_close();
    eventually(|| host.closes.load(Ordering::SeqCst) == 1).await;
    let observed = timeout(Duration::from_millis(150), &mut call).await;
    let still_closing = terminal.0.completion.borrow().is_none();
    let late = terminal.input(TerminalInput::Write(b"late".to_vec())).await;
    cleanup(&host, &app, &terminal).await;
    if observed.is_err() {
        assert!(call.await.unwrap().is_err());
    }
    assert!(matches!(observed,Ok(Ok(Err(ref error))) if error.kind()==io::ErrorKind::BrokenPipe));
    assert_eq!(late.unwrap_err().kind(), io::ErrorKind::NotConnected);
    assert!(still_closing);
    assert!(host.writes.lock().unwrap().is_empty());
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
}
