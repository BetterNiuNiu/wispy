use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Stats {
    pub min: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

/// Linear interpolation between adjacent sorted samples (inclusive endpoints).
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    assert!(!sorted.is_empty());
    let index = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = index.floor() as usize;
    let hi = index.ceil() as usize;
    sorted[lo] + (sorted[hi] - sorted[lo]) * index.fract()
}

pub fn stats(samples: &[f64]) -> Option<Stats> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable_by(f64::total_cmp);
    Some(Stats {
        min: sorted[0],
        p50: percentile(&sorted, 0.5),
        p95: percentile(&sorted, 0.95),
        p99: percentile(&sorted, 0.99),
        max: *sorted.last().unwrap(),
    })
}

pub fn dropped(samples: &[f64], refresh: f64) -> usize {
    samples.iter().filter(|&&ms| ms > 1500.0 / refresh).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percentiles_and_empty_input() {
        assert!(stats(&[]).is_none());
        let s = stats(&[40., 10., 20., 30.]).unwrap();
        assert_eq!(s.min, 10.);
        assert_eq!(s.p50, 25.);
        assert!((s.p95 - 38.5).abs() < 1e-9);
        assert!((s.p99 - 39.7).abs() < 1e-9);
        assert_eq!(s.max, 40.);
        assert_eq!(percentile(&[7.], 0.99), 7.);
    }
    #[test]
    fn drops_use_strict_refresh_relative_threshold() {
        assert_eq!(dropped(&[16.67, 25., 25.001, 50.], 60.), 2);
        assert_eq!(dropped(&[8.33, 12.5, 12.501], 120.), 1);
    }
}

/// A single daemon-process resource snapshot.
#[derive(Clone, Copy, Debug)]
pub struct ProcessUsage {
    pub cpu_seconds: f64,
    pub cpu_cycles: u64,
    pub working_set_bytes: u64,
}
impl ProcessUsage {
    pub fn cpu_percent_since(self, start: Self, elapsed: f64) -> Option<f64> {
        // GetProcessTimes has a much coarser effective accounting resolution than
        // its 100 ns units. If cycles advanced but time did not, zero is misleading.
        if self.cpu_cycles < start.cpu_cycles
            || (self.cpu_seconds == start.cpu_seconds && self.cpu_cycles > start.cpu_cycles)
        {
            return None;
        }
        cpu_percent_one_core(start.cpu_seconds, self.cpu_seconds, elapsed)
    }
}

/// Process CPU seconds divided by monotonic elapsed wall time, relative to one core.
/// Missing/reset counters and an invalid interval are unavailable, never fabricated zeroes.
pub fn cpu_percent_one_core(start: f64, end: f64, elapsed: f64) -> Option<f64> {
    if !start.is_finite()
        || !end.is_finite()
        || !elapsed.is_finite()
        || start < 0.
        || end < start
        || elapsed <= 0.
    {
        return None;
    }
    Some((end - start) / elapsed * 100.)
}
#[cfg(test)]
mod cpu_tests {
    #[test]
    fn cycle_activity_with_quantized_time_is_unavailable_not_zero() {
        let start = super::ProcessUsage {
            cpu_seconds: 1.,
            cpu_cycles: 100,
            working_set_bytes: 0,
        };
        let end = super::ProcessUsage {
            cpu_cycles: 10000,
            ..start
        };
        assert_eq!(end.cpu_percent_since(start, 2.), None);
        assert_eq!(start.cpu_percent_since(start, 2.), Some(0.));
    }
    #[test]
    fn fractional_seconds_and_multiple_cores() {
        let cpu = super::cpu_percent_one_core;
        assert!((cpu(1.125, 1.140625, 2.).unwrap() - 0.78125).abs() < 1e-9);
        assert_eq!(cpu(10., 16., 2.), Some(300.));
        assert_eq!(cpu(10., 10., 2.), Some(0.));
        assert_eq!(cpu(11., 10., 2.), None);
        assert_eq!(cpu(1., 2., 0.), None);
        assert_eq!(cpu(f64::NAN, 2., 1.), None);
    }
}
