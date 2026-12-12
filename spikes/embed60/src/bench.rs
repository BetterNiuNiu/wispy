use serde::Serialize;
use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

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

#[derive(Debug, Serialize)]
pub struct PauseEvent {
    pub seconds: f64,
    pub paused: bool,
    pub reason: &'static str,
}

#[derive(Serialize)]
pub struct Report {
    pub refresh_hz: f64,
    pub frames_presented: u64,
    pub measurement_seconds: f64,
    pub average_fps: f64,
    pub frame_interval_ms: Option<Stats>,
    pub dropped_frames: usize,
    pub gpu_time_ms: Option<GpuStats>,
    pub gpu_samples: usize,
    pub process_cpu_percent_one_core: f64,
    pub peak_working_set_mb: f64,
    pub adapter: String,
    pub backend: String,
    pub present_path: String,
    pub mode: String,
    pub layers: u32,
    pub resolution: [u32; 2],
    pub pause_events: Vec<PauseEvent>,
    pub paused_at_measurement_start: bool,
    pub visibility_pause_disabled: bool,
    pub renderer_recreations: u64,
    pub pacing: &'static str,
    pub surface_errors: u64,
    pub complete: bool,
}

#[derive(Serialize)]
pub struct GpuStats {
    pub p50: f64,
    pub p99: f64,
}

pub fn save(report: &Report) -> anyhow::Result<PathBuf> {
    // Anchored to the package, independent of the shell's working directory.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spike-data/m0");
    std::fs::create_dir_all(&root)?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let path = root.join(format!("bench-{}-{stamp}.json", report.mode));
    let json = serde_json::to_string(report)?;
    std::fs::write(&path, format!("{json}\n"))?;
    println!("{json}");
    Ok(path)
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
