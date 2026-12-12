use crate::{smooth, Anchor};

#[derive(Clone, Copy, Debug)]
pub struct Vertex {
    pub position: [f32; 2],
    pub uv: [f32; 2],
}
#[derive(Default, Debug)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub cells: [usize; 2],
}
/// RGBA data, deliberately independent of an image library.
#[derive(Clone, Copy)]
pub struct Alpha<'a> {
    pub rgba: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub origin: [f32; 2],
}
impl Alpha<'_> {
    pub fn opaque_at(&self, p: [f32; 2]) -> bool {
        let x = p[0] - self.origin[0];
        let y = p[1] - self.origin[1];
        if x < 0. || y < 0. || x >= self.width as f32 || y >= self.height as f32 {
            return false;
        }
        self.rgba[(y as usize * self.width as usize + x as usize) * 4 + 3] != 0
    }
}
pub fn mesh(alpha: Alpha<'_>, cell_size: f32) -> Mesh {
    assert_eq!(
        alpha.rgba.len(),
        alpha.width as usize * alpha.height as usize * 4
    );
    assert!(cell_size.is_finite() && cell_size > 0.);
    if alpha.width == 0 || alpha.height == 0 {
        return Mesh::default();
    }
    let nx = ((alpha.width as f32 / cell_size).ceil() as usize).clamp(1, 128);
    let ny = ((alpha.height as f32 / cell_size).ceil() as usize).clamp(1, 128);
    let mut occupied = vec![false; nx * ny];
    for (i, p) in alpha.rgba.chunks_exact(4).enumerate() {
        if p[3] != 0 {
            let x = i % alpha.width as usize;
            let y = i / alpha.width as usize;
            occupied[(y * ny / alpha.height as usize) * nx + x * nx / alpha.width as usize] = true;
        }
    }
    let mut out = Mesh {
        cells: [nx, ny],
        ..Mesh::default()
    };
    let mut lookup = vec![u32::MAX; (nx + 1) * (ny + 1)];
    for y in 0..ny {
        for x in 0..nx {
            let keep = (y.saturating_sub(1)..=(y + 1).min(ny - 1)).any(|yy| {
                (x.saturating_sub(1)..=(x + 1).min(nx - 1)).any(|xx| occupied[yy * nx + xx])
            });
            if !keep {
                continue;
            }
            let mut corners = [0; 4];
            for (i, (xx, yy)) in [(x, y), (x, y + 1), (x + 1, y), (x + 1, y + 1)]
                .into_iter()
                .enumerate()
            {
                let entry = &mut lookup[yy * (nx + 1) + xx];
                if *entry == u32::MAX {
                    *entry = out.vertices.len() as u32;
                    let uv = [xx as f32 / nx as f32, yy as f32 / ny as f32];
                    out.vertices.push(Vertex {
                        position: [
                            alpha.origin[0] + uv[0] * alpha.width as f32,
                            alpha.origin[1] + uv[1] * alpha.height as f32,
                        ],
                        uv,
                    });
                }
                corners[i] = *entry;
            }
            let [a, b, c, d] = corners;
            out.indices.extend_from_slice(&[a, b, c, c, b, d]);
        }
    }
    out
}
pub fn anchor_weight(position: [f32; 2], anchor: &Anchor, pin: Option<Alpha<'_>>) -> f32 {
    if pin.is_some_and(|p| p.opaque_at(position)) {
        return 0.;
    }
    let distance = (position[0] - anchor.point[0]) * anchor.axis[0]
        + (position[1] - anchor.point[1]) * anchor.axis[1];
    smooth(distance / anchor.length).powf(anchor.falloff)
}
pub fn region_weight(position: [f32; 2], center: [f32; 2], radius: f32, canvas: [f32; 2]) -> f32 {
    let dx = (position[0] - center[0]) / (radius * canvas[0]);
    let dy = (position[1] - center[1]) / (radius * canvas[1]);
    smooth(1. - dx.hypot(dy))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_full_sparse_and_bounded_meshes() {
        let mut bytes = vec![0; 80 * 80 * 4];
        fn alpha(b: &[u8]) -> Alpha<'_> {
            Alpha {
                rgba: b,
                width: 80,
                height: 80,
                origin: [20., 10.],
            }
        }
        assert!(mesh(alpha(&bytes), 16.).indices.is_empty());
        bytes.fill(255);
        let m = mesh(alpha(&bytes), 16.);
        assert_eq!(m.indices.len(), 5 * 5 * 6);
        assert_eq!(m.vertices.len(), 36);
        bytes.fill(0);
        bytes[(40 * 80 + 40) * 4 + 3] = 255;
        let m = mesh(alpha(&bytes), 16.);
        assert_eq!(m.indices.len(), 9 * 6);
        assert_eq!(m.vertices.len(), 16);
        let m = mesh(alpha(&bytes), 0.1);
        assert_eq!(m.cells, [128, 128]);
        assert!(m.indices.iter().all(|i| (*i as usize) < m.vertices.len()));
    }
    #[test]
    fn all_anchor_sides_point_anchor_pin_and_region() {
        for (side, root, tip) in [
            ("top", [50., 0.], [50., 100.]),
            ("bottom", [50., 100.], [50., 0.]),
            ("left", [0., 50.], [100., 50.]),
            ("right", [100., 50.], [0., 50.]),
        ] {
            let p = serde_json::from_value(serde_json::json!({"anchor":side})).unwrap();
            let crate::Motion::Sway { anchor, .. } =
                crate::parse("sway", &p, [0., 0., 100., 100.], [100.; 2], &mut vec![]).unwrap()
            else {
                panic!()
            };
            assert_eq!(anchor_weight(root, &anchor, None), 0.);
            assert_eq!(anchor_weight(tip, &anchor, None), 1.);
            let bytes = [0, 0, 0, 255];
            assert_eq!(
                anchor_weight(
                    tip,
                    &anchor,
                    Some(Alpha {
                        rgba: &bytes,
                        width: 1,
                        height: 1,
                        origin: tip
                    })
                ),
                0.
            );
        }
        let p = serde_json::from_value(serde_json::json!({"anchor":{"x":1,"y":0.5}})).unwrap();
        let crate::Motion::Sway { anchor, .. } =
            crate::parse("sway", &p, [0., 0., 100., 100.], [100.; 2], &mut vec![]).unwrap()
        else {
            panic!()
        };
        assert_eq!(anchor.axis, [-1., 0.]);
        assert_eq!(region_weight([50.; 2], [50.; 2], 0.25, [100.; 2]), 1.);
        assert_eq!(region_weight([100.; 2], [50.; 2], 0.25, [100.; 2]), 0.);
    }
}
