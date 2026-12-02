//! Explicit native window soak: real CMD processes, SDK parsing/rendering, tab rebinds and separate memory metrics.
use crate::{
    appearance, catalogue, local,
    runtime::{Phase, TerminalHandle, TerminalInput, Workspace},
    LocalShell, NativeHost, NativeWindow, TabView, WindowChecks,
};
use fstty_core::shortcuts::Controller;
use slint::Model;
use std::{
    cell::RefCell,
    fs::File,
    io::{self, Write},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
mod timeline;
mod timing;
pub(crate) use timeline::FrameTrace;

const PER_SESSION: usize = 32 << 20;
const SHARED: usize = 128 << 20;
const ROWS: usize = 80;
fn check(value: bool, why: &str) -> io::Result<()> {
    if value {
        Ok(())
    } else {
        Err(io::Error::other(why))
    }
}
#[cfg(windows)]
fn process_memory() -> io::Result<(usize, usize)> {
    // PROCESS_MEMORY_COUNTERS_EX; SIZE_T fields follow the two DWORDs.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        faults: u32,
        peak_working_set: usize,
        working_set: usize,
        peak_paged: usize,
        paged: usize,
        peak_non_paged: usize,
        non_paged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut Counters,
            size: u32,
        ) -> i32;
    }
    let size = std::mem::size_of::<Counters>() as u32;
    let mut c = Counters {
        cb: size,
        ..Default::default()
    };
    // Only this process is queried. Children and GPU allocations are not included.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((c.working_set, c.private))
}
#[cfg(not(windows))]
fn process_memory() -> io::Result<(usize, usize)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Windows process counters required",
    ))
}
#[cfg(windows)]
fn visible(ui: &NativeWindow) -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsWindowVisible(window: *mut std::ffi::c_void) -> i32;
        fn IsIconic(window: *mut std::ffi::c_void) -> i32;
    }
    let window = crate::window_owner(ui) as *mut std::ffi::c_void;
    !window.is_null() && unsafe { IsWindowVisible(window) != 0 && IsIconic(window) == 0 }
}
#[cfg(not(windows))]
fn visible(_: &NativeWindow) -> bool {
    false
}
struct Ack {
    batch: usize,
    latency: Duration,
}
struct State {
    started: Option<Instant>,
    last_tick: Instant,
    max_tick_gap: Duration,
    ticks: u64,
    last_sample: Instant,
    last_switch: Instant,
    last_batch: Instant,
    active: usize,
    batches: usize,
    pending: bool,
    done: bool,
    initial_capture: bool,
    final_refresh_armed: bool,
    error: Option<String>,
    max_ack: Duration,
    metrics: File,
    ui_frames: Vec<[u128; 5]>,
    timings: timing::Timings,
    pane_checks: u64,
    pane_updates: u64,
    ui_frames_omitted: usize,
    previous_ui_start: Option<Instant>,
    presented: Vec<uuid::Uuid>,
    progress: PathBuf,
}
#[derive(Clone)]
pub struct Probe {
    timeline: Rc<RefCell<timeline::Timeline>>,
    state: Rc<RefCell<State>>,
    terminals: Vec<TerminalHandle>,
    screens: Vec<Arc<Mutex<slint_term_core::Terminal>>>,
    generations: Vec<Option<u64>>,
    pool: slint_term_core::HistoryPool,
    completion: Arc<Mutex<Option<Result<Ack, String>>>>,
    worker: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    executor: tokio::runtime::Handle,
    duration: Duration,
}
impl Probe {
    pub(crate) fn begin_ui_frame(&self, started: Instant, active: bool) -> FrameTrace {
        let mut trace = FrameTrace::new(self.timeline.clone(), started);
        trace.window_active(active);
        trace
    }
    pub fn record_pane_publication(&self, published: bool) {
        let mut s = self.state.borrow_mut();
        s.pane_checks += 1;
        s.pane_updates += u64::from(published);
    }
    /// Opt-in diagnostics only; keep disk I/O outside the UI loop.
    pub fn record_ui_frame(&self, started: Instant, fit: Duration, refresh: Duration) {
        let total = started.elapsed();
        let mut s = self.state.borrow_mut();
        let gap = s
            .previous_ui_start
            .replace(started)
            .map_or(Duration::ZERO, |old| started.duration_since(old));
        let elapsed = s.started.map_or(0, |origin| {
            started.saturating_duration_since(origin).as_millis()
        });
        let frame = [
            elapsed,
            total.as_micros(),
            fit.as_micros(),
            refresh.as_micros(),
            gap.as_micros(),
        ];
        s.timings.observe(frame);
        if s.ui_frames.len() < 20_000 {
            s.ui_frames.push(frame);
        } else {
            s.ui_frames_omitted += 1;
        }
    }
    fn send(&self, batch: usize) {
        *self.completion.lock().unwrap() = None;
        let terminals = self.terminals.clone();
        let completion = self.completion.clone();
        let worker = self.executor.spawn(async move {
            let result = async {
                let mut jobs = tokio::task::JoinSet::new();
                let started = Instant::now();
                for (index, t) in terminals.into_iter().enumerate() {
                    jobs.spawn(async move {
                        let marker = format!("FSTTY_SOAK_T{index}_B{batch}");
                        let output = format!(
                            "for /L %i in (1,1,{ROWS}) do @echo {marker}_%i 0123456789012345678901234567890123456789\r"
                        );
                        t.input(TerminalInput::Write(output.into_bytes())).await?;
                        t.input(TerminalInput::Write(format!("title {marker}\r").into_bytes())).await?;
                        tokio::time::timeout(Duration::from_secs(30), async {
                            while t.snapshot().title != marker {
                                check(t.snapshot().phase == Phase::Running, "soak transport stopped")?;
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                            Ok::<_, io::Error>(())
                        }).await.map_err(io::Error::other)??;
                        let last = format!("{marker}_{ROWS}");
                        let screen = t.screen().unwrap();
                        let screen = screen.lock().unwrap();
                        let present = (0..usize::from(screen.size().rows())).any(|row| {
                            screen.row(row).iter().map(|cell| cell.text.as_str())
                                .collect::<String>().contains(&last)
                        });
                        check(present, "final generated output row not observed")?;
                        Ok::<_, io::Error>(())
                    });
                }
                while let Some(result) = jobs.join_next().await {
                    result.map_err(io::Error::other)??;
                }
                Ok::<_, io::Error>(Ack { batch, latency: started.elapsed() })
            }.await;
            *completion.lock().unwrap() = Some(result.map_err(|e| e.to_string()));
        });
        *self.worker.lock().unwrap() = Some(worker);
    }
    fn sample(
        &self,
        phase: &str,
        ui: &NativeWindow,
        tabs: &Rc<RefCell<Vec<TabView>>>,
    ) -> io::Result<()> {
        check(
            visible(ui),
            "soak window hidden or minimized; cannot count visible rendering",
        )?;
        let mut history = 0;
        let mut queued = 0;
        let mut accepted = 0;
        let mut rgba = 0u64;
        let mut shape = 0;
        let mut raster = 0;
        let mut outline = 0;
        let mut attached = 0;
        let mut allocated = 0;
        for (i, t) in self.terminals.iter().enumerate() {
            check(
                t.snapshot().phase == Phase::Running && t.generation() == self.generations[i],
                "soak session generation changed",
            )?;
            check(
                t.screen()
                    .is_some_and(|s| Arc::ptr_eq(&s, &self.screens[i])),
                "soak screen replaced",
            )?;
            let screen = self.screens[i].lock().unwrap();
            check(
                screen.history_bytes() <= PER_SESSION && screen.history_lines() <= 10_000,
                "soak history limit exceeded",
            )?;
            history += screen.history_bytes();
            drop(screen);
            let output = t
                .output_stats()
                .ok_or_else(|| io::Error::other("soak output stats missing"))?;
            queued += output.queued_bytes;
            accepted += output.accepted_bytes;
        }
        for tab in tabs.borrow().iter() {
            let Some(binding) = &tab.binding else {
                continue;
            };
            allocated += 1;
            let view = binding.borrow();
            let model = view.model();
            let cache = view.render_cache_stats();
            if model.row_count() > 0 {
                attached += 1;
            }
            for i in 0..model.row_count() {
                if let Some(image) = model.row_data(i) {
                    let size = image.size();
                    rgba += u64::from(size.width) * u64::from(size.height) * 4;
                }
            }
            shape += cache.shaped_payload_bytes;
            raster += cache.raster_payload_bytes;
            outline += cache.outline_payload_bytes;
            if !tab
                .terminal
                .same_instance(&self.terminals[self.state.borrow().active])
            {
                check(
                    model.row_count() == 0 && cache == slint_term::CacheStats::default(),
                    "inactive view retained derived caches",
                )?;
            }
        }
        check(attached == 1, "soak must render exactly one attached view")?;
        check(
            self.pool.reserved_bytes() <= SHARED,
            "shared history limit exceeded",
        )?;
        let (working, private) = process_memory()?;
        let mut s = self.state.borrow_mut();
        let elapsed = s.started.unwrap().elapsed().as_millis();
        let active = s.active;
        let batches = s.batches;
        let ticks = s.ticks;
        let gap = s.max_tick_gap.as_millis();
        let ack = s.max_ack.as_millis();
        let presented = s.presented.len();
        writeln!(s.metrics,"{elapsed}\t{phase}\t{active}\t{batches}\t{ticks}\t{gap}\t{ack}\t{working}\t{private}\t{}\t{history}\t{rgba}\t{shape}\t{raster}\t{outline}\t{queued}\t{accepted}\t{allocated}\t{presented}",self.pool.reserved_bytes())?;
        s.metrics.flush()?;
        std::fs::write(&s.progress,format!("elapsed_ms={elapsed} batches={batches} tabs={} working_set={working} private={private} history_pool={} accepted={accepted} max_tick_gap_ms={gap}\n",self.terminals.len(),self.pool.reserved_bytes()))?;
        s.last_sample = Instant::now();
        Ok(())
    }
    pub fn tick(&self, ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>) {
        if let Err(e) = self.advance(ui, tabs) {
            self.state.borrow_mut().error = Some(e.to_string());
            let _ = slint::quit_event_loop();
        }
    }
    fn advance(&self, ui: &NativeWindow, tabs: &Rc<RefCell<Vec<TabView>>>) -> io::Result<()> {
        let now = Instant::now();
        {
            let mut s = self.state.borrow_mut();
            let gap = now.duration_since(s.last_tick);
            s.last_tick = now;
            s.ticks += 1;
            if s.started.is_some() {
                s.max_tick_gap = s.max_tick_gap.max(gap);
            }
        }
        // Selection in the visible workspace counts as presentation before first raster.
        // Parsing and connections do not require a view for never-presented tabs.
        if !ui.get_settings_open() {
            if let Some(tab) = tabs.borrow().get(ui.get_active_tab() as usize) {
                let id = tab.terminal.id();
                let mut state = self.state.borrow_mut();
                if !state.presented.contains(&id) {
                    state.presented.push(id);
                }
            }
        }
        let state = self.state.borrow();
        let allocated = tabs
            .borrow()
            .iter()
            .filter(|tab| tab.binding.is_some())
            .count();
        for tab in tabs.borrow().iter() {
            check(
                state.presented.contains(&tab.terminal.id()) || tab.binding.is_none(),
                &format!(
                    "never-presented tab allocated a view: allocated={allocated}, presented={}",
                    state.presented.len()
                ),
            )?;
        }
        drop(state);
        if self.state.borrow().started.is_none() {
            if !visible(ui) {
                check(
                    self.state.borrow().last_switch.elapsed() < Duration::from_secs(5),
                    "visible native soak window required",
                )?;
                return Ok(());
            }
            if !tabs.borrow().iter().any(|v| {
                v.binding
                    .as_ref()
                    .is_some_and(|b| b.borrow().model().row_count() > 0)
            }) {
                return Ok(());
            }
            ui.invoke_select_tab(self.terminals[0].id().to_string().into());
            let mut s = self.state.borrow_mut();
            s.started = Some(now);
            self.timeline.borrow_mut().start_run(now);
            s.last_sample = now - Duration::from_secs(5);
            s.last_switch = now;
            s.last_batch = now - Duration::from_secs(1);
            s.active = 0;
            return Ok(());
        }
        if !self.state.borrow().initial_capture {
            if !crate::workspace_probe::capture(ui, "soak-initial") {
                return Ok(());
            }
            self.state.borrow_mut().initial_capture = true;
        }
        if let Some(result) = self.completion.lock().unwrap().take() {
            let ack = result.map_err(io::Error::other)?;
            let mut s = self.state.borrow_mut();
            s.batches = ack.batch;
            s.max_ack = s.max_ack.max(ack.latency);
            s.pending = false;
        }
        let elapsed = self.state.borrow().started.unwrap().elapsed();
        if elapsed >= self.duration && !self.state.borrow().pending {
            // The final ack can arrive after the normal refresh earlier in this tick.
            // Let the next UI iteration refresh stable SDK output and tab titles.
            if !self.state.borrow().final_refresh_armed {
                self.state.borrow_mut().final_refresh_armed = true;
                return Ok(());
            }
            if !crate::workspace_probe::capture(ui, "soak-final") {
                return Ok(());
            }
            for terminal in &self.terminals {
                let pane = ui
                    .get_panes()
                    .iter()
                    .find(|pane| pane.key.as_str() == terminal.id().to_string());
                check(
                    pane.is_some_and(|pane| pane.title.as_str() == terminal.snapshot().title),
                    "background tab title not synchronized with terminal snapshot",
                )?;
            }
            self.sample("final", ui, tabs)?;
            self.state.borrow_mut().done = true;
            let _ = slint::quit_event_loop();
            return Ok(());
        }
        // Inspect after the normal UI refresh; make the next selection only after sampling.
        if self.state.borrow().last_sample.elapsed() >= Duration::from_secs(5) {
            self.sample("running", ui, tabs)?;
        }
        if self.state.borrow().last_switch.elapsed() >= Duration::from_secs(5) {
            let index = (self.state.borrow().active + 1) % self.terminals.len();
            let mut s = self.state.borrow_mut();
            s.active = index;
            s.last_switch = now;
            drop(s);
            ui.invoke_select_tab(self.terminals[index].id().to_string().into());
        }
        if elapsed < self.duration
            && !self.state.borrow().pending
            && self.state.borrow().last_batch.elapsed() >= Duration::from_secs(1)
        {
            let batch = self.state.borrow().batches + 1;
            let mut s = self.state.borrow_mut();
            s.pending = true;
            s.last_batch = now;
            drop(s);
            self.send(batch);
        }
        Ok(())
    }
}
fn option(
    args: &[String],
    name: &str,
    default: usize,
    min: usize,
    max: usize,
) -> io::Result<usize> {
    let value = args
        .windows(2)
        .find(|a| a[0] == name)
        .map(|a| a[1].parse::<usize>().map_err(io::Error::other))
        .transpose()?
        .unwrap_or(default);
    check((min..=max).contains(&value), "soak option out of range")?;
    Ok(value)
}
pub fn run(
    executor: &tokio::runtime::Runtime,
    store: &NativeHost,
    appearance: appearance::Runtime,
    shortcuts: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().collect::<Vec<_>>();
    let data = crate::ssh_probe::data_directory()?;
    let duration = Duration::from_secs(option(&args, "--soak-seconds", 300, 30, 3600)? as u64);
    let count = option(&args, "--soak-tabs", 8, 2, 12)?;
    let mut metrics = File::create(data.join("native-soak.tsv"))?;
    writeln!(metrics,"elapsed_ms\tphase\tactive_tab\tbatches\tui_ticks\tmax_ui_tick_gap_ms\tmax_batch_ack_ms\tmain_working_set_bytes\tmain_private_bytes\thistory_pool_reserved_bytes\thistory_observed_bytes\trow_image_rgba_bytes\tshape_payload_bytes\traster_payload_bytes\toutline_payload_bytes\toutput_queued_bytes\toutput_accepted_bytes\tallocated_views\tpresented_tabs")?;
    let app = Workspace::new(Arc::new(store.clone()), executor.handle().clone(), false);
    let mut terminals = Vec::new();
    let setup = executor.block_on(async {
        for _ in 0..count {
            let t = app.start(local(LocalShell::Cmd, false))?;
            crate::wait_running(&t).await?;
            terminals.push(t);
        }
        Ok::<_, io::Error>(())
    });
    if let Err(e) = setup {
        let _ = executor.block_on(app.shutdown());
        return Err(e.into());
    }
    let screens = terminals
        .iter()
        .map(|t| t.screen().unwrap())
        .collect::<Vec<_>>();
    let generations = terminals.iter().map(TerminalHandle::generation).collect();
    let weak = screens.iter().map(Arc::downgrade).collect::<Vec<_>>();
    let pool = slint_term_core::HistoryPool::new(PER_SESSION, SHARED);
    for s in &screens {
        s.lock().unwrap().set_history_pool(pool.clone());
    }
    let choices = match catalogue::Runtime::new(
        store,
        vec![],
        executor.handle().clone(),
        app.clone(),
        None,
    ) {
        Ok(v) => v,
        Err(e) => {
            let _ = executor.block_on(app.shutdown());
            return Err(e.into());
        }
    };
    let now = Instant::now();
    let state = Rc::new(RefCell::new(State {
        started: None,
        last_tick: now,
        max_tick_gap: Duration::ZERO,
        ticks: 0,
        last_sample: now,
        last_switch: now,
        last_batch: now,
        active: 0,
        batches: 0,
        pending: false,
        done: false,
        initial_capture: false,
        final_refresh_armed: false,
        error: None,
        max_ack: Duration::ZERO,
        metrics,
        ui_frames: Vec::new(),
        timings: Default::default(),
        pane_checks: 0,
        pane_updates: 0,
        ui_frames_omitted: 0,
        previous_ui_start: None,
        presented: Vec::new(),
        progress: data.join("soak-progress.txt"),
    }));
    let worker = Arc::new(Mutex::new(None));
    let timeline = Rc::new(RefCell::new(timeline::Timeline::new()));
    let probe = Probe {
        timeline: timeline.clone(),
        state: state.clone(),
        terminals: terminals.clone(),
        screens: screens.clone(),
        generations,
        pool: pool.clone(),
        completion: Default::default(),
        worker: worker.clone(),
        executor: executor.handle().clone(),
        duration,
    };
    let result = crate::show_window(
        app.clone(),
        choices.clone(),
        appearance,
        shortcuts,
        WindowChecks {
            soak: Some(probe),
            duration: Some(duration + Duration::from_secs(90)),
            ..Default::default()
        },
    );
    executor.block_on(choices.desktop.shutdown());
    executor.block_on(choices.history.management.shutdown());
    let window_save = executor.block_on(choices.window.shutdown());
    let layout_save = executor.block_on(choices.layout.shutdown());
    let session_save = executor.block_on(choices.sessions.shutdown());
    let preference_save = executor.block_on(choices.prefs.shutdown());
    let cleanup = executor.block_on(app.shutdown());
    let worker_result = executor.block_on(async {
        let task = worker.lock().unwrap().take();
        if let Some(mut task) = task {
            match tokio::time::timeout(Duration::from_secs(35), &mut task).await {
                Ok(result) => result.map_err(io::Error::other),
                Err(_) => {
                    task.abort();
                    let _ = task.await;
                    Err(io::Error::other("soak worker did not stop"))
                }
            }
        } else {
            Ok(())
        }
    });
    {
        let s = state.borrow();
        let trace = timeline.borrow();
        trace.write_info(&mut File::create(data.join("native-ui-timeline-info.txt"))?)?;
        trace.write_summary(&mut File::create(
            data.join("native-ui-timeline-summary.tsv"),
        )?)?;
        trace.write_top(&mut File::create(data.join("native-ui-timeline-top.tsv"))?)?;
        check(trace.valid(), "invalid or incomplete UI timeline")?;
        check(
            trace.frames() == s.timings.frames(),
            "UI timeline coverage mismatch",
        )?;
        writeln!(File::create(data.join("native-pane-publication.txt"))?, "checks={}\nupdates={}\nunchanged={}\nScope: active pane outer-model publication attempts only; SDK band-model notifications and rendering are independent.\n",s.pane_checks,s.pane_updates,s.pane_checks-s.pane_updates)?;
        let mut timing = File::create(data.join("native-ui-timing.tsv"))?;
        writeln!(
            timing,
            "elapsed_ms\tcallback_us\tfit_us\trefresh_us\tstart_gap_us"
        )?;
        for row in &s.ui_frames {
            writeln!(
                timing,
                "{}\t{}\t{}\t{}\t{}",
                row[0], row[1], row[2], row[3], row[4]
            )?;
        }
        check(
            s.timings.frames() as u128 == s.ui_frames.len() as u128 + s.ui_frames_omitted as u128,
            "UI timing aggregate coverage mismatch",
        )?;
        s.timings
            .write_summary(&mut File::create(data.join("native-ui-summary.tsv"))?)?;
        s.timings
            .write_peaks(&mut File::create(data.join("native-ui-peaks.tsv"))?)?;
        writeln!(File::create(data.join("native-ui-summary-info.txt"))?, "aggregate_frames={}\nsteady_frames={}\nQuantiles are nearest-rank power-of-two bucket intervals, not exact percentiles. Fixed-memory aggregates cover every callback; steady excludes elapsed <=1000ms. The callback scope excludes probe work and rendering/presentation.\n", s.timings.frames(), s.timings.steady_frames())?;
        std::fs::write(data.join("native-ui-timing-info.txt"),format!("recorded_frames={}\nomitted_frames={}\nScope: UI callback entry through workspace refresh; probe callbacks, final preferences, event-loop rendering and scheduling excluded.\n",s.ui_frames.len(),s.ui_frames_omitted))?;
    }
    result?;
    cleanup?;
    worker_result?;
    window_save?;
    layout_save?;
    session_save?;
    preference_save?;
    if let Some(e) = &state.borrow().error {
        return Err(e.clone().into());
    }
    check(
        state.borrow().done && state.borrow().batches > 0,
        "soak did not finish",
    )?;
    check(
        terminals.iter().all(|t| !t.accepts_input()),
        "closed soak terminal still accepts input",
    )?;
    drop(choices);
    drop(screens);
    drop(terminals);
    drop(app);
    check(
        pool.reserved_bytes() == 0 && weak.iter().all(|s| s.upgrade().is_none()),
        "soak retained screens/history after cleanup",
    )?;
    std::fs::write(data.join("soak-result.txt"),format!("passed\nduration_seconds={}\ntabs={count}\nbatches={}\ngenerated_rows={}\nclosed_history_reserved_bytes={}\n",duration.as_secs(),state.borrow().batches,state.borrow().batches*count*ROWS,pool.reserved_bytes()))?;
    Ok(())
}
