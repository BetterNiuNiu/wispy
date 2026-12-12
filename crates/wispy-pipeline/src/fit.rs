use crate::{api, load_png, require_compliance, write_json};
use anyhow::{ensure, Context, Result};
use image::RgbaImage;
use serde_json::json;
use std::{fs, path::Path};
use wispy_scene::{cover_fit, Focus, Package, Scene, Size};

pub fn parse_screen(s: &str) -> Result<Size> {
    let (w, h) = s.split_once('x').context("expected WxH")?;
    let size = Size {
        width: w.parse()?,
        height: h.parse()?,
    };
    ensure!(
        (1..=8192).contains(&size.width) && (1..=8192).contains(&size.height),
        "screen dimensions must be 1..8192"
    );
    Ok(size)
}
/// One representative for each aspect, treating the same 1% tolerance as runtime selection.
pub fn distinct_aspects(screens: impl IntoIterator<Item = Size>) -> Vec<Size> {
    let mut out: Vec<Size> = vec![];
    for s in screens {
        if !out.iter().any(|v| {
            ((s.width as f64 / s.height as f64) / (v.width as f64 / v.height as f64) - 1.).abs()
                <= 0.01
        }) {
            out.push(s);
        }
    }
    out
}
pub fn background_layer(scene: &Scene) -> Result<&wispy_scene::Layer> {
    let l = scene
        .layers
        .first()
        .context("package has no background plate")?;
    ensure!(
        l.rect.x == 0
            && l.rect.y == 0
            && l.rect.w == scene.canvas.width
            && l.rect.h == scene.canvas.height,
        "first layer must be a full-canvas background plate"
    );
    Ok(l)
}
/// Extend in source pixels, keeping every foreground texture and size unchanged.
/// A smaller monitor uses a larger logical canvas at its aspect, then runtime scales it.
pub fn redraw_layout(scene: &Scene, screen: Size) -> Result<(Size, [i32; 2])> {
    let scale = (scene.canvas.width as f64 / screen.width as f64)
        .max(scene.canvas.height as f64 / screen.height as f64)
        .max(1.);
    let canvas = Size {
        width: (screen.width as f64 * scale).ceil() as u32,
        height: (screen.height as f64 * scale).ceil() as u32,
    };
    ensure!(
        canvas.width <= 8192 && canvas.height <= 8192,
        "outpaint canvas exceeds 8192; choose crop"
    );
    let offset = [
        (canvas.width as f64 * 0.5 - scene.focus.x * scene.canvas.width as f64)
            .round()
            .clamp(0., (canvas.width - scene.canvas.width) as f64) as i32,
        (canvas.height as f64 * 0.5 - scene.focus.y * scene.canvas.height as f64)
            .round()
            .clamp(0., (canvas.height - scene.canvas.height) as f64) as i32,
    ];
    Ok((canvas, offset))
}
pub fn validate_redraw(
    original: &RgbaImage,
    redrawn: &RgbaImage,
    canvas: Size,
    offset: [i32; 2],
) -> Result<f64> {
    ensure!(
        redrawn.dimensions() == (canvas.width, canvas.height),
        "outpaint background must be {}x{}",
        canvas.width,
        canvas.height
    );
    ensure!(
        redrawn.pixels().all(|p| p[3] == 255),
        "outpaint background must be opaque"
    );
    ensure!(
        offset[0] >= 0
            && offset[1] >= 0
            && offset[0] as u32 + original.width() <= canvas.width
            && offset[1] as u32 + original.height() <= canvas.height,
        "original plate region is outside outpaint canvas"
    );
    let diff = original
        .enumerate_pixels()
        .map(|(x, y, p)| {
            let q = redrawn.get_pixel(x + offset[0] as u32, y + offset[1] as u32);
            (0..3).map(|c| p[c].abs_diff(q[c]) as f64).sum::<f64>()
        })
        .sum::<f64>()
        / (original.width() as f64 * original.height() as f64 * 3. * 255.);
    ensure!(
        diff < 8. / 255.,
        "outpaint changed original plate region (mean abs diff {:.3}/255, must be <8/255)",
        diff * 255.
    );
    Ok(diff)
}
fn shifted(scene: &Scene, canvas: Size, offset: [i32; 2]) -> Scene {
    let mut next = scene.clone();
    next.canvas = canvas;
    next.focus = Focus {
        x: ((scene.focus.x * scene.canvas.width as f64 + offset[0] as f64) / canvas.width as f64)
            .clamp(0., 1.),
        y: ((scene.focus.y * scene.canvas.height as f64 + offset[1] as f64) / canvas.height as f64)
            .clamp(0., 1.),
    };
    for l in &mut next.layers {
        l.rect.x += offset[0];
        l.rect.y += offset[1];
        for b in &mut l.behaviors {
            for key in ["anchor", "center"] {
                if let Some(p) = b.params.get_mut(key).and_then(|v| v.as_object_mut()) {
                    for (i, axis) in ["x", "y"].iter().enumerate() {
                        if let Some(v) = p.get(*axis).and_then(|v| v.as_f64()) {
                            let old = if i == 0 {
                                scene.canvas.width
                            } else {
                                scene.canvas.height
                            };
                            let new = if i == 0 { canvas.width } else { canvas.height };
                            p.insert(
                                (*axis).into(),
                                json!(((v * old as f64 + offset[i] as f64) / new as f64)
                                    .clamp(0., 1.)),
                            );
                        }
                    }
                }
            }
        }
    }
    next
}
pub fn fit_crop(pkg: &Path, screen: Size) -> Result<()> {
    ensure!(pkg.is_dir(), "fit requires an unpacked package directory");
    let package = Package::open(pkg)?;
    let s = &package.scene;
    let ratio = screen.width as f64 / screen.height as f64;
    let canvas = if s.canvas.width as f64 / s.canvas.height as f64 > ratio {
        Size {
            width: (s.canvas.height as f64 * ratio).round().max(1.) as u32,
            height: s.canvas.height,
        }
    } else {
        Size {
            width: s.canvas.width,
            height: (s.canvas.width as f64 / ratio).round().max(1.) as u32,
        }
    };
    let fit = cover_fit(s.canvas, canvas, s.focus)?;
    let mut next = shifted(
        s,
        canvas,
        [
            (fit.x / fit.scale).round() as i32,
            (fit.y / fit.scale).round() as i32,
        ],
    );
    // The crop is baked; a later cover must not shift the selected region again.
    next.focus = Focus::default();
    let dir = pkg.join(format!("fits/{}x{}", screen.width, screen.height));
    fs::create_dir_all(&dir)?;
    write_json(&dir.join("scene.json"), &next)
}
pub fn fit_redraw(
    pkg: &Path,
    screen: Size,
    backend: &str,
    input: Option<&Path>,
    model: &str,
) -> Result<()> {
    ensure!(pkg.is_dir(), "fit requires an unpacked package directory");
    let package = Package::open(pkg)?;
    require_compliance(&package.manifest)?; // Before any backend, network, or output mutation.
    let bg = background_layer(&package.scene)?;
    let original = wispy_scene::decode_layer(&package.root, bg)?;
    let (canvas, offset) = redraw_layout(&package.scene, screen)?;
    let redrawn = match backend {
        "manual" => load_png(
            &input
                .context("manual redraw requires --in dir")?
                .join("bg.png"),
            false,
        )?,
        "api" => {
            ensure!(input.is_none(), "--in is only for the manual backend");
            let body = api::outpaint_request(model, &original, canvas, offset)?;
            let response = api::call(&body)?;
            let images = api::images(&response)?;
            ensure!(
                images.len() == 1,
                "outpaint API must return exactly one PNG"
            );
            api::decode_png(&images[0], false)?
        }
        _ => anyhow::bail!("backend must be api or manual"),
    };
    let diff = validate_redraw(&original, &redrawn, canvas, offset)?;
    let mut next = shifted(&package.scene, canvas, offset);
    let relative = format!("fits/{}x{}", screen.width, screen.height);
    let dir = pkg.join(&relative);
    fs::create_dir_all(&dir)?;
    let file = format!("{relative}/bg.png");
    next.layers[0].file = file;
    next.layers[0].rect = wispy_scene::Rect {
        x: 0,
        y: 0,
        w: canvas.width,
        h: canvas.height,
    };
    let temp = tempfile::NamedTempFile::new_in(&dir)?;
    redrawn.save_with_format(temp.path(), image::ImageFormat::Png)?;
    temp.persist(dir.join("bg.png")).map_err(|e| e.error)?;
    write_json(&dir.join("scene.json"), &next)?;
    let mut manifest = package.manifest;
    manifest.redrawn = true;
    manifest.fits_log.push(json!({"screen":format!("{}x{}",screen.width,screen.height),"canvas":canvas,"mode":"redraw","backend":backend,"original_offset":offset,"preserved_region_mean_abs_diff":diff,"compliance":manifest.compliance}));
    write_json(&pkg.join("manifest.json"), &manifest)
}
