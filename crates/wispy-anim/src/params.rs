use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Wind {
    pub direction_deg: f32,
    pub strength: f32,
    pub gustiness: f32,
    pub speed: f32,
}
impl Default for Wind {
    fn default() -> Self {
        Self {
            direction_deg: 180.,
            strength: 0.5,
            gustiness: 0.4,
            speed: 1.,
        }
    }
}
impl Wind {
    pub fn validated(mut self, warnings: &mut Vec<String>) -> Self {
        for (name, value, lo, hi, default) in [
            ("direction_deg", &mut self.direction_deg, -360., 360., 180.),
            ("strength", &mut self.strength, 0., 5., 0.5),
            ("gustiness", &mut self.gustiness, 0., 1., 0.4),
            ("speed", &mut self.speed, 0., 10., 1.),
        ] {
            let old = *value;
            *value = if old.is_finite() {
                old.clamp(lo, hi)
            } else {
                default
            };
            if old != *value {
                warnings.push(format!("wind.{name} clamped to {value}"));
            }
        }
        self
    }
}
#[derive(Clone, Debug)]
pub struct Anchor {
    pub point: [f32; 2],
    pub axis: [f32; 2],
    pub length: f32,
    pub falloff: f32,
    pub pin_layer: Option<String>,
}
#[derive(Clone, Debug)]
pub enum Motion {
    Sway {
        amplitude: f32,
        frequency: f32,
        anchor: Anchor,
        seed: u32,
    },
    Spring {
        segments: usize,
        stiffness: f32,
        damping: f32,
        gravity: f32,
        wind_response: f32,
        anchor: Anchor,
    },
    Breathe {
        period: f32,
        amount: f32,
        center: [f32; 2],
        radius: f32,
    },
    Blink {
        variant: String,
        interval: [f32; 2],
        duration: f32,
        double_chance: f32,
    },
    Parallax {
        strength: f32,
        smoothing: f32,
        idle_drift: f32,
    },
    Flow {
        direction_deg: f32,
        speed: f32,
        scale: f32,
        distortion: f32,
    },
    Particles {
        kind: u32,
        count: u32,
        size: [f32; 2],
        speed: [f32; 2],
        wind_response: f32,
        layer_area: bool,
    },
    Light {
        mode: u32,
        color: [f32; 3],
        intensity: f32,
        period: f32,
    },
    Unknown,
}
struct Reader<'a> {
    map: &'a Map<String, Value>,
    warnings: &'a mut Vec<String>,
}
impl Reader<'_> {
    fn integer(&mut self, name: &str, default: f32, lo: f32, hi: f32) -> Result<u32> {
        let n = self.number(name, default, lo, hi)?;
        if n.fract() != 0. {
            self.warnings
                .push(format!("{name} rounded down to {}", n.floor()));
        }
        Ok(n as u32)
    }
    fn number(&mut self, name: &str, default: f32, lo: f32, hi: f32) -> Result<f32> {
        let Some(v) = self.map.get(name) else {
            return Ok(default);
        };
        let n = v
            .as_f64()
            .with_context(|| format!("{name} must be a number"))? as f32;
        let bounded = if n.is_finite() {
            n.clamp(lo, hi)
        } else {
            default
        };
        if n != bounded {
            self.warnings.push(format!("{name} clamped to {bounded}"));
        }
        Ok(bounded)
    }
    fn text<'a>(&'a self, name: &str, default: &'a str) -> Result<&'a str> {
        self.map.get(name).map_or(Ok(default), |v| {
            v.as_str()
                .with_context(|| format!("{name} must be a string"))
        })
    }
    fn pair(&mut self, name: &str, default: [f32; 2], lo: f32, hi: f32) -> Result<[f32; 2]> {
        let Some(v) = self.map.get(name) else {
            return Ok(default);
        };
        let a = v.as_array().context("expected a two-number array")?;
        ensure!(a.len() == 2, "{name} needs two numbers");
        let mut out = [0.; 2];
        for i in 0..2 {
            let n = a[i].as_f64().context("expected number")? as f32;
            out[i] = if n.is_finite() {
                n.clamp(lo, hi)
            } else {
                default[i]
            };
            if n != out[i] {
                self.warnings
                    .push(format!("{name}[{i}] clamped to {}", out[i]));
            }
        }
        if out[0] > out[1] {
            out.swap(0, 1);
            self.warnings.push(format!("{name} endpoints sorted"));
        }
        Ok(out)
    }
    fn point(&mut self, name: &str, default: [f32; 2]) -> Result<[f32; 2]> {
        let Some(v) = self.map.get(name) else {
            return Ok(default);
        };
        let map = v
            .as_object()
            .with_context(|| format!("{name} must be {{x,y}}"))?;
        let mut reader = Reader {
            map,
            warnings: self.warnings,
        };
        Ok([
            reader.number("x", default[0], 0., 1.)?,
            reader.number("y", default[1], 0., 1.)?,
        ])
    }
    fn anchor(&mut self, rect: [f32; 4], canvas: [f32; 2]) -> Result<Anchor> {
        let [x, y, w, h] = rect;
        let side = match self.map.get("anchor") {
            None => "top",
            Some(Value::String(s)) => s,
            Some(Value::Object(_)) => {
                let p = self.point("anchor", [0.5, 0.5])?;
                let p = [p[0] * canvas[0], p[1] * canvas[1]];
                let distances = [
                    (p[1] - y).abs(),
                    (p[1] - y - h).abs(),
                    (p[0] - x).abs(),
                    (p[0] - x - w).abs(),
                ];
                ["top", "bottom", "left", "right"][distances
                    .iter()
                    .enumerate()
                    .min_by(|a, b| a.1.total_cmp(b.1))
                    .unwrap()
                    .0]
            }
            _ => bail!("anchor must be a side or {{x,y}}"),
        };
        let (point, mut axis) = match side {
            "top" => ([x + w * 0.5, y], [0., 1.]),
            "bottom" => ([x + w * 0.5, y + h], [0., -1.]),
            "left" => ([x, y + h * 0.5], [1., 0.]),
            "right" => ([x + w, y + h * 0.5], [-1., 0.]),
            _ => bail!("invalid anchor side"),
        };
        if let Some(v) = self.map.get("direction") {
            let o = v.as_object().context("direction must be {x,y}")?;
            axis = [
                o.get("x")
                    .and_then(Value::as_f64)
                    .context("direction.x required")? as f32,
                o.get("y")
                    .and_then(Value::as_f64)
                    .context("direction.y required")? as f32,
            ];
            let norm = axis[0].hypot(axis[1]);
            ensure!(
                norm.is_finite() && norm > 0.0001,
                "direction must be nonzero and finite"
            );
            axis = [axis[0] / norm, axis[1] / norm];
        }
        let length = [[x, y], [x + w, y], [x, y + h], [x + w, y + h]]
            .iter()
            .map(|p| (p[0] - point[0]) * axis[0] + (p[1] - point[1]) * axis[1])
            .fold(1_f32, f32::max);
        let pin_layer = self
            .map
            .get("pin_layer")
            .filter(|v| !v.is_null())
            .map(|v| {
                v.as_str()
                    .context("pin_layer must be a layer id")
                    .map(str::to_owned)
            })
            .transpose()?;
        Ok(Anchor {
            point,
            axis,
            length,
            falloff: self.number("falloff", 1.6, 0.1, 8.)?,
            pin_layer,
        })
    }
}
/// rect and center/anchor coordinates use canvas pixels and normalized canvas
/// coordinates respectively. Bad shapes are errors; numeric ranges warn/clamp.
pub fn parse(
    kind: &str,
    params: &Map<String, Value>,
    rect: [f32; 4],
    canvas: [f32; 2],
    warnings: &mut Vec<String>,
) -> Result<Motion> {
    let mut r = Reader {
        map: params,
        warnings,
    };
    Ok(match kind {
        "sway" => Motion::Sway {
            amplitude: r.number("amplitude", 0.02, 0., 0.25)?,
            frequency: r.number("frequency", 0.35, 0., 10.)?,
            anchor: r.anchor(rect, canvas)?,
            seed: r.integer("seed", 0., 0., 16777215.)?,
        },
        "spring_chain" => Motion::Spring {
            segments: r.integer("segments", 8., 2., 64.)? as usize,
            stiffness: r.number("stiffness", 0.6, 0., 1.)?,
            damping: r.number("damping", 0.15, 0., 1.)?,
            gravity: r.number("gravity", 0., -10., 10.)?,
            wind_response: r.number("wind_response", 1., 0., 10.)?,
            anchor: r.anchor(rect, canvas)?,
        },
        "breathe" => Motion::Breathe {
            period: r.number("period", 4.2, 0.2, 3600.)?,
            amount: r.number("amount", 0.006, 0., 0.25)?,
            center: {
                let p = r.point(
                    "center",
                    [
                        (rect[0] + rect[2] * 0.5) / canvas[0],
                        (rect[1] + rect[3] * 0.5) / canvas[1],
                    ],
                )?;
                [p[0] * canvas[0], p[1] * canvas[1]]
            },
            radius: r.number("radius", 0.25, 0.001, 2.)?,
        },
        "blink" => Motion::Blink {
            variant: {
                let s = r.text("variant", "")?;
                ensure!(!s.is_empty(), "blink.variant is required");
                s.into()
            },
            interval: r.pair("interval", [2.5, 6.], 0.5, 3600.)?,
            duration: r.number("duration", 0.12, 0.02, 0.5)?,
            double_chance: r.number("double_chance", 0.2, 0., 1.)?,
        },
        "parallax" => Motion::Parallax {
            strength: r.number("strength", 0.015, 0., 0.25)?,
            smoothing: r.number("smoothing", 0.12, 0., 5.)?,
            idle_drift: r.number("idle_drift", 0.003, 0., 0.1)?,
        },
        "flow" => {
            ensure!(
                r.text("mask", "alpha")? == "alpha",
                "flow.mask must be alpha"
            );
            Motion::Flow {
                direction_deg: r.number("direction_deg", 0., -360., 360.)?,
                speed: r.number("speed", 0.02, -1., 1.)?,
                scale: r.number("scale", 3., 0.1, 100.)?,
                distortion: r.number("distortion", 0.004, 0., 0.1)?,
            }
        }
        "particles" => Motion::Particles {
            kind: match r.text("kind", "petals")? {
                "petals" => 0,
                "snow" => 1,
                "rain" => 2,
                "dust" => 3,
                _ => bail!("invalid particle kind"),
            },
            count: r.integer("count", 60., 0., 2000.)?,
            size: r.pair("size", [4., 12.], 0.25, 256.)?,
            speed: r.pair("speed", [20., 60.], 0., 2000.)?,
            wind_response: r.number("wind_response", 1., 0., 10.)?,
            layer_area: match r.text("area", "canvas")? {
                "canvas" => false,
                "layer" => true,
                _ => bail!("particle area must be canvas or layer"),
            },
        },
        "light" => Motion::Light {
            mode: match r.text("mode", "pulse")? {
                "pulse" => 0,
                "shimmer" => 1,
                "daynight" => 2,
                _ => bail!("invalid light mode"),
            },
            color: {
                let s = r.text("color", "#ffffff")?;
                ensure!(
                    s.len() == 7
                        && s.starts_with('#')
                        && s[1..].bytes().all(|b| b.is_ascii_hexdigit()),
                    "light.color must be #rrggbb"
                );
                let n = u32::from_str_radix(&s[1..], 16)?;
                [
                    ((n >> 16) & 255) as f32 / 255.,
                    ((n >> 8) & 255) as f32 / 255.,
                    (n & 255) as f32 / 255.,
                ]
            },
            intensity: r.number("intensity", 0.15, 0., 4.)?,
            period: r.number("period", 5., 0.1, 86400.)?,
        },
        _ => Motion::Unknown,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_numeric_range_warns_and_clamps() {
        let cases = [
            ("sway", "amplitude", 0.25),
            ("sway", "frequency", 10.),
            ("sway", "falloff", 8.),
            ("sway", "seed", 16777215.),
            ("spring_chain", "segments", 64.),
            ("spring_chain", "stiffness", 1.),
            ("spring_chain", "damping", 1.),
            ("spring_chain", "gravity", 10.),
            ("spring_chain", "wind_response", 10.),
            ("breathe", "period", 3600.),
            ("breathe", "amount", 0.25),
            ("breathe", "radius", 2.),
            ("blink", "duration", 0.5),
            ("blink", "double_chance", 1.),
            ("parallax", "strength", 0.25),
            ("parallax", "smoothing", 5.),
            ("parallax", "idle_drift", 0.1),
            ("flow", "direction_deg", 360.),
            ("flow", "speed", 1.),
            ("flow", "scale", 100.),
            ("flow", "distortion", 0.1),
            ("particles", "count", 2000.),
            ("particles", "wind_response", 10.),
            ("light", "intensity", 4.),
            ("light", "period", 86400.),
        ];
        for (kind, name, upper) in cases {
            let mut p = Map::new();
            p.insert("variant".into(), Value::String("closed".into()));
            p.insert(name.into(), Value::from(1e30));
            let mut w = vec![];
            parse(kind, &p, [0., 0., 100., 100.], [100.; 2], &mut w).unwrap();
            assert!(
                w.iter()
                    .any(|v| v.starts_with(&format!("{name} clamped to {upper}"))),
                "{kind}.{name}: {w:?}"
            );
            p.insert(name.into(), Value::from(-1e30));
            w.clear();
            parse(kind, &p, [0., 0., 100., 100.], [100.; 2], &mut w).unwrap();
            assert_eq!(w.len(), 1);
        }
        let mut w = vec![];
        let wind = Wind {
            direction_deg: f32::NAN,
            strength: -1.,
            gustiness: 3.,
            speed: 100.,
        }
        .validated(&mut w);
        assert_eq!(w.len(), 4);
        assert_eq!(
            [
                wind.direction_deg,
                wind.strength,
                wind.gustiness,
                wind.speed
            ],
            [180., 0., 1., 10.]
        );
        let p = serde_json::from_value(serde_json::json!({"segments":8.7})).unwrap();
        w.clear();
        parse("spring_chain", &p, [0., 0., 100., 100.], [100.; 2], &mut w).unwrap();
        assert!(w[0].contains("rounded down"));
    }
    #[test]
    fn defaults_ranges_and_invalid_shapes() {
        let mut w = vec![];
        let p = serde_json::from_value(serde_json::json!({"count":9999,"size":[12,-5]})).unwrap();
        let Motion::Particles { count, size, .. } =
            parse("particles", &p, [0., 0., 32., 32.], [100., 100.], &mut w).unwrap()
        else {
            panic!()
        };
        assert_eq!(count, 2000);
        assert_eq!(size, [0.25, 12.]);
        assert_eq!(w.len(), 3);
        assert!(parse("blink", &Map::new(), [0.; 4], [100.; 2], &mut w).is_err());
        let p = serde_json::from_value(serde_json::json!({"amount":"bad"})).unwrap();
        assert!(parse("breathe", &p, [0.; 4], [100.; 2], &mut w).is_err());
        for k in [
            "sway",
            "spring_chain",
            "breathe",
            "parallax",
            "flow",
            "particles",
            "light",
        ] {
            assert!(parse(k, &Map::new(), [0., 0., 100., 100.], [100.; 2], &mut w).is_ok());
        }
    }
}
