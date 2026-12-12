use crate::{Anchor, Wind};
pub const STEP: f64 = 1. / 120.;
#[derive(Clone, Copy)]
struct Node {
    rest: [f32; 2],
    position: [f32; 2],
    previous: [f32; 2],
    before: [f32; 2],
}
pub struct Chain {
    nodes: Vec<Node>,
    step: u64,
    stiffness: f32,
    damping: f32,
    gravity: f32,
    wind_response: f32,
    anchor: Anchor,
}
impl Chain {
    pub fn new(
        segments: usize,
        stiffness: f32,
        damping: f32,
        gravity: f32,
        wind_response: f32,
        anchor: Anchor,
    ) -> Self {
        let nodes = (0..=segments)
            .map(|i| {
                let t = i as f32 / segments as f32 * anchor.length;
                let p = [
                    anchor.point[0] + anchor.axis[0] * t,
                    anchor.point[1] + anchor.axis[1] * t,
                ];
                Node {
                    rest: p,
                    position: p,
                    previous: p,
                    before: p,
                }
            })
            .collect();
        Self {
            nodes,
            step: 0,
            stiffness,
            damping,
            gravity,
            wind_response,
            anchor,
        }
    }
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
    fn reset(&mut self) {
        self.step = 0;
        for n in &mut self.nodes {
            n.position = n.rest;
            n.previous = n.rest;
            n.before = n.rest;
        }
    }
    pub fn advance(&mut self, time: f64, wind: Wind) {
        let target = (time.max(0.) / STEP).floor() as u64;
        if target < self.step {
            self.reset();
        }
        while self.step < target {
            self.tick(wind);
            self.step += 1;
        }
    }
    fn tick(&mut self, wind: Wind) {
        let dt = STEP as f32;
        let len = self.anchor.length;
        let total = self.nodes.len() - 1;
        for (i, n) in self.nodes.iter_mut().enumerate() {
            n.before = n.position;
            if i == 0 {
                continue;
            }
            let t = self.step as f32 * dt;
            let w = wind.sample(t, [n.rest[0] / 1000., n.rest[1] / 1000.]);
            for (axis, force) in [
                w[0] * self.wind_response + (t * 1.7 + i as f32 * 0.3).sin() * 0.025,
                w[1] * self.wind_response + self.gravity,
            ]
            .into_iter()
            .enumerate()
            {
                let old = n.position[axis];
                let restoring = (n.rest[axis] - old) * self.stiffness * 16.;
                n.position[axis] += (old - n.previous[axis]) * (1. - self.damping)
                    + (force * len * 0.7 + restoring) * dt * dt;
                n.previous[axis] = old;
            }
        }
        let segment = len / total as f32;
        for _ in 0..8 {
            self.nodes[0].position = self.nodes[0].rest;
            for i in 1..self.nodes.len() {
                let (left, right) = self.nodes.split_at_mut(i);
                let a = &mut left[i - 1];
                let b = &mut right[0];
                let delta = [b.position[0] - a.position[0], b.position[1] - a.position[1]];
                let distance = delta[0].hypot(delta[1]).max(0.0001);
                let correction = (distance - segment) / distance;
                let share = if i == 1 { 1. } else { 0.5 };
                for (axis, d) in delta.into_iter().enumerate() {
                    b.position[axis] -= d * correction * share;
                    if i > 1 {
                        a.position[axis] += d * correction * 0.5;
                    }
                }
            }
        }
    }
    /// Offsets from rest, interpolated one physics step behind the render clock.
    pub fn write_offsets(&self, time: f64, out: &mut [[f32; 4]]) {
        let alpha = (time.max(0.) / STEP).fract() as f32;
        for (node, dst) in self.nodes.iter().zip(out) {
            *dst = [
                node.before[0] + (node.position[0] - node.before[0]) * alpha - node.rest[0],
                node.before[1] + (node.position[1] - node.before[1]) * alpha - node.rest[1],
                0.,
                0.,
            ];
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn chain() -> Chain {
        Chain::new(
            8,
            0.6,
            0.15,
            0.,
            1.,
            Anchor {
                point: [0., 0.],
                axis: [0., 1.],
                length: 200.,
                falloff: 1.6,
                pin_layer: None,
            },
        )
    }
    #[test]
    fn verlet_bounded_energy_and_seek_determinism() {
        let mut a = chain();
        let mut offsets = vec![[0.; 4]; 9];
        for i in 1..=10000 {
            a.advance(i as f64 * STEP, Wind::default());
            a.write_offsets(i as f64 * STEP, &mut offsets);
            assert_eq!(offsets[0], [0.; 4]);
            assert!(offsets
                .iter()
                .flatten()
                .all(|v| v.is_finite() && v.abs() < 450.));
            let energy: f32 = a
                .nodes
                .iter()
                .map(|n| {
                    (n.position[0] - n.previous[0]).powi(2)
                        + (n.position[1] - n.previous[1]).powi(2)
                })
                .sum();
            assert!(energy < 100.);
        }
        let mut b = chain();
        b.advance(10., Wind::default());
        a.advance(10., Wind::default());
        let mut other = vec![[0.; 4]; 9];
        a.write_offsets(10., &mut offsets);
        b.write_offsets(10., &mut other);
        assert_eq!(offsets, other);
        b.advance(0., Wind::default());
        b.advance(10., Wind::default());
        b.write_offsets(10., &mut other);
        assert_eq!(offsets, other);
    }
    #[test]
    fn chain_remains_finite_at_valid_parameter_extremes() {
        for (stiffness, damping, gravity) in [(0., 0., 10.), (1., 1., -10.)] {
            let mut c = Chain::new(
                64,
                stiffness,
                damping,
                gravity,
                10.,
                Anchor {
                    point: [20., 30.],
                    axis: [1., 0.],
                    length: 800.,
                    falloff: 1.6,
                    pin_layer: None,
                },
            );
            let wind = Wind {
                strength: 5.,
                gustiness: 1.,
                speed: 10.,
                ..Wind::default()
            };
            for i in 0..10000 {
                c.advance(i as f64 * STEP, wind);
                assert!(c.nodes.iter().all(|n| n
                    .position
                    .iter()
                    .chain(n.previous.iter())
                    .all(|v| v.is_finite() && v.abs() < 5000.)));
            }
        }
    }
}
