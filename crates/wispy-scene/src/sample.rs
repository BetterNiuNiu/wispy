use super::*;
use serde_json::json;
fn behavior(kind: &str, params: serde_json::Value) -> Behavior {
    Behavior {
        kind: kind.into(),
        params: serde_json::from_value(params).unwrap(),
    }
}
/// Public, image-file-independent demo: an evening meadow and a sleepy lantern.
pub fn sample(out: &Path) -> Result<()> {
    ensure!(!out.exists(), "sample destination already exists");
    fs::create_dir_all(out.join("layers"))?;
    let canvas = Size {
        width: 960,
        height: 540,
    };
    let mut layers = Vec::new();
    let specs = [
        (
            "layer-0",
            Rect {
                x: 0,
                y: 0,
                w: 960,
                h: 540,
            },
        ),
        (
            "clouds",
            Rect {
                x: 40,
                y: 35,
                w: 880,
                h: 200,
            },
        ),
        (
            "hills",
            Rect {
                x: 0,
                y: 190,
                w: 960,
                h: 350,
            },
        ),
        (
            "meadow",
            Rect {
                x: 0,
                y: 310,
                w: 960,
                h: 230,
            },
        ),
        (
            "lantern",
            Rect {
                x: 390,
                y: 258,
                w: 180,
                h: 204,
            },
        ),
        (
            "eyes",
            Rect {
                x: 390,
                y: 258,
                w: 180,
                h: 204,
            },
        ),
        (
            "eyes-closed",
            Rect {
                x: 390,
                y: 258,
                w: 180,
                h: 204,
            },
        ),
        (
            "ribbon",
            Rect {
                x: 542,
                y: 305,
                w: 150,
                h: 180,
            },
        ),
        (
            "grass",
            Rect {
                x: 0,
                y: 434,
                w: 960,
                h: 106,
            },
        ),
        (
            "glow",
            Rect {
                x: 320,
                y: 205,
                w: 320,
                h: 320,
            },
        ),
    ];
    for (i, (id, rect)) in specs.into_iter().enumerate() {
        let img = image::RgbaImage::from_fn(rect.w, rect.h, |px, py| {
            let x = px as f32;
            let y = py as f32;
            let rgba = match i {
                0 => {
                    let t = y / 540.;
                    [
                        (31. + t * 155.) as u8,
                        (42. + t * 94.) as u8,
                        (82. + t * 49.) as u8,
                        255,
                    ]
                }
                1 => {
                    let a = (0..5)
                        .map(|k| {
                            let cx = 70. + k as f32 * 180.;
                            let cy = 45. + (k as f32 * 2.).sin() * 30.;
                            (1. - ((x - cx) / 110.).powi(2) - ((y - cy) / 25.).powi(2))
                                .clamp(0., 1.)
                        })
                        .fold(0_f32, f32::max);
                    [239, 178, 158, (a * a * 130.) as u8]
                }
                2 => {
                    let edge = 75. + (x / 220.).sin() * 50. + (x / 390.).cos() * 30.;
                    [65, 88, 105, if y > edge { 255 } else { 0 }]
                }
                3 => {
                    let edge = 32. + (x / 160.).sin() * 22.;
                    [41, 73, 79, if y > edge { 255 } else { 0 }]
                }
                4 => {
                    let d = ((x - 90.) / 72.).powi(2) + ((y - 108.) / 88.).powi(2);
                    let a = ((1. - d) * 22.).clamp(0., 1.);
                    let t = y / 204.;
                    [
                        (248. - t * 27.) as u8,
                        (188. - t * 34.) as u8,
                        (111. - t * 30.) as u8,
                        (a * 255.) as u8,
                    ]
                }
                5 | 6 => {
                    let eye = (x - 60.).abs().min((x - 120.).abs());
                    let a = if i == 5 {
                        ((1. - (eye / 5.).powi(2) - ((y - 94.) / 8.).powi(2)) * 6.).clamp(0., 1.)
                    } else {
                        ((1. - (eye / 11.).powi(2) - ((y - 97. + eye * 0.16) / 2.).powi(2)) * 6.)
                            .clamp(0., 1.)
                    };
                    [60, 51, 59, (a * 255.) as u8]
                }
                7 => {
                    let cx = 28. + y * 0.42 + (y / 24.).sin() * 9.;
                    let a = ((14. - (x - cx).abs()) * 0.7).clamp(0., 1.);
                    [221, 111, 137, (a * 255.) as u8]
                }
                8 => {
                    let k = (x / 18.).floor();
                    let tip = 15. + (k * 2.73).sin() * 12.;
                    let center = k * 18. + 9. + (106. - y) * 0.08;
                    let half = (y - tip).max(0.) * 0.065;
                    [
                        67,
                        113,
                        100,
                        if y > tip && (x - center).abs() < half {
                            255
                        } else {
                            0
                        },
                    ]
                }
                _ => {
                    let d = ((x - 160.) / 155.).powi(2) + ((y - 160.) / 155.).powi(2);
                    [255, 190, 105, ((1. - d).clamp(0., 1.).powi(3) * 32.) as u8]
                }
            };
            image::Rgba(rgba)
        });
        let file = format!("layers/{id}.png");
        img.save(out.join(&file))?;
        let mut behaviors = vec![behavior("parallax", json!({}))];
        match i {
            1 => {
                behaviors.push(behavior(
                    "flow",
                    json!({"direction_deg":12,"speed":0.02,"distortion":0.006}),
                ));
            }
            4 => behaviors.push(behavior(
                "breathe",
                json!({"amount":0.012,"center":{"x":0.5,"y":0.68}}),
            )),
            5 => {
                behaviors.push(behavior(
                    "breathe",
                    json!({"amount":0.012,"center":{"x":0.5,"y":0.68}}),
                ));
                behaviors.push(behavior("blink", json!({"variant":"eyes-closed"})));
            }
            7 => behaviors.push(behavior(
                "spring_chain",
                json!({"stiffness":0.4,"wind_response":1.8}),
            )),
            8 => {
                behaviors.push(behavior(
                    "sway",
                    json!({"anchor":"bottom","amplitude":0.012,"frequency":0.45}),
                ));
                behaviors.push(behavior(
                    "particles",
                    json!({"kind":"petals","count":60,"size":[4,10],"speed":[20,42]}),
                ));
            }
            9 => behaviors.push(behavior(
                "light",
                json!({"mode":"shimmer","color":"#ffc58b","intensity":0.3}),
            )),
            _ => {}
        }
        layers.push(Layer {
            id: id.into(),
            file,
            rect,
            depth: if i == 0 {
                0.
            } else if (4..=7).contains(&i) {
                0.5
            } else {
                i as f32 / 12.
            },
            opacity: 1.,
            blend: Blend::Normal,
            behaviors,
        });
    }
    let manifest = Manifest {
        compliance: None,
        fits_log: Vec::new(),
        format: 1,
        id: "sample".into(),
        name: "Wispy Evening Meadow".into(),
        author: "Wispy contributors".into(),
        version: "1.0.0".into(),
        engine_min: "0.1.0".into(),
        source: Source {
            kind: SourceKind::UserOwned,
            note: "Procedural animation demo".into(),
        },
        redrawn: false,
        preview: None,
    };
    fs::write(
        out.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    fs::write(
        out.join("scene.json"),
        serde_json::to_vec_pretty(&Scene {
            format: 1,
            canvas,
            focus: Focus::default(),
            background: black(),
            wind: wispy_anim::Wind::default(),
            layers,
        })?,
    )?;
    Ok(())
}
