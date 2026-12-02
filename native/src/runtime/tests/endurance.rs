//! Headless application/SDK concurrency checks; no native input, renderer, or SSH fixture.
use super::*;

async fn drained(terminals: &[TerminalHandle], marker: &str) {
    eventually(|| {
        terminals
            .iter()
            .all(|t| t.snapshot().title == marker && t.output_stats().unwrap().queued_bytes == 0)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_multitab_output_and_rebinding_release_every_history_lease() {
    const TABS: usize = 12;
    const WAVES: usize = 4;
    const ROUNDS: usize = 24;
    const PER_SESSION: usize = 16 << 10;
    const TOTAL: usize = 64 << 10;
    let host = Arc::new(FakeHost::default());
    let app = workspace(&host, false);
    let pool = slint_term_core::HistoryPool::new(PER_SESSION, TOTAL);
    let started = std::time::Instant::now();
    let mut total_bytes = 0;
    let mut peak_history = 0;
    let mut peak_output = 0;
    for wave in 0..WAVES {
        let mut terminals = Vec::new();
        let mut screens = Vec::new();
        let mut generations = Vec::new();
        let mut accepted = [0; TABS];
        for _ in 0..TABS {
            let t = running(&app).await;
            let screen = t.screen().unwrap();
            screen.lock().unwrap().set_history_pool(pool.clone());
            generations.push(t.generation());
            screens.push(screen);
            terminals.push(t);
        }
        let weak_handles = terminals
            .iter()
            .map(|t| Arc::downgrade(&t.0))
            .collect::<Vec<_>>();
        let weak_screens = screens.iter().map(Arc::downgrade).collect::<Vec<_>>();
        for round in 0..ROUNDS {
            // Only one logical view is attached; hidden sessions still parse all output.
            for (i, screen) in screens.iter().enumerate() {
                let mut s = screen.lock().unwrap();
                if i == round % TABS {
                    s.attach();
                } else {
                    s.detach(pool.clone());
                }
            }
            let marker = format!("wave-{wave}-round-{round}");
            let mut producers = tokio::task::JoinSet::new();
            for (i, t) in terminals.iter().enumerate() {
                let sender = output(&host, t);
                let text = format!(
                    "{}\x1b]0;{marker}\x07",
                    format!(
                        "tab-{i} wave-{wave} round-{round} 中文 e\u{301} \x1b[31mred\x1b[0m\r\n"
                    )
                    .repeat(12)
                );
                total_bytes += text.len();
                accepted[i] += text.len();
                producers.spawn(async move { sender.data(text.as_bytes()).await.unwrap() });
            }
            while let Some(result) = producers.join_next().await {
                result.unwrap();
            }
            drained(&terminals, &marker).await;
            let mut accounted = 0;
            for (i, t) in terminals.iter().enumerate() {
                assert_eq!(t.generation(), generations[i]);
                assert!(Arc::ptr_eq(&screens[i], &t.screen().unwrap()));
                let screen = screens[i].lock().unwrap();
                assert!(screen.history_bytes() <= PER_SESSION);
                assert!(screen.history_lines() <= 10_000);
                accounted += screen.history_bytes();
                // A subsequent per-session marker verifies no terminal lost its own output.
                assert!((0..usize::from(screen.size().rows())).any(|row| screen
                    .row(row)
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect::<String>()
                    .contains(&format!("tab-{i} wave-{wave} round-{round}"))));
                let output = t.output_stats().unwrap();
                assert_eq!(output.accepted_bytes, accepted[i] as u64);
                peak_output = peak_output.max(output.peak_queued_bytes);
            }
            assert_eq!(pool.reserved_bytes(), accounted);
            assert!(accounted <= TOTAL);
            peak_history = peak_history.max(accounted);
        }
        assert!(terminals
            .iter()
            .any(|t| t.snapshot().issue.as_deref() == Some(HISTORY_BUDGET_NOTICE)));
        let ids = terminals.iter().map(TerminalHandle::id).collect::<Vec<_>>();
        app.close_tabs(&ids);
        app.close_tabs(&ids);
        for t in &terminals {
            timeout(Duration::from_secs(5), t.closed())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(t.output_stats().unwrap().queued_bytes, 0);
            assert!(!t.accepts_input());
        }
        drop(screens);
        drop(terminals);
        eventually(|| {
            app.registry.lock().unwrap().terminals.is_empty()
                && weak_handles.iter().all(|w| w.upgrade().is_none())
                && weak_screens.iter().all(|w| w.upgrade().is_none())
                && pool.reserved_bytes() == 0
        })
        .await;
        assert_eq!(host.closes.load(Ordering::SeqCst), (wave + 1) * TABS);
        assert!(host.outputs.lock().unwrap().is_empty());
    }
    app.shutdown().await.unwrap();
    assert_eq!(host.opening.load(Ordering::SeqCst), WAVES * TABS);
    assert_eq!(host.shutdowns.load(Ordering::SeqCst), 1);
    assert!(host.errors.lock().unwrap().is_empty());
    eprintln!("headless-multitab waves={WAVES} tabs={TABS} rounds={ROUNDS} accepted_bytes={total_bytes} peak_history={peak_history} peak_sdk_output={peak_output} elapsed_ms={}", started.elapsed().as_millis());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_saturated_tabs_close_without_late_writes_or_retained_screens() {
    const TABS: usize = 12;
    let host = Arc::new(FakeHost::default());
    host.write_gate.send_replace(false);
    host.close_gate.send_replace(false);
    let app = workspace(&host, false);
    let mut terminals = Vec::new();
    for _ in 0..TABS {
        terminals.push(running(&app).await);
    }
    let weak_screens = terminals
        .iter()
        .map(|t| Arc::downgrade(&t.screen().unwrap()))
        .collect::<Vec<_>>();
    let weak_handles = terminals
        .iter()
        .map(|t| Arc::downgrade(&t.0))
        .collect::<Vec<_>>();
    for t in &terminals {
        t.try_input(TerminalInput::Write(vec![0, 255, 27, 91, 77, 128]))
            .unwrap();
    }
    eventually(|| host.writing.load(Ordering::SeqCst) == TABS).await;
    for t in &terminals {
        let mut full = false;
        for _ in 0..1024 {
            if let Err(error) = t.try_input(TerminalInput::Write(vec![42])) {
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                full = true;
                break;
            }
        }
        assert!(full, "input saturation fixture did not fill");
    }
    let mut floods = tokio::task::JoinSet::new();
    for t in &terminals {
        let sender = output(&host, t);
        floods.spawn(async move {
            let bytes = b"background output\r\n".repeat(1024);
            while sender.data(&bytes).await.is_ok() {
                tokio::task::yield_now().await;
            }
        });
    }
    eventually(|| {
        terminals
            .iter()
            .all(|t| t.output_stats().unwrap().accepted_bytes > 0)
    })
    .await;
    let ids = terminals.iter().map(TerminalHandle::id).collect::<Vec<_>>();
    app.close_tabs(&ids);
    app.close_tabs(&ids);
    eventually(|| host.closes.load(Ordering::SeqCst) == TABS).await;
    assert!(app.terminals().is_empty());
    assert!(terminals.iter().all(|t| t.0.completion.borrow().is_none()));
    for t in &terminals {
        assert!(t
            .input(TerminalInput::Write(b"late".to_vec()))
            .await
            .is_err());
    }
    host.close_gate.send_replace(true);
    for t in &terminals {
        timeout(Duration::from_secs(5), t.closed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(t.output_stats().unwrap().queued_bytes, 0);
    }
    timeout(Duration::from_secs(5), async {
        while let Some(result) = floods.join_next().await {
            result.unwrap();
        }
    })
    .await
    .unwrap();
    drop(terminals);
    eventually(|| {
        app.registry.lock().unwrap().terminals.is_empty()
            && weak_handles.iter().all(|w| w.upgrade().is_none())
            && weak_screens.iter().all(|w| w.upgrade().is_none())
    })
    .await;
    assert_eq!(host.writing.load(Ordering::SeqCst), 0);
    assert!(host.writes.lock().unwrap().is_empty());
    assert!(host.outputs.lock().unwrap().is_empty());
    assert_eq!(host.closes.load(Ordering::SeqCst), TABS);
    app.shutdown().await.unwrap();
}
