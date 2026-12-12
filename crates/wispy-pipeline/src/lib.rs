//! Offline layer assembly and background-only screen variants.
pub mod api;
mod assemble;
mod compliance;
mod fit;
mod plan;
pub use assemble::*;
pub use compliance::*;
pub use fit::*;
pub use plan::*;

use anyhow::{ensure, Result};
use std::{fs, path::Path};

pub fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(temp.as_file_mut(), value)?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}
pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    ensure!(fs::metadata(path)?.len() <= 4 << 20, "JSON exceeds 4 MiB");
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
pub fn load_png(path: &Path, rgba: bool) -> Result<image::RgbaImage> {
    ensure!(
        fs::metadata(path)?.len() <= wispy_scene::MAX_BYTES,
        "PNG file too large"
    );
    let mut reader = image::ImageReader::with_format(
        std::io::BufReader::new(fs::File::open(path)?),
        image::ImageFormat::Png,
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(wispy_scene::MAX_BYTES);
    reader.limits(limits);
    let img = reader.decode()?;
    ensure!(
        !rgba
            || matches!(
                img.color(),
                image::ColorType::Rgba8 | image::ColorType::Rgba16
            ),
        "{} must be an RGBA PNG",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    Ok(img.into_rgba8())
}
