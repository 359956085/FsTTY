//! Transport completion stops input before cleanup, without changing the original outcome.
use super::*;

enum Ending {
    Output(TerminalOutput),
    #[cfg(feature = "sdk-next")]
    WriteFailure,
    #[cfg(feature = "sdk-next")]
    OutputEof,
}

async fn check_end(message: Ending, expected: Phase) {
    let host = Arc::new(FakeHost::default());
    host.close_gate.send_replace(false);
    let app = workspace(&host, false);
    let terminal = running(&app).await;
    let other = running(&app).await;
    let screen = terminal.screen().unwrap();
    let generation = terminal.generation();
    output(&host, &terminal)
        .data(b"kept output\r\n\x1b]0;ready-to-end\x07")
        .await
        .unwrap();
    eventually(|| terminal.snapshot().title == "ready-to-end").await;
    let row = screen.lock().unwrap().row(0);
    match message {
        Ending::Output(message) => output(&host, &terminal).send(message).await.unwrap(),
        #[cfg(feature = "sdk-next")]
        Ending::WriteFailure => {
            host.fail_write.store(true, Ordering::SeqCst);
            let _ = terminal
                .input(TerminalInput::Write(b"trigger writer failure".to_vec()))
                .await;
        }
        #[cfg(feature = "sdk-next")]
        Ending::OutputEof => {
            host.outputs
                .lock()
                .unwrap()
                .remove(&terminal.id().to_string());
        }
    }
    eventually(|| host.closes.load(Ordering::SeqCst) == 1).await;
    host.fail_write.store(false, Ordering::SeqCst);
    let accepts = terminal.accepts_input();
    let late_try = terminal.try_input(TerminalInput::Write(b"late-try".to_vec()));
    let t = terminal.clone();
    let mut late_call =
        tokio::spawn(async move { t.input(TerminalInput::Write(b"late-async".to_vec())).await });
    let late_result = timeout(Duration::from_millis(150), &mut late_call).await;
    let still_cleaning = terminal.0.completion.borrow().is_none();
    let other_accepts = other.accepts_input();
    other
        .input(TerminalInput::Write(b"healthy-peer".to_vec()))
        .await
        .unwrap();
    eventually(|| !host.writes.lock().unwrap().is_empty()).await;
    host.close_gate.send_replace(true);
    let finished = timeout(Duration::from_secs(3), terminal.closed())
        .await
        .unwrap();
    if late_result.is_err() {
        let _ = late_call.await.unwrap();
    }
    let phase = terminal.snapshot().phase;
    let shutdown = app.shutdown().await;
    assert_eq!(phase, expected, "late input replaced the transport outcome");
    match expected {
        Phase::Exited(_) => {
            finished.unwrap();
            shutdown.unwrap();
        }
        Phase::Failed(ref message) => {
            assert!(finished.unwrap_err().to_string().contains(message));
            assert!(shutdown.unwrap_err().to_string().contains(message));
        }
        _ => unreachable!(),
    }
    assert!(
        !accepts,
        "ended transport still accepts input during cleanup"
    );
    assert_eq!(late_try.unwrap_err().kind(), io::ErrorKind::NotConnected);
    assert!(
        matches!(late_result,Ok(Ok(Err(ref error))) if error.kind()==io::ErrorKind::NotConnected),
        "new input did not reject immediately: {late_result:?}"
    );
    assert!(still_cleaning);
    assert!(other_accepts);
    assert!(Arc::ptr_eq(&screen, &terminal.screen().unwrap()));
    assert_eq!(terminal.generation(), generation);
    assert_eq!(screen.lock().unwrap().row(0), row);
    assert_eq!(*host.writes.lock().unwrap(), [b"healthy-peer".to_vec()]);
    assert_eq!(host.closes.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn natural_exit_rejects_late_input_while_cleanup_waits_and_keeps_exit_code() {
    check_end(
        Ending::Output(TerminalOutput::Exited(Some(23))),
        Phase::Exited(Some(23)),
    )
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transport_error_rejects_late_input_without_replacing_its_original_reason() {
    check_end(
        Ending::Output(TerminalOutput::Error("fixture transport failure".into())),
        Phase::Failed("fixture transport failure".into()),
    )
    .await;
}

#[cfg(feature = "sdk-next")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn supervised_writer_failure_rejects_late_input_during_cleanup() {
    check_end(
        Ending::WriteFailure,
        Phase::Failed("fixture write failure".into()),
    )
    .await;
}

#[cfg(feature = "sdk-next")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn output_eof_rejects_late_input_and_preserves_unexpected_end_reason() {
    check_end(
        Ending::OutputEof,
        Phase::Failed("terminal channel ended".into()),
    )
    .await;
}
