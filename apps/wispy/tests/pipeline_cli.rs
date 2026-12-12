use image::{Rgba, RgbaImage};
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_wispy"))
        .args(args)
        .output()
        .unwrap()
}
fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}
fn success(args: &[&str]) {
    let out = run(args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
#[test]
fn offline_cli_assemble_gate_comply_and_fit() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let layers = root.join("layers");
    fs::create_dir(&layers).unwrap();
    let bg = RgbaImage::from_pixel(64, 48, Rgba([30, 60, 90, 255]));
    let mut body = RgbaImage::new(64, 48);
    for y in 12..40 {
        for x in 20..44 {
            body.put_pixel(x, y, Rgba([180, 100, 60, 255]));
        }
    }
    let mut source = bg.clone();
    image::imageops::overlay(&mut source, &body, 0, 0);
    source.save(root.join("input.png")).unwrap();
    bg.save(layers.join("bg.png")).unwrap();
    body.save(layers.join("body.png")).unwrap();
    let plan = root.join("plan.json");
    wispy_pipeline::write_json(&plan,&json!({"format":1,"source":"input.png","request":"gentle breathing","source_info":{"kind":"ai-generated","note":"procedural"},"background":{"id":"bg","prompt":"clean plate"},"parts":[{"id":"body","prompt":"isolated body","motion_hint":"breathe"}]})).unwrap();
    wispy_pipeline::write_json(&layers.join("order.json"), &json!(["bg", "body"])).unwrap();
    success(&[
        "layer",
        "--backend",
        "manual",
        "--plan",
        path(&plan),
        "--out",
        path(&layers),
    ]);
    let pkg = root.join("package");
    success(&["assemble", path(&plan), path(&layers), "-o", path(&pkg)]);
    let preview = image::open(pkg.join("preview.webp")).unwrap();
    assert!(preview.width() <= 640);
    success(&["validate", path(&pkg)]);
    let manifest_path = pkg.join("manifest.json");
    let base: Value = wispy_pipeline::read_json(&manifest_path).unwrap();
    let good = json!({"checked_by":"user","checked_at":"2026-12-12T00:00:00Z","content_safe":true,"rights":"user-owned","no_watermark_or_signature_removed":true,"real_person":"none"});
    let mut cases = vec![Value::Null, json!({}), json!(true)];
    for key in good.as_object().unwrap().keys() {
        let mut bad = good.clone();
        bad.as_object_mut().unwrap().remove(key);
        cases.push(bad);
    }
    for (key, value) in [
        ("checked_by", json!("unknown")),
        ("checked_at", json!("bad")),
        ("content_safe", json!(false)),
        ("rights", json!("unknown")),
        ("no_watermark_or_signature_removed", json!(false)),
        ("real_person", json!("unconfirmed")),
    ] {
        let mut bad = good.clone();
        bad[key] = value;
        cases.push(bad);
    }
    for compliance in cases {
        let mut manifest = base.clone();
        manifest["compliance"] = compliance;
        wispy_pipeline::write_json(&manifest_path, &manifest).unwrap();
        let out = run(&[
            "fit",
            path(&pkg),
            "--screen",
            "128x48",
            "--mode",
            "redraw",
            "--backend",
            "manual",
            "--in",
            path(&root.join("absent")),
        ]);
        assert_eq!(
            out.status.code(),
            Some(3),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!pkg.join("fits").exists());
    }
    success(&["fit", path(&pkg), "--screen", "1920x1080", "--mode", "crop"]);
    success(&[
        "comply",
        path(&pkg),
        "--set",
        "checked_by=user",
        "checked_at=2026-12-12T00:00:00Z",
        "content_safe=true",
        "rights=user-owned",
        "no_watermark_or_signature_removed=true",
        "real_person=none",
    ]);
    let input = root.join("outpaint");
    fs::create_dir(&input).unwrap();
    RgbaImage::from_pixel(128, 48, Rgba([30, 60, 90, 255]))
        .save(input.join("bg.png"))
        .unwrap();
    success(&[
        "fit",
        path(&pkg),
        "--screen",
        "128x48",
        "--mode",
        "redraw",
        "--backend",
        "manual",
        "--in",
        path(&input),
    ]);
    let p = wispy_scene::Package::open(&pkg).unwrap();
    assert!(p.manifest.redrawn);
    let archive = root.join("offline.wisp");
    success(&["pack", path(&pkg), "-o", path(&archive)]);
    success(&["validate", path(&archive)]);
}
