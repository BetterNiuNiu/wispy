use crate::{load_png, read_json};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
use wispy_scene::{safe_path, valid_id, Source};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub format: u32,
    pub source: String,
    pub request: String,
    pub source_info: Source,
    pub background: Part,
    pub parts: Vec<Part>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub id: String,
    pub prompt: String,
    #[serde(default)]
    pub motion_hint: String,
}
impl Plan {
    pub fn ids(&self) -> Vec<String> {
        std::iter::once(&self.background)
            .chain(&self.parts)
            .map(|p| p.id.clone())
            .collect()
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(self.format == 1, "unsupported plan format");
        safe_path(&self.source)?;
        ensure!(self.source.ends_with(".png"), "source must be PNG");
        ensure!(!self.request.trim().is_empty(), "request is empty");
        ensure!(
            self.parts.len() <= 31,
            "plan exceeds 32 layers (use at most 6 parts per generation pass)"
        );
        let mut ids = HashSet::new();
        for p in std::iter::once(&self.background).chain(&self.parts) {
            ensure!(
                valid_id(&p.id) && ids.insert(&p.id),
                "invalid/duplicate plan id"
            );
            ensure!(!p.prompt.trim().is_empty(), "empty prompt for {}", p.id);
        }
        Ok(())
    }
    pub fn open(path: &Path) -> Result<(Self, PathBuf)> {
        let plan: Self = read_json(path)?;
        plan.validate()?;
        let source = path.parent().unwrap_or(Path::new(".")).join(&plan.source);
        load_png(&source, false).context("invalid source image")?;
        Ok((plan, source))
    }
}
/// Reject missing/extra PNGs, duplicate order entries, non-RGBA or wrong-sized layers.
pub fn validate_layers(plan: &Plan, source: &Path, dir: &Path) -> Result<Vec<String>> {
    plan.validate()?;
    let dimensions = load_png(source, false)?.dimensions();
    let order: Vec<String> = read_json(&dir.join("order.json"))?;
    let expected: HashSet<_> = plan.ids().into_iter().collect();
    let actual: HashSet<_> = order.iter().cloned().collect();
    ensure!(
        order.len() == actual.len() && actual == expected,
        "order must contain each plan id exactly once"
    );
    ensure!(
        order.first() == Some(&plan.background.id),
        "background must be first in order"
    );
    let mut files = HashSet::new();
    let mut bytes = 0u64;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("png"))
        {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .context("invalid PNG name")?
                .to_owned();
            ensure!(files.insert(name), "duplicate PNG id");
        }
    }
    ensure!(files == expected, "PNG ids must match plan exactly");
    for id in &order {
        let img = load_png(&dir.join(format!("{id}.png")), true)?;
        ensure!(
            img.dimensions() == dimensions,
            "{id}: dimensions differ from source"
        );
        bytes += img.len() as u64;
        ensure!(
            bytes <= wispy_scene::MAX_BYTES,
            "full-canvas layers exceed 1 GiB"
        );
    }
    Ok(order)
}
