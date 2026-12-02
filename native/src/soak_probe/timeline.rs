//! Bounded, opt-in cross-callback context. CPU counters are coarse samples, not blocked time.
use super::timing::Measure;
use std::{
    cell::RefCell,
    io::{self, Write},
    rc::Rc,
    time::{Duration, Instant},
};
const NAMES: [&str; 11] = [
    "controls",
    "workspace",
    "shell",
    "acceptance",
    "preferences",
    "callback_body",
    "start_gap",
    "between_bodies",
    "fit",
    "refresh",
    "view_ensure",
];
const RANKS: [(usize, &str); 3] = [
    (5, "callback_body"),
    (6, "start_gap"),
    (7, "between_bodies"),
];
const LIMIT: usize = 16;
const FRAME_FIELDS: [&str; 21] = [
    "start_us",
    "end_us",
    "controls_us",
    "workspace_us",
    "shell_us",
    "acceptance_us",
    "preferences_us",
    "body_us",
    "fit_us",
    "refresh_us",
    "cpu_enter_100ns",
    "cpu_leave_100ns",
    "cpu_body_100ns",
    "complete",
    "view_ensure_us",
    "created_views",
    "selected_index",
    "cycles_enter",
    "cycles_leave",
    "cycles_body",
    "window_active",
];
#[derive(Clone, Copy)]
struct Frame {
    elapsed: u128,
    points: [u128; 6],
    fit_refresh: [u128; 2],
    view_ensure: u128,
    created: u32,
    selected: Option<usize>,
    cpu: [Option<u64>; 2],
    cycles: [Option<u64>; 2],
    window_active: Option<bool>,
    complete: bool,
}
impl Frame {
    fn phases(self) -> [u128; 5] {
        std::array::from_fn(|i| self.points[i + 1] - self.points[i])
    }
    fn body(self) -> u128 {
        self.points[5] - self.points[0]
    }
    fn fields(self) -> Vec<String> {
        let p = self.phases();
        let cpu = |n: Option<u64>| n.map_or_else(String::new, |v| v.to_string());
        let mut fields = [
            self.points[0],
            self.points[5],
            p[0],
            p[1],
            p[2],
            p[3],
            p[4],
            self.body(),
            self.fit_refresh[0],
            self.fit_refresh[1],
        ]
        .map(|v| v.to_string())
        .to_vec();
        fields.extend([
            cpu(self.cpu[0]),
            cpu(self.cpu[1]),
            cpu(delta(self.cpu[1], self.cpu[0])),
            self.complete.to_string(),
        ]);
        fields.extend([
            self.view_ensure.to_string(),
            self.created.to_string(),
            self.selected.map_or_else(String::new, |n| n.to_string()),
            cpu(self.cycles[0]),
            cpu(self.cycles[1]),
            cpu(delta(self.cycles[1], self.cycles[0])),
            self.window_active
                .map_or_else(String::new, |v| v.to_string()),
        ]);
        fields
    }
}
fn delta(end: Option<u64>, start: Option<u64>) -> Option<u64> {
    end?.checked_sub(start?)
}
#[derive(Clone, Copy)]
struct Pair {
    seq: u64,
    current: Frame,
    previous: Option<(u64, Frame)>,
    elapsed: u128,
    previous_elapsed: Option<u128>,
    previous_collection: Option<u128>,
}
impl Pair {
    fn metrics(self) -> [Option<u128>; 11] {
        let p = self.current.phases();
        let old = self.previous.map(|(_, f)| f);
        [
            Some(p[0]),
            Some(p[1]),
            Some(p[2]),
            Some(p[3]),
            Some(p[4]),
            Some(self.current.body()),
            old.map(|f| self.current.points[0] - f.points[0]),
            old.map(|f| self.current.points[0] - f.points[5]),
            Some(self.current.fit_refresh[0]),
            Some(self.current.fit_refresh[1]),
            Some(self.current.view_ensure),
        ]
    }
}
struct Ranked {
    value: u128,
    pair: Pair,
}
pub(super) struct Timeline {
    epoch: Instant,
    run_start: Option<Instant>,
    frames: u64,
    invalid: u64,
    overlap: u64,
    incomplete: u64,
    cpu_missing: u64,
    cpu_regressions: u64,
    cycles_missing: u64,
    cycles_regressions: u64,
    previous: Option<(u64, Frame)>,
    stats: [[Measure; 11]; 2],
    collections: [Measure; 2],
    last_collection: Option<u128>,
    top: [[Vec<Ranked>; 3]; 2],
}
impl Timeline {
    pub fn new() -> Self {
        Self {
            epoch: Instant::now(),
            run_start: None,
            frames: 0,
            invalid: 0,
            overlap: 0,
            incomplete: 0,
            cpu_missing: 0,
            cpu_regressions: 0,
            cycles_missing: 0,
            cycles_regressions: 0,
            previous: None,
            stats: Default::default(),
            collections: Default::default(),
            last_collection: None,
            top: Default::default(),
        }
    }
    pub fn start_run(&mut self, now: Instant) {
        self.run_start = Some(now);
    }
    pub fn frames(&self) -> u64 {
        self.frames
    }
    pub fn valid(&self) -> bool {
        self.invalid == 0 && self.overlap == 0 && self.incomplete == 0
    }
    fn record(&mut self, current: Frame) {
        if current.points.windows(2).any(|p| p[1] < p[0]) {
            self.invalid += 1;
            self.previous = None;
            self.last_collection = None;
            return;
        }
        self.frames += 1;
        self.incomplete += u64::from(!current.complete);
        self.cpu_missing += u64::from(current.cpu.iter().any(Option::is_none));
        self.cycles_missing += u64::from(current.cycles.iter().any(Option::is_none));
        self.cycles_regressions += u64::from(matches!(current.cycles, [Some(a),Some(b)] if b < a));
        self.cpu_regressions += u64::from(matches!(current.cpu, [Some(a), Some(b)] if b < a));
        let previous = self
            .previous
            .filter(|(_, f)| f.points[5] <= current.points[0]);
        if self.previous.is_some() && previous.is_none() {
            self.overlap += 1;
        }
        if let Some((_, old)) = previous {
            self.cpu_regressions +=
                u64::from(matches!((old.cpu[1],current.cpu[0]), (Some(a),Some(b)) if b < a));
        }
        if let Some((_, old)) = previous {
            self.cycles_regressions +=
                u64::from(matches!((old.cycles[1],current.cycles[0]), (Some(a),Some(b)) if b < a));
        }
        let pair = Pair {
            seq: self.frames,
            current,
            previous,
            elapsed: current.elapsed,
            previous_elapsed: previous.map(|(_, f)| f.elapsed),
            previous_collection: previous.and(self.last_collection),
        };
        for scope in 0..2 {
            if scope == 1 && pair.elapsed / 1000 <= 1000 {
                continue;
            }
            for (m, value) in self.stats[scope].iter_mut().zip(pair.metrics()) {
                if let Some(value) = value {
                    m.observe(value);
                }
            }
            for (rank, (metric, _)) in RANKS.iter().enumerate() {
                let Some(value) = pair.metrics()[*metric] else {
                    continue;
                };
                let rows = &mut self.top[scope][rank];
                if rows.len() == LIMIT {
                    if value <= rows.last().unwrap().value {
                        continue;
                    }
                    rows.pop();
                }
                let at = rows.partition_point(|entry| entry.value >= value);
                rows.insert(at, Ranked { value, pair });
            }
        }
        self.previous = Some((self.frames, current));
        self.last_collection = None;
    }
    fn end_collection(&mut self, elapsed_us: u128) {
        if let Some((_, frame)) = self.previous {
            self.collections[0].observe(elapsed_us);
            if frame.elapsed / 1000 > 1000 {
                self.collections[1].observe(elapsed_us);
            }
            self.last_collection = Some(elapsed_us);
        }
    }
    pub fn write_summary(&self, out: &mut impl Write) -> io::Result<()> {
        Measure::write_header(out)?;
        for (scope, stats) in ["all", "after_1000ms"].into_iter().zip(&self.stats) {
            for (name, m) in NAMES.iter().zip(stats) {
                m.write_row(out, scope, name)?;
            }
        }
        for (scope, m) in ["all", "after_1000ms"].into_iter().zip(&self.collections) {
            m.write_row(out, scope, "collection")?;
        }
        Ok(())
    }
    pub fn write_top(&self, out: &mut impl Write) -> io::Result<()> {
        let mut header = [
            "scope",
            "rank_metric",
            "rank",
            "seq",
            "previous_seq",
            "elapsed_us",
            "previous_elapsed_us",
            "previous_collection_us",
            "start_gap_us",
            "between_bodies_us",
        ]
        .map(str::to_owned)
        .to_vec();
        for prefix in ["current", "previous"] {
            for field in FRAME_FIELDS {
                header.push(format!("{prefix}_{field}"));
            }
        }
        header.push("between_cpu_100ns".into());
        header.push("between_cycles".into());
        writeln!(out, "{}", header.join("\t"))?;
        let optional = |n: Option<u128>| n.map_or_else(String::new, |v| v.to_string());
        for (scope, ranks) in ["all", "after_1000ms"].into_iter().zip(&self.top) {
            for ((_, name), rows) in RANKS.iter().zip(ranks) {
                for (rank, row) in rows.iter().enumerate() {
                    let p = row.pair;
                    let mut fields = vec![
                        scope.into(),
                        (*name).into(),
                        (rank + 1).to_string(),
                        p.seq.to_string(),
                        optional(p.previous.map(|(seq, _)| u128::from(seq))),
                        p.elapsed.to_string(),
                        optional(p.previous_elapsed),
                        optional(p.previous_collection),
                        optional(p.metrics()[6]),
                        optional(p.metrics()[7]),
                    ];
                    fields.extend(p.current.fields());
                    fields.extend(p.previous.map_or_else(
                        || vec![String::new(); FRAME_FIELDS.len()],
                        |(_, f)| f.fields(),
                    ));
                    fields.push(optional(
                        p.previous
                            .and_then(|(_, f)| delta(p.current.cpu[0], f.cpu[1]))
                            .map(u128::from),
                    ));
                    fields.push(optional(
                        p.previous
                            .and_then(|(_, f)| delta(p.current.cycles[0], f.cycles[1]))
                            .map(u128::from),
                    ));
                    writeln!(out, "{}", fields.join("\t"))?;
                }
            }
        }
        Ok(())
    }
    pub fn write_info(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(out,"schema_version=3\nframes={}\ninvalid_frames={}\noverlapping_frames={}\nincomplete_frames={}\ncpu_missing_frames={}\ncpu_regressions={}\ncycles_missing_frames={}\ncycles_regressions={}\nmax_retained_rows={}\nScope: five ordered body regions, with current and previous complete measured bodies. between_bodies includes event-loop work, waiting, scheduling and final measurement/destructor overhead; it is not pure idle or render time. End-of-body collection is excluded from body; collection wall cost is reported separately and includes final sampling/recording overhead except its own aggregate update. CPU uses GetThreadTimes (100ns units, coarse accounting); never subtract from wall time as exact blocked time. First interval is absent. Steady uses floor(elapsed_us/1000)>1000, matching legacy timing. Quantiles are bucket intervals. Normal application runs do not sample. Thread cycles are raw QueryThreadCycleTime counts, never milliseconds or exact blocked time. Sampling endpoints are not atomic with wall/CPU clocks. window_active is the last winit focus notification, not an occlusion or foreground guarantee.\n",self.frames,self.invalid,self.overlap,self.incomplete,self.cpu_missing,self.cpu_regressions,self.cycles_missing,self.cycles_regressions,LIMIT*RANKS.len()*2)
    }
}
/// Lives only for one opt-in timer callback. Drop also records early returns explicitly.
pub(crate) struct FrameTrace {
    log: Rc<RefCell<Timeline>>,
    epoch: Instant,
    points: [Instant; 6],
    next: usize,
    extra: bool,
    fit_refresh: [u128; 2],
    view_ensure: u128,
    created: u32,
    selected: Option<usize>,
    cpu_enter: Option<u64>,
    cycles_enter: Option<u64>,
    window_active: Option<bool>,
}
impl FrameTrace {
    pub(super) fn new(log: Rc<RefCell<Timeline>>, started: Instant) -> Self {
        let epoch = log.borrow().epoch;
        Self {
            log,
            epoch,
            points: [started; 6],
            next: 1,
            extra: false,
            fit_refresh: [0; 2],
            view_ensure: 0,
            created: 0,
            selected: None,
            cpu_enter: cpu_time(),
            cycles_enter: cycle_time(),
            window_active: None,
        }
    }
    pub fn window_active(&mut self, active: bool) {
        self.window_active = Some(active);
    }
    pub fn checkpoint(&mut self) {
        if self.next <= 4 {
            self.points[self.next] = Instant::now();
            self.next += 1;
        } else {
            self.extra = true;
        }
    }
    pub fn view_ensured(&mut self, selected: usize, elapsed: Duration, created: bool) {
        self.view_ensure += elapsed.as_micros();
        self.created += u32::from(created);
        self.selected = Some(selected);
    }
    pub fn workspace_finished(&mut self, fit: Duration, refresh: Duration) {
        self.fit_refresh = [fit.as_micros(), refresh.as_micros()];
        self.checkpoint();
    }
}
impl Drop for FrameTrace {
    fn drop(&mut self) {
        let cycles_leave = cycle_time();
        let cpu_leave = cpu_time();
        let end = Instant::now();
        for point in self.points.iter_mut().skip(self.next) {
            *point = end;
        }
        let mut log = self.log.borrow_mut();
        let elapsed = log.run_start.map_or(0, |origin| {
            self.points[0].saturating_duration_since(origin).as_micros()
        });
        log.record(Frame {
            elapsed,
            points: self
                .points
                .map(|p| p.saturating_duration_since(self.epoch).as_micros()),
            fit_refresh: self.fit_refresh,
            view_ensure: self.view_ensure,
            created: self.created,
            selected: self.selected,
            cpu: [self.cpu_enter, cpu_leave],
            cycles: [self.cycles_enter, cycles_leave],
            window_active: self.window_active,
            complete: self.next == 5 && !self.extra,
        });
        log.end_collection(end.elapsed().as_micros());
    }
}
#[cfg(windows)]
fn cpu_time() -> Option<u64> {
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut std::ffi::c_void;
        fn GetThreadTimes(
            thread: *mut std::ffi::c_void,
            created: *mut FileTime,
            exited: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }
    let (mut c, mut e, mut k, mut u) = (
        FileTime::default(),
        FileTime::default(),
        FileTime::default(),
        FileTime::default(),
    );
    if unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) } == 0 {
        return None;
    }
    let ticks = |f: FileTime| (u64::from(f.high) << 32) | u64::from(f.low);
    ticks(k).checked_add(ticks(u))
}
#[cfg(not(windows))]
fn cpu_time() -> Option<u64> {
    None
}

#[cfg(windows)]
fn cycle_time() -> Option<u64> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut std::ffi::c_void;
        fn QueryThreadCycleTime(thread: *mut std::ffi::c_void, cycles: *mut u64) -> i32;
    }
    let mut cycles = 0;
    // Read only the calling UI thread. The count is not a duration or core-frequency estimate.
    (unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) } != 0).then_some(cycles)
}
#[cfg(not(windows))]
fn cycle_time() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(start: u128, phases: [u128; 5]) -> Frame {
        let mut points = [start; 6];
        for i in 0..5 {
            points[i + 1] = points[i] + phases[i];
        }
        Frame {
            elapsed: start,
            points,
            fit_refresh: [2, 3],
            view_ensure: 0,
            created: 0,
            selected: None,
            cpu: [Some(10), Some(20)],
            cycles: [Some(100), Some(200)],
            window_active: Some(true),
            complete: true,
        }
    }
    #[test]
    fn partitions_interval_using_the_preceding_body() {
        let mut t = Timeline::new();
        t.record(frame(2_000_000, [10, 20, 10, 20, 0]));
        t.record(frame(2_000_160, [10; 5]));
        let p = t.top[1][1][0].pair;
        let m = p.metrics();
        assert_eq!(m[6], Some(160));
        assert_eq!(m[7], Some(100));
        assert_eq!(p.previous.unwrap().1.body(), 60);
        assert_eq!(m[6].unwrap(), m[7].unwrap() + p.previous.unwrap().1.body());
    }
    #[test]
    fn previous_probe_cost_is_not_assigned_to_the_current_body() {
        let mut t = Timeline::new();
        let old = frame(2_000_000, [10, 20, 10, 80_000, 10]);
        let next = old.points[5] + 16_000;
        t.record(old);
        t.record(frame(next, [1; 5]));
        let p = t.top[1][1][0].pair;
        assert_eq!(p.metrics()[7], Some(16_000));
        assert_eq!(p.current.body(), 5);
        assert_eq!(p.previous.unwrap().1.phases()[3], 80_000);
    }
    #[test]
    fn long_between_body_delay_keeps_optional_cpu_context() {
        let mut t = Timeline::new();
        let mut a = frame(0, [20; 5]);
        a.cpu = [Some(10), Some(30)];
        let mut b = frame(100_000, [2; 5]);
        b.cpu = [Some(70), Some(80)];
        t.record(a);
        t.record(b);
        let p = t.top[0][2][0].pair;
        assert_eq!(p.metrics()[7], Some(99_900));
        assert_eq!(
            delta(p.current.cpu[0], p.previous.unwrap().1.cpu[1]),
            Some(40)
        );
    }
    #[test]
    fn first_interval_is_absent_and_warmup_boundary_is_strict() {
        let mut t = Timeline::new();
        t.record(frame(1_000_000, [1; 5]));
        assert!(t.top[0][1].is_empty());
        assert!(t.top[1][0].is_empty());
        t.record(frame(1_000_100, [1; 5]));
        assert!(t.top[1][0].is_empty());
        t.record(frame(1_001_000, [1; 5]));
        assert_eq!(t.top[1][0].len(), 1);
        let mut out = Vec::new();
        t.write_summary(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text
            .lines()
            .any(|l| l.starts_with("all\tcallback_body\t3\t")));
        assert!(text.lines().any(|l| l.starts_with("all\tstart_gap\t2\t")));
    }
    #[test]
    fn retention_is_bounded_and_late_tail_stall_keeps_its_predecessor() {
        let mut t = Timeline::new();
        for i in 0..20_000_u128 {
            t.record(frame(i * 16_000, [1; 5]));
        }
        let late = 20_000 * 16_000 + 100_000;
        t.record(frame(late, [2; 5]));
        assert_eq!(t.frames(), 20_001);
        assert!(t.top.iter().flatten().all(|v| v.len() <= LIMIT));
        let p = t.top[1][2][0].pair;
        assert_eq!(p.seq, 20_001);
        assert_eq!(p.previous.unwrap().0, 20_000);
        assert_eq!(p.current.points[0], late);
    }
    #[test]
    fn clock_disorder_is_reported_without_fabricated_intervals() {
        let mut t = Timeline::new();
        let mut bad = frame(0, [1; 5]);
        bad.points[3] = 0;
        t.record(bad);
        assert_eq!(t.invalid, 1);
        assert_eq!(t.frames(), 0);
        t.record(frame(100, [20; 5]));
        t.record(frame(150, [1; 5]));
        assert_eq!(t.overlap, 1);
        assert!(t.top[0][1].is_empty());
        assert!(!t.valid());
    }
    #[test]
    fn missing_or_regressing_cpu_is_blank_and_does_not_change_wall_time() {
        let mut t = Timeline::new();
        let mut f = frame(0, [10; 5]);
        f.cpu = [None, None];
        t.record(f);
        let mut f = frame(100, [10; 5]);
        f.cpu = [Some(20), Some(10)];
        t.record(f);
        assert_eq!(t.cpu_missing, 1);
        assert_eq!(t.cpu_regressions, 1);
        assert_eq!(t.top[0][2][0].pair.metrics()[7], Some(50));
        let mut out = Vec::new();
        t.write_top(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let header = text.lines().next().unwrap().split('\t').collect::<Vec<_>>();
        let cpu = header
            .iter()
            .position(|h| *h == "current_cpu_body_100ns")
            .unwrap();
        for line in text.lines().skip(1) {
            assert_eq!(line.split('\t').count(), header.len());
            assert_eq!(line.split('\t').nth(cpu), Some(""));
        }
    }
    #[test]
    fn view_creation_cost_and_identity_remain_attached_to_the_original_frame() {
        let mut t = Timeline::new();
        let mut old = frame(2_000_000, [1, 80_000, 1, 1, 1]);
        old.view_ensure = 70_000;
        old.created = 1;
        old.selected = Some(2);
        let next = old.points[5] + 16_000;
        t.record(old);
        t.record(frame(next, [1; 5]));
        let p = t.top[1][1][0].pair;
        assert_eq!(p.previous.unwrap().1.view_ensure, 70_000);
        assert_eq!(p.previous.unwrap().1.created, 1);
        assert_eq!(p.previous.unwrap().1.selected, Some(2));
        let mut out = Vec::new();
        t.write_top(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let mut rows = text.lines();
        let keys = rows.next().unwrap().split('\t').collect::<Vec<_>>();
        let ensure = keys
            .iter()
            .position(|k| *k == "previous_view_ensure_us")
            .unwrap();
        assert!(rows.any(|row| row.split('\t').nth(ensure) == Some("70000")));
    }
    #[test]
    fn previous_collection_is_measured_without_removing_it_from_between_time() {
        let mut t = Timeline::new();
        t.record(frame(0, [10; 5]));
        t.end_collection(7);
        t.record(frame(100, [10; 5]));
        let p = t.top[0][2][0].pair;
        assert_eq!(p.previous_collection, Some(7));
        assert_eq!(p.metrics()[7], Some(50));
        assert_eq!(t.last_collection, None);
    }
    #[test]
    fn guard_commits_once_and_marks_early_return_as_incomplete() {
        let log = Rc::new(RefCell::new(Timeline::new()));
        {
            let mut g = FrameTrace::new(log.clone(), Instant::now());
            g.checkpoint();
            g.workspace_finished(Duration::ZERO, Duration::ZERO);
            g.checkpoint();
            g.checkpoint();
        }
        assert_eq!(log.borrow().frames(), 1);
        assert!(log.borrow().valid());
        {
            let mut g = FrameTrace::new(log.clone(), Instant::now());
            g.checkpoint();
        }
        assert_eq!(log.borrow().frames(), 2);
        assert_eq!(log.borrow().incomplete, 1);
        assert!(!log.borrow().valid());
    }
    fn emitted_pairs(t: &Timeline) -> Vec<std::collections::HashMap<String, String>> {
        let mut out = Vec::new();
        t.write_top(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let mut rows = text.lines();
        let keys: Vec<_> = rows.next().unwrap().split('\t').collect();
        rows.map(|row| {
            let values: Vec<_> = row.split('\t').collect();
            assert_eq!(keys.len(), values.len());
            keys.iter()
                .zip(values)
                .map(|(k, v)| (k.to_string(), v.to_owned()))
                .collect()
        })
        .collect()
    }
    #[test]
    fn cycle_activity_survives_a_zero_cpu_tick_delta_and_keeps_focus_context() {
        let mut t = Timeline::new();
        let mut before = frame(2_000_000, [10; 5]);
        before.cpu = [Some(10), Some(10)];
        before.cycles = [Some(100), Some(200)];
        let mut after = frame(2_100_000, [10; 5]);
        after.cpu = [Some(10), Some(10)];
        after.cycles = [Some(50_000), Some(51_000)];
        after.window_active = Some(false);
        t.record(before);
        t.record(after);
        let rows = emitted_pairs(&t);
        assert!(rows.iter().any(|r| r["previous_seq"] == "1"));
        for row in rows.into_iter().filter(|r| r["previous_seq"] == "1") {
            assert_eq!(row["between_bodies_us"], "99950");
            assert_eq!(row["between_cpu_100ns"], "0");
            assert_eq!(row["between_cycles"], "49800");
            assert_eq!(row["previous_cycles_body"], "100");
            assert_eq!(row["current_cycles_body"], "1000");
            assert_eq!(row["previous_window_active"], "true");
            assert_eq!(row["current_window_active"], "false");
        }
        assert_eq!(t.cycles_missing, 0);
        assert_eq!(t.cycles_regressions, 0);
    }
    #[test]
    fn missing_and_regressing_cycles_are_blank_while_wall_records_remain_valid() {
        let mut t = Timeline::new();
        let mut first = frame(0, [10; 5]);
        first.cycles = [None, None];
        t.record(first);
        let mut second = frame(100, [10; 5]);
        second.cycles = [Some(500), Some(400)];
        second.window_active = None;
        t.record(second);
        let mut third = frame(200, [10; 5]);
        third.cycles = [Some(300), Some(350)];
        t.record(third);
        assert!(t.valid());
        assert_eq!(t.cycles_missing, 1);
        assert_eq!(t.cycles_regressions, 2);
        let rows = emitted_pairs(&t);
        assert!(rows.iter().any(|r| r["seq"] == "2"));
        for row in rows {
            if row["seq"] == "2" {
                assert_eq!(row["current_cycles_body"], "");
                assert_eq!(row["current_window_active"], "");
            }
            assert_eq!(row["between_cycles"], "");
        }
    }
    #[test]
    fn tail_cycle_context_outlives_raw_capture_without_growing_retention() {
        let mut t = Timeline::new();
        for i in 0..20_000_u128 {
            let mut f = frame(i * 16_000, [1; 5]);
            f.cycles = [Some(i as u64 * 1000), Some(i as u64 * 1000 + 50)];
            t.record(f);
        }
        let mut late = frame(20_000 * 16_000 + 100_000, [2; 5]);
        late.cycles = [Some(20_000_100), Some(20_000_300)];
        late.window_active = Some(false);
        t.record(late);
        assert!(t.top.iter().flatten().all(|r| r.len() <= LIMIT));
        let rows = emitted_pairs(&t);
        let tail = rows
            .iter()
            .find(|r| {
                r["scope"] == "after_1000ms"
                    && r["rank_metric"] == "between_bodies"
                    && r["rank"] == "1"
            })
            .unwrap();
        assert_eq!(tail["seq"], "20001");
        assert_eq!(tail["previous_seq"], "20000");
        assert_eq!(tail["between_cycles"], "1050");
        assert_eq!(tail["current_window_active"], "false");
        assert_eq!(t.cycles_regressions, 0);
    }
}
