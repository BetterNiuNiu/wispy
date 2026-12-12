//! Absolute QPC deadlines keep FIFO early-return/occluded cases from overrunning
//! the monitor. Waiting is platform-specific; this schedule never spins.
pub struct Schedule {
    period: f64,
    next: Option<f64>,
}

impl Schedule {
    pub fn new(refresh_hz: f64, counter_hz: f64) -> Self {
        Self {
            period: counter_hz / refresh_hz,
            next: None,
        }
    }

    pub fn reset(&mut self) {
        self.next = None;
    }

    pub fn deadline(&mut self, now: f64) -> f64 {
        let next = self.next.unwrap_or(now);
        // Skip stale slots after suspension; do not render a backlog of frames.
        let target = if now - next >= self.period { now } else { next };
        self.next = Some(target + self.period);
        target
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn follows_refresh_without_accumulating_wait_jitter() {
        for hz in [60., 120., 144.] {
            let mut schedule = Schedule::new(hz, 1_000_000.);
            assert_eq!(schedule.deadline(0.), 0.);
            let expected = 1_000_000. / hz;
            assert!((schedule.deadline(100.) - expected).abs() < 1e-8);
            assert!((schedule.deadline(expected + 200.) - 2. * expected).abs() < 1e-8);
        }
    }
    #[test]
    fn resets_after_pause_and_skips_stale_deadlines() {
        let mut schedule = Schedule::new(100., 1000.);
        assert_eq!(schedule.deadline(0.), 0.);
        assert_eq!(schedule.deadline(100.), 100.);
        assert_eq!(schedule.deadline(101.), 110.);
        schedule.reset();
        assert_eq!(schedule.deadline(105.), 105.);
    }
}
