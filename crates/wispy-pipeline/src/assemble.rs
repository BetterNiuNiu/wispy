use crate::{load_png, validate_layers, write_json, Plan};
use anyhow::{ensure, Result};
use image::{Rgba, RgbaImage};
use serde::Serialize;
use serde_json::json;
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::Path,
};
use wispy_scene::{Behavior, Blend, Focus, Layer, Manifest, Rect, Scene, Size};

#[derive(Debug, Serialize)]
pub struct LayerReport {
    pub id: String,
    /// Alpha mass divided by canvas area; 1 means fully opaque.
    pub coverage: f64,
    pub covered_pixels: usize,
    pub dropped: bool,
}
#[derive(Debug, Serialize)]
pub struct AssembleReport {
    pub layers: Vec<LayerReport>,
    pub recomposite_mean_abs_diff: f64,
    pub overlap_pixels: usize,
    pub max_overlap: u8,
    pub mean_overlap: f64,
    pub warnings: Vec<String>,
}
fn bbox(img: &RgbaImage) -> Option<Rect> {
    let (w, h) = img.dimensions();
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if p[3] > 0 {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
        }
    }
    (x0 < x1).then(|| {
        let x = x0.saturating_sub(4);
        let y = y0.saturating_sub(4);
        Rect {
            x: x as i32,
            y: y as i32,
            w: (x1 + 4).min(w) - x,
            h: (y1 + 4).min(h) - y,
        }
    })
}
fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect {
        x,
        y,
        w: ((a.x + a.w as i32).max(b.x + b.w as i32) - x) as u32,
        h: ((a.y + a.h as i32).max(b.y + b.h as i32) - y) as u32,
    }
}
/// Nearest fully opaque colour by Manhattan distance, with a best-alpha seed fallback.
fn opaque(img: &mut RgbaImage) {
    let (w, h) = img.dimensions();
    let mut queue = VecDeque::new();
    let mut seen = vec![false; w as usize * h as usize];
    for (i, p) in img.pixels().enumerate() {
        if p[3] == 255 {
            seen[i] = true;
            queue.push_back(i);
        }
    }
    if queue.is_empty() {
        let best = img
            .pixels()
            .enumerate()
            .max_by_key(|(_, p)| p[3])
            .map(|(i, _)| i)
            .unwrap();
        seen[best] = true;
        queue.push_back(best);
    }
    while let Some(i) = queue.pop_front() {
        let x = i % w as usize;
        let y = i / w as usize;
        let colour = img.get_pixel(x as u32, y as u32).0;
        for (nx, ny) in [
            (x.wrapping_sub(1), y),
            (x + 1, y),
            (x, y.wrapping_sub(1)),
            (x, y + 1),
        ] {
            if nx >= w as usize || ny >= h as usize {
                continue;
            }
            let next = ny * w as usize + nx;
            if !seen[next] {
                seen[next] = true;
                img.put_pixel(
                    nx as u32,
                    ny as u32,
                    Rgba([colour[0], colour[1], colour[2], 255]),
                );
                queue.push_back(next);
            }
        }
    }
    for p in img.pixels_mut() {
        p[3] = 255;
    }
}
fn behavior(kind: &str, params: serde_json::Value) -> Behavior {
    Behavior {
        kind: kind.into(),
        params: params.as_object().unwrap().clone(),
    }
}
fn suggestions(id: &str, hint: &str, variant: Option<&str>) -> Vec<Behavior> {
    let text = format!("{id} {hint}").to_ascii_lowercase();
    let contains = |words: &[&str]| words.iter().any(|w| text.contains(w));
    let mut out = vec![behavior(
        "parallax",
        json!({"strength":0.008,"idle_drift":0.001}),
    )];
    if contains(&["eye", "blink"]) {
        if let Some(variant) = variant {
            out.push(behavior("blink", json!({"variant":variant})));
        }
    } else if contains(&["grass", "plant", "tree"]) {
        out.push(behavior(
            "sway",
            json!({"anchor":"bottom","amplitude":0.01,"frequency":0.3}),
        ));
    } else if contains(&["flow", "water", "cloud", "fog"]) {
        out.push(behavior(
            "flow",
            json!({"speed":0.01,"distortion":0.002,"mask":"alpha"}),
        ));
    } else if contains(&["sky", "shimmer"]) {
        out.push(behavior(
            "light",
            json!({"mode":"shimmer","intensity":0.,"period":8.}),
        ));
    } else if contains(&["breathe", "chest", "body"]) {
        out.push(behavior("breathe", json!({"amount":0.003,"period":4.2})));
    } else if contains(&["spring_chain", "hair", "cloth", "skirt", "ribbon", "tail"])
        && hint != "sway"
    {
        out.push(behavior(
            "spring_chain",
            json!({"anchor":"top","segments":8,"stiffness":0.6,"damping":0.2,"wind_response":0.5}),
        ));
    } else if hint == "sway" {
        out.push(behavior(
            "sway",
            json!({"anchor":"top","amplitude":0.01,"frequency":0.3}),
        ));
    }
    out
}
pub fn slug(stem: &str) -> String {
    let mut s = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>();
    s = s.trim_matches('-').chars().take(80).collect();
    if !wispy_scene::valid_id(&s) {
        s = "wallpaper".into();
    }
    s
}
/// Writes a new package without a preview. The CLI completes it via the shared preview renderer.
pub fn assemble(plan_path: &Path, layers_dir: &Path, out: &Path) -> Result<AssembleReport> {
    ensure!(!out.exists(), "assemble destination already exists");
    let (plan, source_path) = Plan::open(plan_path)?;
    let order = validate_layers(&plan, &source_path, layers_dir)?;
    let source = load_png(&source_path, false)?;
    let (w, h) = source.dimensions();
    let n = w as usize * h as usize;
    let mut report = AssembleReport {
        layers: vec![],
        recomposite_mean_abs_diff: 0.,
        overlap_pixels: 0,
        max_overlap: 0,
        mean_overlap: 0.,
        warnings: vec![],
    };
    let mut rects = HashMap::new();
    for id in &order {
        let img = load_png(&layers_dir.join(format!("{id}.png")), true)?;
        let coverage = img.pixels().map(|p| p[3] as f64 / 255.).sum::<f64>() / n as f64;
        let dropped = id != &plan.background.id && coverage < 0.0005;
        report.layers.push(LayerReport {
            id: id.clone(),
            coverage,
            covered_pixels: img.pixels().filter(|p| p[3] > 0).count(),
            dropped,
        });
        if dropped {
            report.warnings.push(format!(
                "{id}: dropped near-empty layer (<0.05% alpha coverage)"
            ));
        } else if let Some(r) = bbox(&img) {
            rects.insert(id.clone(), r);
        }
    }
    // Conventional open/closed IDs are explicit variants, never inferred from one eye image.
    let mut pairs = HashMap::new();
    for id in &order {
        if id.contains("open") && id.contains("eye") {
            let closed = id.replace("open", "closed");
            if let (Some(a), Some(b)) = (rects.get(id), rects.get(&closed)) {
                let r = union(*a, *b);
                rects.insert(id.clone(), r);
                rects.insert(closed.clone(), r);
                pairs.insert(id.clone(), closed);
            }
        }
    }
    let variants: Vec<_> = pairs.values().cloned().collect();
    let mut composite = RgbaImage::new(w, h);
    let mut alpha_union = vec![0f64; n];
    let mut overlaps = vec![0u8; n];
    let mut layers = vec![];
    fs::create_dir_all(out.join("layers"))?;
    for id in &order {
        if report.layers.iter().any(|r| &r.id == id && r.dropped) {
            continue;
        }
        let mut img = load_png(&layers_dir.join(format!("{id}.png")), true)?;
        let bg = id == &plan.background.id;
        if bg && img.pixels().any(|p| p[3] < 255) {
            report.warnings.push(format!(
                "{id}: background alpha filled with nearest opaque colour"
            ));
            opaque(&mut img);
        }
        if !variants.contains(id) {
            for (i, (dst, p)) in composite.pixels_mut().zip(img.pixels()).enumerate() {
                let a = p[3] as f64 / 255.;
                for c in 0..3 {
                    dst[c] = (p[c] as f64 * a + dst[c] as f64 * (1. - a)).round() as u8;
                }
                dst[3] = 255;
                if !bg {
                    alpha_union[i] = 1. - (1. - alpha_union[i]) * (1. - a);
                    if p[3] > 0 {
                        overlaps[i] += 1;
                    }
                }
            }
        }
        let rect = if bg {
            Rect { x: 0, y: 0, w, h }
        } else {
            rects[id]
        };
        let cropped = image::imageops::crop_imm(&img, rect.x as u32, rect.y as u32, rect.w, rect.h)
            .to_image();
        let file = format!("layers/{id}.png");
        cropped.save(out.join(&file))?;
        let hint = plan
            .parts
            .iter()
            .find(|p| &p.id == id)
            .map_or("", |p| p.motion_hint.as_str());
        layers.push(Layer {
            id: id.clone(),
            file,
            rect,
            depth: 0.,
            opacity: 1.,
            blend: Blend::Normal,
            behaviors: suggestions(id, hint, pairs.get(id).map(String::as_str)),
        });
    }
    let count = layers.len().saturating_sub(1).max(1) as f32;
    for (i, l) in layers.iter_mut().enumerate() {
        l.depth = i as f32 / count;
    }
    let mass = alpha_union.iter().sum::<f64>();
    let focus = if mass > 0. {
        Focus {
            x: alpha_union
                .iter()
                .enumerate()
                .map(|(i, a)| ((i % w as usize) as f64 + 0.5) * a)
                .sum::<f64>()
                / mass
                / w as f64,
            y: alpha_union
                .iter()
                .enumerate()
                .map(|(i, a)| ((i / w as usize) as f64 + 0.5) * a)
                .sum::<f64>()
                / mass
                / h as f64,
        }
    } else {
        Focus::default()
    };
    report.recomposite_mean_abs_diff = source
        .pixels()
        .zip(composite.pixels())
        .map(|(a, b)| (0..3).map(|c| a[c].abs_diff(b[c]) as f64).sum::<f64>())
        .sum::<f64>()
        / (n * 3) as f64
        / 255.;
    if report.recomposite_mean_abs_diff > 6. / 255. {
        report.warnings.push("recomposite mean absolute difference exceeds 6/255; inspect registration and missing pixels".into());
    }
    report.overlap_pixels = overlaps.iter().filter(|n| **n > 1).count();
    report.max_overlap = *overlaps.iter().max().unwrap_or(&0);
    report.mean_overlap = overlaps.iter().map(|n| *n as f64).sum::<f64>() / n as f64;
    let scene = Scene {
        format: 1,
        canvas: Size {
            width: w,
            height: h,
        },
        focus,
        background: "#000000".into(),
        wind: Default::default(),
        layers,
    };
    wispy_scene::validate_scene(&scene)?;
    let stem = source_path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let manifest = Manifest {
        format: 1,
        id: slug(&stem),
        name: stem.into(),
        author: String::new(),
        version: "1.0.0".into(),
        engine_min: "0.1.0".into(),
        source: plan.source_info,
        redrawn: false,
        preview: None,
        compliance: None,
        fits_log: vec![],
    };
    write_json(&out.join("manifest.json"), &manifest)?;
    write_json(&out.join("scene.json"), &scene)?;
    write_json(&out.join("assemble-report.json"), &report)?;
    Ok(report)
}
