//! Fixed-memory summaries cover every callback, including the tail after raw capture fills.
use std::io::{self, Write};
const METRICS: [&str; 4] = ["callback", "fit", "refresh", "start_gap"];
type Frame = [u128; 5];
pub(super) struct Measure {
    count: u64,
    min: u128,
    max: u128,
    sum: u128,
    sum_saturated: bool,
    bins: [u64; 129],
}
impl Default for Measure {
    fn default() -> Self {
        Self {
            count: 0,
            min: u128::MAX,
            max: 0,
            sum: 0,
            sum_saturated: false,
            bins: [0; 129],
        }
    }
}
impl Measure {
    pub(super) fn observe(&mut self, value: u128) {
        self.count = self.count.saturating_add(1);
        self.min = self.min.min(value);
        self.max = self.max.max(value);
        match self.sum.checked_add(value) {
            Some(sum) => self.sum = sum,
            None => {
                self.sum = u128::MAX;
                self.sum_saturated = true;
            }
        }
        let index = (128 - value.leading_zeros()) as usize;
        self.bins[index] = self.bins[index].saturating_add(1);
    }
    /// Nearest-rank percentile interval; never present a bucket boundary as an exact quantile.
    fn percentile(&self, percent: u8) -> Option<(u128, u128)> {
        if self.count == 0 {
            return None;
        }
        let rank = (u128::from(self.count) * u128::from(percent))
            .div_ceil(100)
            .max(1);
        let mut cumulative = 0_u128;
        for (i, count) in self.bins.iter().enumerate() {
            cumulative += u128::from(*count);
            if cumulative >= rank {
                return Some(if i == 0 {
                    (0, 0)
                } else {
                    (
                        1_u128 << (i - 1),
                        if i == 128 {
                            u128::MAX
                        } else {
                            (1_u128 << i) - 1
                        },
                    )
                });
            }
        }
        None
    }
    pub(super) fn write_header(out: &mut impl Write) -> io::Result<()> {
        writeln!(out,"scope\tmetric\tsamples\tmin_us\tmax_us\tmean_floor_us\tp50_lower_us\tp50_upper_us\tp95_lower_us\tp95_upper_us\tp99_lower_us\tp99_upper_us\tsum_saturated")?;
        Ok(())
    }
    pub(super) fn write_row(
        &self,
        out: &mut impl Write,
        scope: &str,
        name: &str,
    ) -> io::Result<()> {
        let optional = |v: Option<u128>| v.map_or_else(String::new, |n| n.to_string());
        let mean = if self.count == 0 || self.sum_saturated {
            None
        } else {
            Some(self.sum / u128::from(self.count))
        };
        let range = |percent| {
            self.percentile(percent).map_or_else(
                || (String::new(), String::new()),
                |(l, h)| (l.to_string(), h.to_string()),
            )
        };
        let (p50l, p50h) = range(50);
        let (p95l, p95h) = range(95);
        let (p99l, p99h) = range(99);
        writeln!(
            out,
            "{scope}\t{name}\t{}\t{}\t{}\t{}\t{p50l}\t{p50h}\t{p95l}\t{p95h}\t{p99l}\t{p99h}\t{}",
            self.count,
            optional((self.count > 0).then_some(self.min)),
            optional((self.count > 0).then_some(self.max)),
            optional(mean),
            self.sum_saturated
        )?;
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Timings {
    all: [Measure; 4],
    steady: [Measure; 4],
    all_peaks: [Option<Frame>; 4],
    steady_peaks: [Option<Frame>; 4],
}
impl Timings {
    pub fn observe(&mut self, frame: Frame) {
        for i in 0..4 {
            let value = frame[i + 1];
            self.all[i].observe(value);
            if self.all_peaks[i].is_none_or(|old| value > old[i + 1]) {
                self.all_peaks[i] = Some(frame);
            }
            // Match the documented historical warm-up exclusion; keep all-frame totals too.
            if frame[0] > 1000 {
                self.steady[i].observe(value);
                if self.steady_peaks[i].is_none_or(|old| value > old[i + 1]) {
                    self.steady_peaks[i] = Some(frame);
                }
            }
        }
    }
    pub fn frames(&self) -> u64 {
        self.all[0].count
    }
    pub fn steady_frames(&self) -> u64 {
        self.steady[0].count
    }
    pub fn write_summary(&self, out: &mut impl Write) -> io::Result<()> {
        Measure::write_header(out)?;
        for (scope, values) in [("all", &self.all), ("after_1000ms", &self.steady)] {
            for (name, m) in METRICS.iter().zip(values) {
                m.write_row(out, scope, name)?;
            }
        }
        Ok(())
    }
    pub fn write_peaks(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "scope\tmetric\telapsed_ms\tcallback_us\tfit_us\trefresh_us\tstart_gap_us"
        )?;
        for (scope, peaks) in [
            ("all", &self.all_peaks),
            ("after_1000ms", &self.steady_peaks),
        ] {
            for (name, peak) in METRICS.iter().zip(peaks) {
                if let Some(f) = peak {
                    writeln!(
                        out,
                        "{scope}\t{name}\t{}\t{}\t{}\t{}\t{}",
                        f[0], f[1], f[2], f[3], f[4]
                    )?;
                }
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tail_after_raw_capture_limit_keeps_all_metrics_and_peak_frame() {
        let mut t = Timings::default();
        for i in 0..20_000 {
            t.observe([i, 1, 2, 3, 4]);
        }
        let late = [600_001, 110_000, 90_000, 70_000, 130_000];
        t.observe(late);
        assert_eq!(t.frames(), 20_001);
        assert_eq!(t.steady_frames(), 19_000);
        for i in 0..4 {
            assert_eq!(t.all[i].max, late[i + 1]);
            assert_eq!(t.steady_peaks[i], Some(late));
        }
        let mut out = Vec::new();
        t.write_summary(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let callback = text
            .lines()
            .find(|l| l.starts_with("all\tcallback\t"))
            .unwrap()
            .split('\t')
            .collect::<Vec<_>>();
        assert_eq!(callback[2], "20001");
        assert_eq!(callback[4], "110000");
    }
    #[test]
    fn quantile_intervals_contain_exact_sorted_nearest_rank_values() {
        let mut seed = 17_u64;
        let mut values = vec![
            0,
            0,
            1,
            2,
            3,
            127,
            128,
            255,
            256,
            u64::MAX as u128 + 1,
            u128::MAX,
        ];
        for _ in 0..2000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            values.push(u128::from(seed % 100_000));
        }
        let mut m = Measure::default();
        for n in &values {
            m.observe(*n);
        }
        values.sort_unstable();
        for p in [1, 50, 95, 99, 100] {
            let rank = (values.len() * usize::from(p)).div_ceil(100) - 1;
            let (l, h) = m.percentile(p).unwrap();
            assert!((l..=h).contains(&values[rank]));
        }
    }
    #[test]
    fn empty_zero_and_warmup_have_distinct_counts() {
        let mut t = Timings::default();
        assert_eq!(t.all[0].percentile(99), None);
        t.observe([1000, 0, 0, 0, 0]);
        assert_eq!(t.frames(), 1);
        assert_eq!(t.steady_frames(), 0);
        assert_eq!(t.all[0].percentile(95), Some((0, 0)));
        t.observe([1001, 1, 2, 3, 4]);
        assert_eq!(t.steady_frames(), 1);
        assert_eq!(t.steady[0].min, 1);
    }
    #[test]
    fn saturated_sum_never_exports_a_false_average() {
        let mut t = Timings::default();
        t.observe([2000, u128::MAX, 0, 0, 0]);
        t.observe([3000, 1, 0, 0, 0]);
        let mut out = Vec::new();
        t.write_summary(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let row = text
            .lines()
            .find(|l| l.starts_with("all\tcallback\t"))
            .unwrap()
            .split('\t')
            .collect::<Vec<_>>();
        assert_eq!(row[5], "");
        assert_eq!(row[12], "true");
        assert_eq!(t.all[0].max, u128::MAX);
    }
    #[test]
    fn peaks_retain_the_original_correlated_frame_not_independent_column_maxima() {
        let mut t = Timings::default();
        let a = [2000, 90, 1, 2, 3];
        let b = [3000, 10, 80, 70, 60];
        t.observe(a);
        t.observe(b);
        let mut out = Vec::new();
        t.write_peaks(&mut out).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s
            .lines()
            .any(|l| l == "after_1000ms\tcallback\t2000\t90\t1\t2\t3"));
        assert!(s
            .lines()
            .any(|l| l == "after_1000ms\tfit\t3000\t10\t80\t70\t60"));
    }
}
