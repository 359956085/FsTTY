//! Real CMD/ConPTY + attached Slint view, with a deliberately small isolated history pool.
use crate::{
    appearance, catalogue, local,
    runtime::{Phase, TerminalHandle, TerminalInput, Workspace},
    LocalShell, NativeHost, NativeWindow, TabView, WindowChecks,
};
use fstty_core::shortcuts::Controller;
use slint::Model;
use std::{
    cell::RefCell,
    io,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};
struct State {
    step: u8,
    delay: u8,
    done: bool,
    error: Option<String>,
    top: String,
    selected: String,
    offset: usize,
    records: Vec<String>,
}
#[derive(Clone)]
pub struct Probe {
    state: Rc<RefCell<State>>,
    english: bool,
    terminal: TerminalHandle,
    other: uuid::Uuid,
    pool: slint_term_core::HistoryPool,
    completion: Arc<Mutex<Option<Result<(), String>>>>,
    executor: tokio::runtime::Handle,
}
fn check(ok: bool, message: &str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(message))
    }
}
fn top(t: &TerminalHandle) -> String {
    t.screen()
        .unwrap()
        .lock()
        .unwrap()
        .row(0)
        .into_iter()
        .map(|c| c.text)
        .collect()
}
impl Probe {
    fn send(&self, phase: &str) {
        *self.completion.lock().unwrap() = None;
        let marker = format!("FSTTY_BUDGET_{phase}_DONE");
        let command=format!("for /L %i in (1,1,2500) do @echo FSTTY_BUDGET_{phase}_%i 0123456789012345678901234567890123456789\r");
        let t = self.terminal.clone();
        let result = self.completion.clone();
        self.executor.spawn(async move {
            let run = async {
                t.input(TerminalInput::Write(command.into_bytes())).await?;
                t.input(TerminalInput::Write(
                    format!("echo {marker} & title {marker}\r").into_bytes(),
                ))
                .await?;
                tokio::time::timeout(Duration::from_secs(25), async {
                    while t.snapshot().title != marker {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .map_err(io::Error::other)?;
                Ok::<_, io::Error>(())
            }
            .await;
            *result.lock().unwrap() = Some(run.map_err(|e| e.to_string()));
        });
    }
    fn complete(&self) -> io::Result<bool> {
        match self.completion.lock().unwrap().as_ref() {
            None => Ok(false),
            Some(Ok(())) => Ok(true),
            Some(Err(e)) => Err(io::Error::other(e.clone())),
        }
    }
    fn record(&self, phase: &str, tabs: &Rc<RefCell<Vec<TabView>>>) -> io::Result<()> {
        let screen = self.terminal.screen().unwrap();
        let screen = screen.lock().unwrap();
        let views = tabs.borrow();
        let view = views
            .iter()
            .find(|v| v.terminal.same_instance(&self.terminal))
            .and_then(|v| v.binding.as_ref())
            .unwrap()
            .borrow();
        let model = view.model();
        let mut pixels = 0u64;
        for i in 0..model.row_count() {
            if let Some(image) = model.row_data(i) {
                let size = image.size();
                pixels += u64::from(size.width) * u64::from(size.height) * 4;
            }
        }
        check(
            screen.history_bytes() > 0 && screen.history_bytes() <= 512 << 10,
            "per-session budget lost",
        )?;
        check(
            self.pool.reserved_bytes() == screen.history_bytes(),
            "pool accounting mismatch",
        )?;
        check(screen.history_lines() <= 10_000, "history row cap exceeded")?;
        let cache = view.render_cache_stats();
        if phase.starts_with("detached") {
            check(
                cache == slint_term::CacheStats::default(),
                "detached view retained derived glyph caches",
            )?;
        } else {
            check(
                cache.shaped_entries > 0 && cache.raster_payload_bytes > 0,
                "attached glyph caches were not measured",
            )?;
        }
        let output = self
            .terminal
            .output_stats()
            .ok_or_else(|| io::Error::other("missing output counters"))?;
        self.state.borrow_mut().records.push(format!(
            "{phase}\t{}\t{}\t{}\t{}\t{}\t{pixels}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            screen.history_lines(),
            screen.history_bytes(),
            self.pool.reserved_bytes(),
            screen.offset(),
            model.row_count(),
            output.queued_bytes,
            output.peak_queued_bytes,
            output.accepted_bytes,
            cache.shaped_entries,
            cache.shaped_payload_bytes,
            cache.raster_entries,
            cache.raster_payload_bytes,
            cache.outline_entries,
            cache.outline_payload_bytes
        ));
        Ok(())
    }
    pub fn tick(&self, ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>) {
        if let Err(e) = self.advance(ui, tabs) {
            self.state.borrow_mut().error = Some(e.to_string());
            crate::workspace_probe::capture(ui, "budget-failure");
            let _ = slint::quit_event_loop();
        }
    }
    fn advance(&self, ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>) -> io::Result<()> {
        {
            let mut s = self.state.borrow_mut();
            if s.delay > 0 {
                s.delay -= 1;
                return Ok(());
            }
        }
        let step = self.state.borrow().step;
        match step {
            0 => {
                check(
                    ui.get_settings_english() == self.english,
                    "fixture language mismatch",
                )?;
                let position = tabs
                    .borrow()
                    .iter()
                    .position(|v| v.terminal.same_instance(&self.terminal));
                if position.is_some_and(|i| ui.get_active_tab() != i as i32) {
                    ui.invoke_select_tab(self.terminal.id().to_string().into());
                    self.state.borrow_mut().delay = 4;
                    return Ok(());
                }
                if tabs
                    .borrow()
                    .iter()
                    .find(|v| v.terminal.same_instance(&self.terminal))
                    .is_none_or(|v| v.binding.is_none())
                {
                    return Ok(());
                }
                self.send("ACTIVE");
                self.state.borrow_mut().step = 1;
            }
            1 => {
                if !self.complete()? {
                    return Ok(());
                }
                check(
                    self.terminal.snapshot().issue.as_deref()
                        == Some(crate::runtime::HISTORY_BUDGET_NOTICE),
                    "no truncation notification",
                )?;
                let notice = if ui.get_settings_english() {
                    "Terminal history was trimmed to fit the memory budget"
                } else {
                    crate::runtime::HISTORY_BUDGET_NOTICE
                };
                check(
                    ui.get_status().as_str().contains(notice),
                    "localized history notice missing",
                )?;
                self.record("active-clipped", tabs)?;
                if !crate::workspace_probe::capture(ui, "budget-active") {
                    return Ok(());
                }
                let screen = self.terminal.screen().unwrap();
                let (offset, selected) = {
                    let mut t = screen.lock().unwrap();
                    t.scroll(8);
                    t.select((0, 0), (8, 1));
                    (t.offset(), t.selection().unwrap_or_default())
                };
                let mut s = self.state.borrow_mut();
                s.offset = offset;
                s.selected = selected;
                s.top = top(&self.terminal);
                s.step = 2;
                s.delay = 8;
                drop(s);
                ui.invoke_select_tab(self.other.to_string().into());
            }
            2 => {
                self.record("detached-idle", tabs)?;
                let rows = tabs
                    .borrow()
                    .iter()
                    .find(|v| v.terminal.same_instance(&self.terminal))
                    .unwrap()
                    .binding
                    .as_ref()
                    .unwrap()
                    .borrow()
                    .model()
                    .row_count();
                check(rows == 0, "detached row images retained")?;
                ui.invoke_select_tab(self.terminal.id().to_string().into());
                let mut s = self.state.borrow_mut();
                s.step = 3;
                s.delay = 8;
            }
            3 => {
                {
                    let screen = self.terminal.screen().unwrap();
                    let t = screen.lock().unwrap();
                    let s = self.state.borrow();
                    check(t.offset() == s.offset, "idle rebind changed scroll offset")?;
                    check(
                        t.selection().as_deref() == Some(s.selected.as_str()),
                        "idle rebind changed selection",
                    )?;
                }
                check(
                    top(&self.terminal) == self.state.borrow().top,
                    "idle rebind changed viewport",
                )?;
                self.record("reattached-idle", tabs)?;
                if !crate::workspace_probe::capture(ui, "budget-rebound") {
                    return Ok(());
                }
                ui.invoke_select_tab(self.other.to_string().into());
                let mut s = self.state.borrow_mut();
                s.step = 4;
                s.delay = 8;
            }
            4 => {
                self.send("BACKGROUND");
                self.state.borrow_mut().step = 5;
            }
            5 => {
                if !self.complete()? {
                    return Ok(());
                }
                self.record("detached-output-clipped", tabs)?;
                self.terminal
                    .screen()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .scroll_bottom();
                ui.invoke_select_tab(self.terminal.id().to_string().into());
                let mut s = self.state.borrow_mut();
                s.step = 6;
                s.delay = 8;
            }
            6 => {
                self.record("reattached-after-output", tabs)?;
                check(
                    self.terminal.snapshot().phase == Phase::Running,
                    "terminal transport replaced or stopped",
                )?;
                if !crate::workspace_probe::capture(ui, "budget-background-return") {
                    return Ok(());
                }
                self.state.borrow_mut().done = true;
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
        Ok(())
    }
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    store: &NativeHost,
    appearance: appearance::Runtime,
    shortcuts: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().collect::<Vec<_>>();
    let data = PathBuf::from(&args[args.iter().position(|s| s == "--data-dir").unwrap() + 1]);
    let app = Workspace::new(Arc::new(store.clone()), executor.handle().clone(), false);
    let t = app.start(local(LocalShell::Cmd, false))?;
    executor.block_on(crate::wait_running(&t))?;
    let screen = t.screen().unwrap();
    let generation = t.generation();
    let pool = slint_term_core::HistoryPool::new(512 << 10, 1 << 20);
    screen.lock().unwrap().set_history_pool(pool.clone());
    let other = uuid::Uuid::new_v4();
    app.restore(
        other,
        crate::runtime::Open::Ssh("never-open".into()),
        "Dormant".into(),
        None,
    )?;
    let choices =
        catalogue::Runtime::new(store, vec![], executor.handle().clone(), app.clone(), None)?;
    let probe = Probe {
        english: args.iter().any(|a| a == "--smoke-budget-en"),
        state: Rc::new(RefCell::new(State {
            step: 0,
            delay: 12,
            done: false,
            error: None,
            top: String::new(),
            selected: String::new(),
            offset: 0,
            records: vec![],
        })),
        terminal: t.clone(),
        other,
        pool: pool.clone(),
        completion: Default::default(),
        executor: executor.handle().clone(),
    };
    let state = probe.state.clone();
    let result = crate::show_window(
        app.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            budget: Some(probe),
            duration: Some(Duration::from_secs(85)),
            ..Default::default()
        },
    );
    executor.block_on(choices.desktop.shutdown());
    executor.block_on(choices.history.management.shutdown());
    executor.block_on(choices.window.shutdown())?;
    executor.block_on(choices.layout.shutdown())?;
    executor.block_on(choices.sessions.shutdown())?;
    executor.block_on(choices.prefs.shutdown())?;
    let cleanup = executor.block_on(app.shutdown());
    let mut record=String::from("phase\thistory_rows\thistory_payload_bytes\tpool_reserved_bytes\tscroll_offset\trow_images\trow_image_rgba_bytes\toutput_queued_bytes\toutput_peak_queued_bytes\toutput_accepted_bytes\tshape_entries\tshape_payload_bytes\traster_entries\traster_payload_bytes\toutline_entries\toutline_payload_bytes\n");
    record.push_str(&state.borrow().records.join("\n"));
    record.push('\n');
    std::fs::write(data.join("history-budget.tsv"), record)?;
    result?;
    cleanup?;
    if let Some(error) = &state.borrow().error {
        return Err(error.clone().into());
    }
    check(state.borrow().done, "budget window fixture did not finish")?;
    check(
        t.generation() == generation && Arc::ptr_eq(&screen, &t.screen().unwrap()),
        "terminal instance or generation changed",
    )?;
    check(
        pool.reserved_bytes() > 0,
        "live observer lost history lease",
    )?;
    drop(choices);
    drop(screen);
    drop(t);
    drop(app);
    // Runtime/Slint observers have gone; the closed SDK session no longer retains its screen.
    check(
        pool.reserved_bytes() == 0,
        "history lease remained after final observer drop",
    )?;
    println!("Real CMD/ConPTY: 2500 active + 2500 detached output rows, attached history cap, one truncation notice, idle viewport/selection retained, detached row images released, same session/screen/generation; separate history/row-image metrics. Fixture limit 512 KiB, production 32/128 MiB. Compiled callbacks; not physical input, process RSS limit or external SSH acceptance.");
    Ok(())
}
