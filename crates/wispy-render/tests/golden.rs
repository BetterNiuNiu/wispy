//! Run on Windows/DX12, including in `cargo test --workspace`.
use anyhow::Result;
use std::path::Path;
use wispy_render::Offscreen;

#[test]
fn sample_matches_goldens_and_seeks_deterministically() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let scene = temp.path().join("sample");
    wispy_scene::sample(&scene)?;
    let package = wispy_scene::Package::open(&scene)?;
    let mut renderer = Offscreen::new(&package, [320, 180])?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let update = std::env::var_os("WISPY_UPDATE_GOLDENS").is_some();
    let mut first = None;
    // The last timestamp is the closed-eye peak for the sample's blink seed.
    let blink = wispy_anim::blink_start(0, [2.5, 6.], 9) + 0.06;
    for (name, time) in [("0", 0.), ("1250", 1.25), ("blink", blink)] {
        let actual = renderer.frame(time)?;
        let path = root.join(format!("sample-{name}.png"));
        if update {
            std::fs::create_dir_all(&root)?;
            actual.save(&path)?;
        }
        let expected = image::open(path)?.to_rgba8();
        assert_eq!(actual.dimensions(), expected.dimensions());
        let errors: Vec<u8> = actual
            .iter()
            .zip(expected.iter())
            .map(|(a, b)| a.abs_diff(*b))
            .collect();
        let mean = errors.iter().map(|e| *e as u64).sum::<u64>() as f64 / errors.len() as f64;
        let large = errors.iter().filter(|e| **e > 4).count();
        assert!(
            mean < 0.15 && large < errors.len() / 1000,
            "golden {name}: mean={mean}, >4 LSB={large}"
        );
        if time == 0. {
            first = Some(actual);
        } else {
            assert_ne!(first.as_ref().unwrap(), &actual, "scene must animate");
        }
    }
    // A backward seek restores the exact first frame. A fresh renderer and a
    // different sampling cadence produce identical physics at the same time.
    assert_eq!(renderer.frame(0.)?, first.unwrap());
    let mut fresh = Offscreen::new(&package, [320, 180])?;
    assert_eq!(renderer.frame(2.)?, fresh.frame(2.)?);
    assert!(renderer.frame(f32::NAN).is_err());
    Ok(())
}
