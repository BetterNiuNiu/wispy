//! Deterministic animation preparation and fixed-step physics. No graphics API.
mod mesh;
mod params;
mod physics;
pub use mesh::*;
pub use params::*;
pub use physics::*;

pub fn smooth(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}
pub fn random(seed: u32) -> f32 {
    let mut x = seed.wrapping_add(0x9e3779b9);
    x = (x ^ (x >> 16)).wrapping_mul(0x85ebca6b);
    x = (x ^ (x >> 13)).wrapping_mul(0xc2b2ae35);
    ((x ^ (x >> 16)) >> 8) as f32 / 16777216.
}
pub fn noise(t: f32, seed: u32) -> f32 {
    let i = t.floor() as i32;
    let a = random(seed.wrapping_add(i as u32));
    let b = random(seed.wrapping_add(i.wrapping_add(1) as u32));
    (a + (b - a) * smooth(t.fract().rem_euclid(1.))) * 2. - 1.
}
impl Wind {
    pub fn sample(&self, time: f32, position: [f32; 2]) -> [f32; 2] {
        let t = time * self.speed + position[0] * 0.31 + position[1] * 0.19;
        let gust = 1. + self.gustiness * noise(t, 17);
        let angle = self.direction_deg.to_radians() + noise(t * 0.41, 81) * self.gustiness;
        [
            angle.cos() * self.strength * gust,
            angle.sin() * self.strength * gust,
        ]
    }
}

/// Constant-cost, seekable schedule. Consecutive primary intervals stay in the
/// requested range; triangular jitter avoids a repeating metronome.
pub fn blink_start(cycle: i32, interval: [f32; 2], seed: u32) -> f32 {
    let mean = (interval[0] + interval[1]) * 0.5;
    interval[0]
        + cycle as f32 * mean
        + random(seed.wrapping_add(cycle as u32)) * (interval[1] - interval[0]) * 0.5
}
pub fn blink_alpha(time: f32, interval: [f32; 2], duration: f32, double: f32, seed: u32) -> f32 {
    let cycle = ((time - interval[0]) / ((interval[0] + interval[1]) * 0.5)).floor() as i32;
    let mut alpha = 0_f32;
    for k in [cycle - 1, cycle, cycle + 1] {
        if k < 0 {
            continue;
        }
        let mut dt = time - blink_start(k, interval, seed);
        if dt > duration && random(seed.wrapping_add(k as u32).wrapping_add(4096)) < double {
            dt -= duration + 0.08;
        }
        if (0. ..duration).contains(&dt) {
            alpha = alpha.max(smooth((dt / duration).min(1. - dt / duration) * 6.));
        }
    }
    alpha
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wind_is_smooth_and_deterministic() {
        let w = Wind::default();
        for i in 0..1000 {
            let t = i as f32 / 100.;
            assert_eq!(w.sample(t, [0.2, 0.7]), w.sample(t, [0.2, 0.7]));
            let a = w.sample(t, [0., 0.]);
            let b = w.sample(t + 0.001, [0., 0.]);
            assert!((a[0] - b[0]).abs() < 0.01);
        }
    }
    #[test]
    fn blink_intervals_and_probability() {
        let mut mean = 0.;
        let mut doubles = 0;
        for k in 0..10000 {
            let dt = blink_start(k + 1, [2.5, 6.], 0) - blink_start(k, [2.5, 6.], 0);
            assert!((2.49..6.01).contains(&dt));
            mean += dt;
            doubles += usize::from(random(k as u32 + 4096) < 0.2);
        }
        assert!((mean / 10000. - 4.25).abs() < 0.01);
        assert!((1800..2200).contains(&doubles));
        let t = blink_start(0, [2.5, 6.], 0);
        assert!(blink_alpha(t + 0.06, [2.5, 6.], 0.12, 0.2, 0) > 0.99);
        assert_eq!(blink_alpha(0., [2.5, 6.], 0.12, 0.2, 0), 0.);
    }
}
