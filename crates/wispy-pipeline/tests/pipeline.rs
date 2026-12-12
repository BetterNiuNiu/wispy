use anyhow::Result;
use image::{Rgba, RgbaImage};
use serde_json::{json, Value};
use std::{fs, path::Path, time::Duration};
use wispy_pipeline::*;
use wispy_scene::{Focus, Package, Size};

fn fixture(root: &Path) -> Result<()> {
    fs::create_dir(root.join("layers"))?;
    let bg = RgbaImage::from_pixel(100, 100, Rgba([20, 40, 60, 255]));
    let mut part = RgbaImage::new(100, 100);
    for y in 30..50 {
        for x in 20..40 {
            part.put_pixel(x, y, Rgba([200, 100, 50, 255]));
        }
    }
    let mut tiny = RgbaImage::new(100, 100);
    tiny.put_pixel(90, 90, Rgba([1, 2, 3, 255]));
    let mut source = bg.clone();
    image::imageops::overlay(&mut source, &part, 0, 0);
    source.save(root.join("input.png"))?;
    bg.save(root.join("layers/bg.png"))?;
    part.save(root.join("layers/hair_back.png"))?;
    tiny.save(root.join("layers/dust.png"))?;
    write_json(
        &root.join("plan.json"),
        &json!({"format":1,"source":"input.png","request":"hair sways","source_info":{"kind":"ai-generated","note":"procedural fixture"},"background":{"id":"bg","prompt":"clean plate"},"parts":[{"id":"hair_back","prompt":"isolate hair","motion_hint":"spring_chain"},{"id":"dust","prompt":"isolate dust","motion_hint":""}]}),
    )?;
    write_json(
        &root.join("layers/order.json"),
        &json!(["bg", "hair_back", "dust"]),
    )
}
fn declarations() -> Value {
    json!({"checked_by":"agent","checked_at":"2026-12-12T01:02:03.456+08:00","content_safe":true,"rights":"ai-generated","no_watermark_or_signature_removed":true,"real_person":"none"})
}
#[test]
fn assemble_bbox_focus_drop_and_metrics() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(t.path())?;
    let out = t.path().join("pkg");
    let report = assemble(&t.path().join("plan.json"), &t.path().join("layers"), &out)?;
    let p = Package::open(&out)?;
    assert_eq!(p.scene.layers.len(), 2);
    let r = p.scene.layers[1].rect;
    assert_eq!((r.x, r.y, r.w, r.h), (16, 26, 28, 28));
    assert!((p.scene.focus.x - 0.3).abs() < 1e-12 && (p.scene.focus.y - 0.4).abs() < 1e-12);
    assert!(report.layers[2].dropped);
    assert_eq!(report.recomposite_mean_abs_diff, 0.);
    assert_eq!(report.overlap_pixels, 0);
    assert_eq!(report.max_overlap, 1);
    assert_eq!(p.scene.layers[0].depth, 0.);
    assert_eq!(p.scene.layers[1].depth, 1.);
    assert_eq!(p.scene.layers[1].behaviors[1].kind, "spring_chain");
    assert!(!p.manifest.redrawn);
    assert_eq!(p.manifest.id, "input");
    assert_eq!(
        wispy_scene::decode_layer(&out, &p.scene.layers[0])?.dimensions(),
        (100, 100)
    );
    Ok(())
}
#[test]
fn assemble_corner_padding_opaque_fill_overlap_and_diff_warning() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(t.path())?;
    let mut bg = load_png(&t.path().join("layers/bg.png"), true)?;
    bg.put_pixel(0, 0, Rgba([0, 0, 0, 0]));
    bg.save(t.path().join("layers/bg.png"))?;
    let corner = RgbaImage::from_fn(100, 100, |x, y| {
        if x < 25 && y < 40 {
            Rgba([255, 0, 0, 128])
        } else {
            Rgba([0, 0, 0, 0])
        }
    });
    corner.save(t.path().join("layers/dust.png"))?;
    RgbaImage::from_pixel(100, 100, Rgba([255, 255, 255, 255])).save(t.path().join("input.png"))?;
    let out = t.path().join("pkg");
    let r = assemble(&t.path().join("plan.json"), &t.path().join("layers"), &out)?;
    assert!(r.recomposite_mean_abs_diff > 6. / 255.);
    assert_eq!(r.overlap_pixels, 50);
    assert_eq!(r.max_overlap, 2);
    assert!(r.warnings.iter().any(|w| w.contains("background alpha")));
    assert!(r.warnings.iter().any(|w| w.contains("recomposite")));
    let p = Package::open(&out)?;
    let bg = wispy_scene::decode_layer(&out, &p.scene.layers[0])?;
    assert_eq!(bg.get_pixel(0, 0).0, [20, 40, 60, 255]);
    let c = p.scene.layers[2].rect;
    assert_eq!((c.x, c.y, c.w, c.h), (0, 0, 29, 44));
    // Union alpha counts the translucent overlap once, rather than adding both alphas.
    let a = 128. / 255.;
    let mass = 400. + 950. * a;
    let weighted_x = (400. * 30. + a * (1000. * 12.5 - 50. * 22.5)) / mass / 100.;
    assert!((p.scene.focus.x - weighted_x).abs() < 1e-10);
    Ok(())
}
#[test]
fn empty_parts_fall_back_to_center() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(t.path())?;
    RgbaImage::new(100, 100).save(t.path().join("layers/hair_back.png"))?;
    let out = t.path().join("pkg");
    assemble(&t.path().join("plan.json"), &t.path().join("layers"), &out)?;
    let p = Package::open(&out)?;
    assert_eq!(p.scene.focus.x, 0.5);
    assert_eq!(p.scene.focus.y, 0.5);
    assert_eq!(p.scene.layers.len(), 1);
    Ok(())
}
#[test]
fn plan_and_contract_refuse_invalid_inputs() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(t.path())?;
    let dir = t.path().join("layers");
    let (mut p, s) = Plan::open(&t.path().join("plan.json"))?;
    validate_layers(&p, &s, &dir)?;
    p.parts[0].id = "../bad".into();
    assert!(p.validate().is_err());
    p.parts[0].id = "bg".into();
    assert!(p.validate().is_err());
    p.parts[0].id = "hair_back".into();
    p.source = "../input.png".into();
    assert!(p.validate().is_err());
    p.source = "input.png".into();
    p.format = 2;
    assert!(p.validate().is_err());
    p.format = 1;
    for order in [
        json!(["bg", "hair_back"]),
        json!(["bg", "hair_back", "hair_back"]),
        json!(["hair_back", "bg", "dust"]),
        json!(["bg", "hair_back", "other"]),
    ] {
        write_json(&dir.join("order.json"), &order)?;
        assert!(validate_layers(&p, &s, &dir).is_err());
    }
    write_json(&dir.join("order.json"), &p.ids())?;
    RgbaImage::new(1, 1).save(dir.join("dust.png"))?;
    assert!(validate_layers(&p, &s, &dir).is_err());
    image::RgbImage::new(100, 100).save(dir.join("dust.png"))?;
    assert!(validate_layers(&p, &s, &dir).is_err());
    RgbaImage::new(100, 100).save(dir.join("dust.png"))?;
    RgbaImage::new(100, 100).save(dir.join("extra.png"))?;
    assert!(validate_layers(&p, &s, &dir).is_err());
    fs::remove_file(dir.join("extra.png"))?;
    fs::remove_file(dir.join("dust.png"))?;
    assert!(validate_layers(&p, &s, &dir).is_err());
    Ok(())
}
#[test]
fn explicit_eye_variants_share_union_crop() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(t.path())?;
    let path = t.path().join("plan.json");
    let mut p: Value = read_json(&path)?;
    p["parts"][0]["id"] = json!("eyes_open");
    p["parts"][0]["motion_hint"] = json!("blink");
    p["parts"][1]["id"] = json!("eyes_closed");
    write_json(&path, &p)?;
    fs::rename(
        t.path().join("layers/hair_back.png"),
        t.path().join("layers/eyes_open.png"),
    )?;
    let mut closed = RgbaImage::new(100, 100);
    for y in 40..42 {
        for x in 18..42 {
            closed.put_pixel(x, y, Rgba([1, 2, 3, 255]));
        }
    }
    closed.save(t.path().join("layers/eyes_closed.png"))?;
    fs::remove_file(t.path().join("layers/dust.png"))?;
    write_json(
        &t.path().join("layers/order.json"),
        &json!(["bg", "eyes_open", "eyes_closed"]),
    )?;
    let out = t.path().join("pkg");
    assemble(&path, &t.path().join("layers"), &out)?;
    let p = Package::open(&out)?;
    let a = p.scene.layers[1].rect;
    let b = p.scene.layers[2].rect;
    assert_eq!((a.x, a.y, a.w, a.h), (b.x, b.y, b.w, b.h));
    assert_eq!(p.scene.layers[1].behaviors[1].kind, "blink");
    Ok(())
}
#[test]
fn fit_selection_offsets_and_pack_roundtrip() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(t.path())?;
    let pkg = t.path().join("pkg");
    assemble(&t.path().join("plan.json"), &t.path().join("layers"), &pkg)?;
    let before = fs::read(pkg.join("layers/hair_back.png"))?;
    for s in [
        Size {
            width: 1920,
            height: 1080,
        },
        Size {
            width: 2560,
            height: 1080,
        },
        Size {
            width: 1080,
            height: 1920,
        },
    ] {
        fit_crop(&pkg, s)?;
    }
    let p = Package::open(&pkg)?;
    let landscape = p.scene_for_screen(Size {
        width: 3840,
        height: 2160,
    })?;
    assert!(landscape.layers[0].rect.y < 0);
    assert_eq!(landscape.canvas.width, 100);
    let portrait = p.scene_for_screen(Size {
        width: 1080,
        height: 1920,
    })?;
    assert!(portrait.layers[0].rect.x < 0);
    assert_eq!(
        p.scene_for_screen(Size {
            width: 1000,
            height: 1000
        })?
        .canvas
        .height,
        100
    );
    assert_eq!(fs::read(pkg.join("layers/hair_back.png"))?, before);
    let archive = t.path().join("test.wisp");
    wispy_scene::pack(&pkg, &archive)?;
    assert_eq!(
        Package::open(&archive)?
            .scene_for_screen(Size {
                width: 1920,
                height: 1080
            })?
            .canvas
            .height,
        56
    );
    let names = vec![
        "fits/1920x1080/scene.json".into(),
        "fits/2560x1080/scene.json".into(),
        "fits/0x0/scene.json".into(),
        "fits/16x9/bg.png".into(),
    ];
    assert!(wispy_scene::select_fit(
        &names,
        Size {
            width: 1901,
            height: 1080
        }
    )
    .is_some());
    assert!(wispy_scene::select_fit(
        &names,
        Size {
            width: 1900,
            height: 1080
        }
    )
    .is_none());
    assert_eq!(
        distinct_aspects([
            Size {
                width: 1920,
                height: 1080
            },
            Size {
                width: 3840,
                height: 2160
            },
            Size {
                width: 1080,
                height: 1920
            }
        ])
        .len(),
        2
    );
    Ok(())
}
#[test]
fn every_compliance_refusal_and_writer() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(t.path())?;
    let pkg = t.path().join("pkg");
    assemble(&t.path().join("plan.json"), &t.path().join("layers"), &pkg)?;
    let mut m = read_manifest(&pkg)?;
    assert!(require_compliance(&m)
        .unwrap_err()
        .is::<ComplianceRefusal>());
    let good = declarations();
    for key in good.as_object().unwrap().keys() {
        let mut c = good.clone();
        c.as_object_mut().unwrap().remove(key);
        m.compliance = Some(c);
        assert!(require_compliance(&m).is_err(), "missing {key}");
    }
    for (key, value) in [
        ("checked_by", json!("model")),
        ("checked_at", json!("2026-02-30T00:00:00Z")),
        ("content_safe", json!(false)),
        ("rights", json!("unknown")),
        ("no_watermark_or_signature_removed", json!(false)),
        ("real_person", json!("unconsented")),
        ("content_safe", json!("true")),
    ] {
        let mut c = good.clone();
        c[key] = value;
        m.compliance = Some(c);
        assert!(require_compliance(&m).is_err(), "invalid {key}");
    }
    m.compliance = Some(json!(true));
    assert!(require_compliance(&m).is_err());
    for s in [
        "2026-13-01T00:00:00Z",
        "2026-01-01T24:00:00Z",
        "2026-01-01T00:00:00+24:00",
        "2026-01-01T00:00:00.Z",
        "2026-01-01",
    ] {
        assert!(!rfc3339(s));
    }
    assert!(rfc3339("2024-02-29T23:59:59Z"));
    let settings = good
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| {
            format!(
                "{k}={}",
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            )
        })
        .collect::<Vec<_>>();
    comply(&pkg, &settings)?;
    require_compliance(&read_manifest(&pkg)?)?;
    let before = fs::read(pkg.join("manifest.json"))?;
    for s in [
        "bad=true",
        "content_safe=1",
        "checked_at=today",
        "missingequals",
    ] {
        assert!(comply(&pkg, &[s.into()]).is_err());
        assert_eq!(before, fs::read(pkg.join("manifest.json"))?);
    }
    comply(&pkg, &["content_safe=false".into()])?;
    assert!(require_compliance(&read_manifest(&pkg)?).is_err());
    Ok(())
}
#[test]
fn manual_redraw_preserves_foreground_and_refuses_bad_plate() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(t.path())?;
    let pkg = t.path().join("pkg");
    assemble(&t.path().join("plan.json"), &t.path().join("layers"), &pkg)?;
    let screen = Size {
        width: 200,
        height: 100,
    };
    assert!(fit_redraw(&pkg, screen, "api", None, "test")
        .unwrap_err()
        .is::<ComplianceRefusal>());
    assert!(!pkg.join("fits").exists());
    let mut m = read_manifest(&pkg)?;
    m.compliance = Some(declarations());
    write_json(&pkg.join("manifest.json"), &m)?;
    let p = Package::open(&pkg)?;
    let (canvas, offset) = redraw_layout(&p.scene, screen)?;
    assert_eq!(offset, [70, 0]);
    let original = wispy_scene::decode_layer(&pkg, &p.scene.layers[0])?;
    let input = t.path().join("manual");
    fs::create_dir(&input)?;
    let mut bg = RgbaImage::from_pixel(200, 100, Rgba([200, 100, 50, 255]));
    bg.save(input.join("bg.png"))?;
    assert!(fit_redraw(&pkg, screen, "manual", Some(&input), "test").is_err());
    assert!(!pkg.join("fits").exists());
    image::imageops::overlay(&mut bg, &original, offset[0] as i64, offset[1] as i64);
    assert_eq!(validate_redraw(&original, &bg, canvas, offset)?, 0.);
    let mut wrong = bg.clone();
    wrong.put_pixel(0, 0, Rgba([0, 0, 0, 0]));
    assert!(validate_redraw(&original, &wrong, canvas, offset).is_err());
    assert!(validate_redraw(&original, &RgbaImage::new(100, 100), canvas, offset).is_err());
    bg.save(input.join("bg.png"))?;
    let before = fs::read(pkg.join("layers/hair_back.png"))?;
    fit_redraw(&pkg, screen, "manual", Some(&input), "test")?;
    assert_eq!(before, fs::read(pkg.join("layers/hair_back.png"))?);
    let p = Package::open(&pkg)?;
    assert!(p.manifest.redrawn);
    assert_eq!(p.manifest.fits_log.len(), 1);
    let fit = p.scene_for_screen(screen)?;
    assert_eq!(fit.layers[1].rect.x, 86);
    assert_eq!(fit.layers[1].file, p.scene.layers[1].file);
    let small = redraw_layout(
        &p.scene,
        Size {
            width: 50,
            height: 25,
        },
    )?;
    assert_eq!((small.0.width, small.0.height), (200, 100));
    let mut center = p.scene.clone();
    center.focus = Focus::default();
    assert_eq!(redraw_layout(&center, screen)?.1, [50, 0]);
    Ok(())
}
#[test]
fn mock_api_build_retry_parse_save_and_outpaint() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(t.path())?;
    let (plan, source) = Plan::open(&t.path().join("plan.json"))?;
    let img = load_png(&source, false)?;
    let request = api::layer_request("test-model", &plan, &img)?;
    assert_eq!(request["model"], "test-model");
    assert_eq!(request["response_format"]["mime_type"], "image/png");
    assert_eq!(request["response_format"]["background"], "auto");
    assert_eq!(request["response_format"]["aspect_ratio"], "1:1");
    assert_eq!(request["response_format"]["image_size"], "1K");
    assert!(request["input"][1]["text"]
        .as_str()
        .unwrap()
        .contains("hair_back"));
    assert_eq!(request["store"], false);
    let mut blocks = vec![];
    for id in plan.ids() {
        blocks.push(json!({"type":"image","mime_type":"image/png","data":api::base64(&fs::read(t.path().join(format!("layers/{id}.png")))?)}));
    }
    let mock = json!({"status":"completed","steps":[{"type":"model_thought","content":blocks},{"type":"model_output","content":blocks}]});
    let mut attempts = 0;
    let mut delays = vec![];
    let response = api::with_retry(
        || {
            attempts += 1;
            Ok(api::HttpResponse {
                status: if attempts < 3 { 429 } else { 200 },
                body: serde_json::to_vec(&mock)?,
            })
        },
        |d| delays.push(d),
    )?;
    assert_eq!(delays, [Duration::from_secs(1), Duration::from_secs(2)]);
    assert_eq!(api::images(&response)?.len(), 3);
    let out = t.path().join("api-layers");
    api::save_layers(&plan, &source, &response, &out)?;
    validate_layers(&plan, &source, &out)?;
    let mut bad = response.clone();
    bad["steps"][1]["content"].as_array_mut().unwrap().pop();
    assert!(api::save_layers(&plan, &source, &bad, &t.path().join("bad")).is_err());
    assert!(!t.path().join("bad").exists());
    let bg = load_png(&t.path().join("layers/bg.png"), true)?;
    let req = api::outpaint_request(
        "test-model",
        &bg,
        Size {
            width: 200,
            height: 100,
        },
        [70, 0],
    )?;
    assert_eq!(req["response_format"]["background"], "opaque");
    assert_eq!(req["response_format"]["aspect_ratio"], "2:1");
    assert!(req["input"][1]["text"]
        .as_str()
        .unwrap()
        .contains("200x100"));
    assert!(req["input"][1]["text"].as_str().unwrap().contains("(70,0)"));
    let plate = RgbaImage::from_pixel(200, 100, Rgba([20, 40, 60, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    plate.write_to(&mut bytes, image::ImageFormat::Png)?;
    let mock = json!({"steps":[{"type":"model_output","content":[{"type":"image","mime_type":"image/png","data":api::base64(bytes.get_ref())}]}]});
    let result = api::with_retry(
        || {
            Ok(api::HttpResponse {
                status: 200,
                body: serde_json::to_vec(&mock)?,
            })
        },
        |_| panic!("no retries"),
    )?;
    let imgs = api::images(&result)?;
    validate_redraw(
        &bg,
        &api::decode_png(&imgs[0], false)?,
        Size {
            width: 200,
            height: 100,
        },
        [70, 0],
    )?;
    Ok(())
}
#[test]
fn api_errors_are_bounded_and_do_not_echo_secrets() -> Result<()> {
    let mut attempts = 0;
    let mut delays = vec![];
    let e = api::with_retry(
        || {
            attempts += 1;
            anyhow::bail!("secret-key")
        },
        |d| delays.push(d),
    )
    .unwrap_err();
    assert_eq!(attempts, 4);
    assert_eq!(delays.len(), 3);
    assert!(!e.to_string().contains("secret-key"));
    for status in [400, 401, 403, 404] {
        let mut attempts = 0;
        let e = api::with_retry(
            || {
                attempts += 1;
                Ok(api::HttpResponse {
                    status,
                    body: b"secret-key".to_vec(),
                })
            },
            |_| panic!("no retry"),
        )
        .unwrap_err();
        assert_eq!(attempts, 1);
        assert!(!e.to_string().contains("secret-key"));
    }
    assert!(api::images(&json!({"steps":[]})).is_err());
    assert!(api::images(&json!({})).is_err());
    assert!(api::decode_png(b"not PNG", true).is_err());
    for (raw, encoded) in [
        (b"".as_slice(), ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foobar", "Zm9vYmFy"),
    ] {
        assert_eq!(api::base64(raw), encoded);
        assert_eq!(api::unbase64(encoded)?, raw);
    }
    for invalid in ["a", "====", "Zg=a", "Zg==Zg==", "Zh==", "Zm9=", "!!!!"] {
        assert!(api::unbase64(invalid).is_err());
    }
    Ok(())
}
