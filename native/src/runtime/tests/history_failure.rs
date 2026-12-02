//! History failure must survive view/tab disposal and the shared application shutdown.
use super::*;

async fn command(host: &FakeHost, terminal: &TerminalHandle, text: &str) {
    output(host, terminal)
        .data(format!("\x1b]633;B\x07\x1b]633;E;{text}\x07\x1b]633;C\x07").as_bytes())
        .await
        .unwrap();
}

#[tokio::test]
async fn failed_history_keeps_the_terminal_usable_but_shutdown_cannot_report_success() {
    let host = Arc::new(FakeHost::default());
    host.fail_record.store(true, Ordering::SeqCst);
    let app = workspace(&host, false);
    let terminal = running(&app).await;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    command(&host, &terminal, "echo failed history").await;
    eventually(|| terminal.snapshot().issue.as_deref() == Some("fixture history write error"))
        .await;
    assert_eq!(terminal.snapshot().phase, Phase::Running);
    terminal
        .input(TerminalInput::Write(b"still usable".to_vec()))
        .await
        .unwrap();
    eventually(|| !host.writes.lock().unwrap().is_empty()).await;
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(terminal.generation(), generation);
    app.close_tab(terminal.id());
    terminal.closed().await.unwrap();
    let error = app.shutdown().await.unwrap_err().to_string();
    assert!(error.contains("Command history:"), "{error}");
    assert!(error.contains("1 record(s)"), "{error}");
    assert_eq!(host.recording.load(Ordering::SeqCst), 1);
    assert!(host.commands.lock().unwrap().is_empty());
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn disposed_tabs_and_cancelled_shutdown_observers_do_not_lose_failed_record_results() {
    let host = Arc::new(FakeHost::default());
    host.fail_record.store(true, Ordering::SeqCst);
    host.record_gate.send_replace(false);
    let app = workspace(&host, false);
    let terminal = running(&app).await;
    let weak = Arc::downgrade(&terminal.0);
    for n in 0..3 {
        command(&host, &terminal, &format!("echo private-history-{n}")).await;
    }
    output(&host, &terminal)
        .data(b"\x1b]0;history-accepted\x07")
        .await
        .unwrap();
    eventually(|| terminal.snapshot().title == "history-accepted").await;
    app.close_tab(terminal.id());
    terminal.closed().await.unwrap();
    drop(terminal);
    eventually(|| weak.upgrade().is_none()).await;
    let copy = app.clone();
    let observer = tokio::spawn(async move { copy.shutdown().await });
    eventually(|| host.shutdowns.load(Ordering::SeqCst) == 1).await;
    observer.abort();
    assert!(observer.await.unwrap_err().is_cancelled());
    assert!(timeout(Duration::from_millis(30), app.shutdown())
        .await
        .is_err());
    host.record_gate.send_replace(true);
    let error = timeout(Duration::from_secs(3), app.shutdown())
        .await
        .unwrap()
        .unwrap_err()
        .to_string();
    assert!(error.contains("3 record(s)"), "{error}");
    assert!(!error.contains("private-history"));
    assert_eq!(app.shutdown().await.unwrap_err().to_string(), error);
    assert_eq!(host.recording.load(Ordering::SeqCst), 3);
    assert_eq!(host.errors.lock().unwrap().len(), 3);
    assert!(host.commands.lock().unwrap().is_empty());
    assert_eq!(host.shutdowns.load(Ordering::SeqCst), 1);
    assert!(app.registry.lock().unwrap().terminals.is_empty());
}

#[tokio::test]
async fn later_history_success_is_drained_without_erasing_earlier_failure_or_transport_error() {
    let host = Arc::new(FakeHost::default());
    host.fail_record.store(true, Ordering::SeqCst);
    let app = workspace(&host, false);
    let terminal = running(&app).await;
    command(&host, &terminal, "echo private-history-failed").await;
    eventually(|| host.errors.lock().unwrap().len() == 1).await;
    host.fail_record.store(false, Ordering::SeqCst);
    for text in ["echo recovered one", "echo recovered two"] {
        command(&host, &terminal, text).await;
    }
    output(&host, &terminal)
        .data(b"\x1b]0;history-recovered\x07")
        .await
        .unwrap();
    eventually(|| terminal.snapshot().title == "history-recovered").await;
    host.fail_close.store(true, Ordering::SeqCst);
    let error = app.shutdown().await.unwrap_err().to_string();
    assert!(error.contains("fixture close error"), "{error}");
    assert!(error.contains("Command history:"), "{error}");
    assert!(error.contains("1 record(s)"), "{error}");
    assert!(!error.contains("private-history"));
    assert_eq!(host.recording.load(Ordering::SeqCst), 3);
    assert_eq!(
        *host.commands.lock().unwrap(),
        ["echo recovered one", "echo recovered two"]
    );
    assert_eq!(host.closes.load(Ordering::SeqCst), 1);
}
