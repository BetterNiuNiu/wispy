//! Data-only wallpaper packages and focus-aware cover fitting.
use anyhow::{ensure, Context, Result};
#[derive(Debug)]
pub struct UnsupportedVersion;
impl std::fmt::Display for UnsupportedVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("package requires a newer engine")
    }
}
impl std::error::Error for UnsupportedVersion {}
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

pub const MAX_BYTES: u64 = 1 << 30;
const MAX_JSON: u64 = 4 << 20;
const MAX_FILES: usize = 1024;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    pub id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub engine_min: String,
    pub source: Source,
    pub redrawn: bool,
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compliance: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fits_log: Vec<serde_json::Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub kind: SourceKind,
    pub note: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    UserOwned,
    AiGenerated,
    Licensed,
    Unknown,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub format: u32,
    pub canvas: Size,
    #[serde(default)]
    pub focus: Focus,
    #[serde(default = "black")]
    pub background: String,
    #[serde(default)]
    pub wind: wispy_anim::Wind,
    pub layers: Vec<Layer>,
}
fn black() -> String {
    "#000000".into()
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Focus {
    pub x: f64,
    pub y: f64,
}
impl Default for Focus {
    fn default() -> Self {
        Self { x: 0.5, y: 0.5 }
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub id: String,
    pub file: String,
    pub rect: Rect,
    pub depth: f32,
    #[serde(default = "one")]
    pub opacity: f32,
    #[serde(default)]
    pub blend: Blend,
    #[serde(default)]
    pub behaviors: Vec<Behavior>,
}
fn one() -> f32 {
    1.
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Blend {
    #[default]
    Normal,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Behavior {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub params: serde_json::Map<String, serde_json::Value>,
}
#[derive(Debug, Serialize)]
pub struct Validation {
    pub warnings: Vec<String>,
    pub decoded_bytes: u64,
    pub fits: Vec<String>,
}
pub struct Package {
    pub root: PathBuf,
    pub manifest: Manifest,
    pub scene: Scene,
    pub validation: Validation,
    _temp: Option<tempfile::TempDir>,
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !reserved(id)
}
fn reserved(s: &str) -> bool {
    let s = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    matches!(
        s.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (s.len() == 4
        && (s.starts_with("COM") || s.starts_with("LPT"))
        && s.as_bytes()[3].is_ascii_digit())
}
/// Strict on all hosts: reject Windows prefixes, ADS, devices, aliases and traversal.
pub fn safe_path(name: &str) -> Result<PathBuf> {
    ensure!(
        !name.is_empty() && name.len() <= 240 && !name.contains(['\\', ':', '\0']),
        "unsafe package path"
    );
    let path = Path::new(name);
    ensure!(!path.is_absolute(), "absolute package path");
    for part in name.split('/') {
        ensure!(
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.ends_with(['.', ' '])
                && !reserved(part),
            "unsafe package path component"
        );
    }
    Ok(path.to_owned())
}
fn allowed(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("json" | "png" | "webp" | "txt" | "md")
    )
}
fn regular(path: &Path) -> Result<fs::Metadata> {
    let m = fs::symlink_metadata(path)?;
    ensure!(!m.file_type().is_symlink(), "symlinks are forbidden");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            m.file_attributes() & 0x400 == 0,
            "reparse points are forbidden"
        );
    }
    ensure!(m.is_file() || m.is_dir(), "special files are forbidden");
    Ok(m)
}
fn files(root: &Path) -> Result<Vec<PathBuf>> {
    regular(root)?;
    fn visit(
        root: &Path,
        dir: &Path,
        out: &mut Vec<PathBuf>,
        total: &mut u64,
        depth: usize,
    ) -> Result<()> {
        ensure!(depth < 32, "package nesting limit");
        for e in fs::read_dir(dir)? {
            let p = e?.path();
            let m = regular(&p)?;
            if m.is_dir() {
                visit(root, &p, out, total, depth + 1)?;
            } else {
                let rel = p
                    .strip_prefix(root)?
                    .to_str()
                    .context("non-Unicode package path")?
                    .replace('\\', "/");
                safe_path(&rel)?;
                ensure!(allowed(&p), "package contains a forbidden file type: {rel}");
                *total = total.checked_add(m.len()).context("size overflow")?;
                ensure!(*total <= MAX_BYTES, "package size limit");
                out.push(PathBuf::from(rel));
                ensure!(out.len() <= MAX_FILES, "package file count limit");
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(root, root, &mut out, &mut 0, 0)?;
    out.sort();
    Ok(out)
}
fn json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    ensure!(regular(path)?.len() <= MAX_JSON, "JSON size limit");
    serde_json::from_reader(File::open(path)?).with_context(|| {
        format!(
            "invalid {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        )
    })
}
fn version(s: &str) -> Result<[u32; 3]> {
    let v: Vec<_> = s
        .split('.')
        .map(str::parse::<u32>)
        .collect::<std::result::Result<_, _>>()?;
    ensure!(v.len() == 3, "expected semantic version x.y.z");
    Ok([v[0], v[1], v[2]])
}
pub fn background(scene: &Scene) -> Result<[f64; 4]> {
    let s = scene
        .background
        .strip_prefix('#')
        .context("background must be #RRGGBB")?;
    ensure!(s.len() == 6 && s.is_ascii(), "background must be #RRGGBB");
    Ok([
        u8::from_str_radix(&s[0..2], 16)? as f64 / 255.,
        u8::from_str_radix(&s[2..4], 16)? as f64 / 255.,
        u8::from_str_radix(&s[4..6], 16)? as f64 / 255.,
        1.,
    ])
}
pub fn validate_scene(s: &Scene) -> Result<Vec<String>> {
    validate_scene_bounds(s, false)
}
fn validate_scene_bounds(s: &Scene, variant: bool) -> Result<Vec<String>> {
    ensure!(s.format == 1, "unsupported scene format");
    ensure!(
        s.canvas.width > 0
            && s.canvas.height > 0
            && s.canvas.width <= 8192
            && s.canvas.height <= 8192,
        "canvas dimensions must be 1..8192"
    );
    ensure!(
        s.focus.x.is_finite()
            && s.focus.y.is_finite()
            && (0.0..=1.0).contains(&s.focus.x)
            && (0.0..=1.0).contains(&s.focus.y),
        "focus outside 0..1"
    );
    background(s)?;
    ensure!(s.layers.len() <= 32, "expected at most 32 layers");
    let mut ids = HashSet::new();
    let mut warnings = Vec::new();
    let mut decoded = 0u64;
    s.wind.validated(&mut warnings);
    for l in &s.layers {
        ensure!(
            valid_id(&l.id) && ids.insert(&l.id),
            "invalid or duplicate layer id"
        );
        safe_path(&l.file)?;
        ensure!(l.file.ends_with(".png"), "layer must be PNG");
        let r = l.rect;
        ensure!(
            r.w > 0
                && r.h > 0
                && r.w <= 8192
                && r.h <= 8192
                && if variant {
                    r.x.abs_diff(0) <= 16384 && r.y.abs_diff(0) <= 16384
                } else {
                    r.x >= 0
                        && r.y >= 0
                        && i64::from(r.x) + i64::from(r.w) <= i64::from(s.canvas.width)
                        && i64::from(r.y) + i64::from(r.h) <= i64::from(s.canvas.height)
                },
            "layer rect outside canvas"
        );
        decoded += u64::from(r.w) * u64::from(r.h) * 4;
        ensure!(decoded <= MAX_BYTES, "decoded size exceeds 1 GiB");
        ensure!(
            l.depth.is_finite()
                && (0.0..=1.0).contains(&l.depth)
                && l.opacity.is_finite()
                && (0.0..=1.0).contains(&l.opacity),
            "depth/opacity outside 0..1"
        );
        ensure!(l.behaviors.len() <= 16, "at most 16 behaviors per layer");
        let mut blink_count = 0;
        for b in &l.behaviors {
            let r = l.rect;
            let motion = wispy_anim::parse(
                &b.kind,
                &b.params,
                [r.x as f32, r.y as f32, r.w as f32, r.h as f32],
                [s.canvas.width as f32, s.canvas.height as f32],
                &mut warnings,
            )
            .with_context(|| format!("{} behavior {}", l.id, b.kind))?;
            if let wispy_anim::Motion::Blink { variant, .. } = &motion {
                blink_count += 1;
                ensure!(blink_count <= 1, "one blink variant per layer");
                let target = s
                    .layers
                    .iter()
                    .find(|v| &v.id == variant)
                    .context("blink variant layer missing")?;
                ensure!(
                    target.id != l.id && !target.behaviors.iter().any(|b| b.kind == "blink"),
                    "blink variants cannot themselves blink"
                );
                ensure!(
                    (target.rect.x, target.rect.y, target.rect.w, target.rect.h)
                        == (r.x, r.y, r.w, r.h),
                    "blink variant must share the base rect"
                );
            }
            if let wispy_anim::Motion::Sway { anchor, .. }
            | wispy_anim::Motion::Spring { anchor, .. } = &motion
            {
                if let Some(pin) = &anchor.pin_layer {
                    ensure!(s.layers.iter().any(|v| &v.id == pin), "pin_layer missing");
                }
            }
            ensure!(
                !b.kind.is_empty() && b.kind.len() <= 80,
                "invalid behavior type"
            );
            if !matches!(
                b.kind.as_str(),
                "sway"
                    | "spring_chain"
                    | "breathe"
                    | "blink"
                    | "parallax"
                    | "flow"
                    | "particles"
                    | "light"
            ) {
                warnings.push(format!(
                    "unknown behavior {} on {} (preserved)",
                    b.kind, l.id
                ));
            }
        }
    }
    Ok(warnings)
}
/// Decode one layer at a time with a bounded decoder. Call only on a validated package.
pub fn decode_layer(root: &Path, layer: &Layer) -> Result<image::RgbaImage> {
    let path = root.join(safe_path(&layer.file)?);
    regular(&path)?;
    let mut reader = image::ImageReader::with_format(
        std::io::BufReader::new(File::open(path)?),
        image::ImageFormat::Png,
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(MAX_BYTES);
    reader.limits(limits);
    let header = image::ImageReader::with_format(
        std::io::BufReader::new(File::open(root.join(&layer.file))?),
        image::ImageFormat::Png,
    )
    .into_dimensions()?;
    ensure!(
        header == (layer.rect.w, layer.rect.h),
        "PNG dimensions differ from rect for {}",
        layer.id
    );
    let decoded = reader.decode()?;
    ensure!(
        matches!(
            decoded.color(),
            image::ColorType::Rgba8 | image::ColorType::Rgba16
        ),
        "layer PNG must contain RGBA pixels"
    );
    let image = decoded.to_rgba8();
    ensure!(
        image.dimensions() == (layer.rect.w, layer.rect.h),
        "PNG dimensions differ from rect for {}",
        layer.id
    );
    Ok(image)
}
impl Package {
    pub fn open(input: &Path) -> Result<Self> {
        Self::open_impl(input, true)
    }
    /// Index installed metadata without reading or decoding any layer image.
    /// Import/pack still perform full validation; rendering opens the package fully.
    pub fn open_indexed(input: &Path) -> Result<Self> {
        ensure!(
            input.is_dir(),
            "indexed packages must be installed directories"
        );
        Self::open_impl(input, false)
    }
    fn open_impl(input: &Path, decode: bool) -> Result<Self> {
        let temp = if input.is_dir() {
            None
        } else {
            ensure!(regular(input)?.len() <= MAX_BYTES, "archive size limit");
            let t = tempfile::tempdir()?;
            let dest = t.path().join("package");
            extract_with_limit(input, &dest, MAX_BYTES)?;
            Some(t)
        };
        let root = temp
            .as_ref()
            .map_or_else(|| input.to_owned(), |t| t.path().join("package"));
        let entries = if decode {
            files(&root)?
        } else {
            regular(&root)?;
            regular(&root.join("manifest.json"))?;
            regular(&root.join("scene.json"))?;
            let mut entries = Vec::new();
            let fits = root.join("fits");
            if fits.is_dir() {
                regular(&fits)?;
                for entry in fs::read_dir(fits)? {
                    let entry = entry?;
                    if !entry.file_type()?.is_dir() {
                        continue;
                    }
                    regular(&entry.path())?;
                    let path = safe_path(&format!(
                        "fits/{}/scene.json",
                        entry.file_name().to_str().context("invalid fit name")?
                    ))?;
                    if root.join(&path).is_file() {
                        regular(&root.join(&path))?;
                        entries.push(path);
                    }
                    ensure!(entries.len() <= MAX_FILES, "fit count limit");
                }
            }
            entries.sort();
            entries
        };
        let manifest: Manifest = json(&root.join("manifest.json"))?;
        let scene: Scene = json(&root.join("scene.json"))?;
        ensure!(
            manifest.format == 1 && valid_id(&manifest.id) && !manifest.name.is_empty(),
            "invalid manifest"
        );
        version(&manifest.version)?;
        if version(&manifest.engine_min)? > [0, 1, 0] {
            return Err(UnsupportedVersion.into());
        }
        if let Some(p) = &manifest.preview {
            safe_path(p)?;
            ensure!(
                p.ends_with(".webp") && root.join(p).is_file(),
                "invalid preview"
            );
        }
        let warnings = validate_scene(&scene)?;
        let mut decoded_bytes = 0;
        if decode {
            for l in &scene.layers {
                let image = decode_layer(&root, l)?;
                decoded_bytes += image.len() as u64;
            }
        }
        let fits: Vec<String> = entries
            .iter()
            .filter(|p| p.starts_with("fits"))
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        let package = Self {
            root,
            manifest,
            scene,
            validation: Validation {
                warnings,
                decoded_bytes,
                fits,
            },
            _temp: temp,
        };
        // Validate every variant on import/pack, before a monitor can select it.
        for name in &package.validation.fits {
            if name.ends_with("/scene.json") {
                let scene = package.read_fit_impl(name, decode)?;
                ensure!(
                    scene.layers.iter().map(|l| &l.id).eq(package
                        .scene
                        .layers
                        .iter()
                        .map(|l| &l.id)),
                    "fit layer order/ids differ from base"
                );
            }
        }
        Ok(package)
    }
    fn read_fit(&self, name: &str) -> Result<Scene> {
        self.read_fit_impl(name, true)
    }
    fn read_fit_impl(&self, name: &str, decode: bool) -> Result<Scene> {
        let scene: Scene = json(&self.root.join(safe_path(name)?))?;
        validate_scene_bounds(&scene, true)?;
        if decode {
            for layer in &scene.layers {
                decode_layer(&self.root, layer)?;
            }
        }
        Ok(scene)
    }
    /// Prefer the closest aspect within 1%; paths remain relative to package root.
    pub fn scene_for_screen(&self, screen: Size) -> Result<Scene> {
        if let Some(name) = select_fit(&self.validation.fits, screen) {
            self.read_fit(name)
        } else {
            Ok(self.scene.clone())
        }
    }
    pub fn copy_to(&self, dest: &Path) -> Result<()> {
        ensure!(!dest.exists(), "destination already exists");
        fs::create_dir(dest)?;
        for p in files(&self.root)? {
            let out = dest.join(&p);
            fs::create_dir_all(out.parent().unwrap())?;
            fs::copy(self.root.join(p), out)?;
        }
        Ok(())
    }
}
pub fn select_fit(fits: &[String], screen: Size) -> Option<&str> {
    if screen.width == 0 || screen.height == 0 {
        return None;
    }
    let aspect = screen.width as f64 / screen.height as f64;
    fits.iter()
        .filter_map(|name| {
            let size = name.strip_prefix("fits/")?.strip_suffix("/scene.json")?;
            let (w, h) = size.split_once('x')?;
            let w = w.parse::<u32>().ok()?;
            let h = h.parse::<u32>().ok()?;
            if w == 0 || h == 0 {
                return None;
            }
            let error = ((w as f64 / h as f64) / aspect - 1.).abs();
            (error <= 0.01 + f64::EPSILON).then_some((error, name.as_str()))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(b.1)))
        .map(|(_, name)| name)
}
/// The destination must not exist; failure removes only this newly created tree.
pub fn extract_with_limit(archive: &Path, dest: &Path, limit: u64) -> Result<()> {
    ensure!(!dest.exists(), "extraction destination must be new");
    ensure!(
        limit <= MAX_BYTES,
        "extraction limit exceeds package maximum"
    );
    // Bound central-directory parsing before ZipArchive allocates its entry index.
    let mut input = File::open(archive)?;
    let len = input.metadata()?.len();
    ensure!(len <= MAX_BYTES, "archive size limit");
    let tail_len = len.min(65557) as usize;
    input.seek(SeekFrom::End(-(tail_len as i64)))?;
    let mut tail = vec![0; tail_len];
    input.read_exact(&mut tail)?;
    let offset = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| {
            tail[i..].starts_with(b"PK\x05\x06")
                && i + 22 + u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize == tail.len()
        })
        .context("missing zip end record")?;
    ensure!(
        offset < 20 || &tail[offset - 20..offset - 16] != b"PK\x06\x07",
        "ZIP64 archive unsupported"
    );
    let end = &tail[offset..];
    let count = u16::from_le_bytes([end[10], end[11]]) as usize;
    let central = u32::from_le_bytes(end[12..16].try_into()?);
    ensure!(
        end[4..8] == [0; 4]
            && end[8..10] == end[10..12]
            && count <= MAX_FILES
            && central <= 1 << 20,
        "zip directory limits / multi-disk or ZIP64 archive unsupported"
    );
    input.seek(SeekFrom::Start(0))?;
    let mut z = zip::ZipArchive::new(input)?;
    ensure!(z.len() <= MAX_FILES, "zip file count limit");
    let mut names = HashSet::new();
    let mut total = 0u64;
    // Preflight everything before writing, including Windows case aliases.
    for i in 0..z.len() {
        let e = z.by_index(i)?;
        let p = safe_path(e.name().trim_end_matches('/'))?;
        ensure!(
            names.insert(p.to_string_lossy().to_ascii_lowercase()),
            "duplicate zip path"
        );
        if let Some(m) = e.unix_mode() {
            ensure!(
                matches!(m & 0o170000, 0 | 0o100000 | 0o040000),
                "zip special file/symlink forbidden"
            );
        }
        ensure!(e.is_dir() || allowed(&p), "forbidden zip file type");
        total = total.checked_add(e.size()).context("zip size overflow")?;
        ensure!(total <= limit, "zip uncompressed size limit");
    }
    fs::create_dir(dest)?;
    let result = (|| -> Result<()> {
        let mut written = 0u64;
        for i in 0..z.len() {
            let mut e = z.by_index(i)?;
            let out = dest.join(safe_path(e.name().trim_end_matches('/'))?);
            if e.is_dir() {
                fs::create_dir_all(out)?;
                continue;
            }
            fs::create_dir_all(out.parent().unwrap())?;
            let mut f = File::options().write(true).create_new(true).open(out)?;
            let actual = std::io::copy(
                &mut (&mut e).take(limit.saturating_sub(written) + 1),
                &mut f,
            )?;
            written = written.checked_add(actual).context("zip size overflow")?;
            ensure!(
                written <= limit && actual == e.size(),
                "zip expanded size limit or inconsistent entry"
            );
        }
        Ok(())
    })();
    if result.is_err() {
        fs::remove_dir_all(dest)?;
    }
    result
}
pub fn pack(input: &Path, out: &Path) -> Result<()> {
    let package = Package::open(input)?;
    let entries = files(&package.root)?;
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut zip = zip::ZipWriter::new(temp.as_file_mut());
        for p in entries {
            zip.start_file(
                p.to_string_lossy().replace('\\', "/"),
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )?;
            std::io::copy(&mut File::open(package.root.join(p))?, &mut zip)?;
        }
        zip.finish()?;
    }
    temp.persist_noclobber(out).map_err(|e| e.error)?;
    Ok(())
}
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub scale: f64,
    pub x: f64,
    pub y: f64,
}
pub fn cover_fit(canvas: Size, screen: Size, focus: Focus) -> Result<Fit> {
    ensure!(
        canvas.width > 0 && canvas.height > 0 && screen.width > 0 && screen.height > 0,
        "zero dimensions"
    );
    ensure!(
        focus.x.is_finite() && focus.y.is_finite(),
        "non-finite focus"
    );
    let scale = (screen.width as f64 / canvas.width as f64)
        .max(screen.height as f64 / canvas.height as f64);
    Ok(Fit {
        scale,
        x: (screen.width as f64 * 0.5 - focus.x * canvas.width as f64 * scale).clamp(
            (screen.width as f64 - canvas.width as f64 * scale).min(0.),
            0.,
        ),
        y: (screen.height as f64 * 0.5 - focus.y * canvas.height as f64 * scale).clamp(
            (screen.height as f64 - canvas.height as f64 * scale).min(0.),
            0.,
        ),
    })
}
/// Public procedural fixture; contains no external assets.
mod sample;
pub use sample::sample;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata_index_defers_layer_decode_but_validates_scene() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("sample");
        sample(&root)?;
        fs::create_dir_all(root.join("fits/16x9"))?;
        fs::copy(root.join("scene.json"), root.join("fits/16x9/scene.json"))?;
        let indexed = Package::open_indexed(&root)?;
        assert_eq!(indexed.validation.fits, ["fits/16x9/scene.json"]);
        assert_eq!(indexed.validation.decoded_bytes, 0);
        fs::write(root.join(&indexed.scene.layers[0].file), b"invalid PNG")?;
        assert!(Package::open_indexed(&root).is_ok());
        assert!(Package::open(&root).is_err());
        fs::write(root.join("scene.json"), b"invalid JSON")?;
        assert!(Package::open_indexed(&root).is_err());
        Ok(())
    }
    use std::io::Write;
    #[test]
    fn cover_aspects() {
        for (cw, ch) in [(1920, 1080), (2520, 1080), (1080, 1920), (1600, 1200)] {
            for (w, h) in [(1920, 1080), (2520, 1080), (1080, 1920), (1600, 1200)] {
                for focus in [
                    Focus::default(),
                    Focus { x: 0., y: 1. },
                    Focus { x: 1., y: 0. },
                ] {
                    let f = cover_fit(
                        Size {
                            width: cw,
                            height: ch,
                        },
                        Size {
                            width: w,
                            height: h,
                        },
                        focus,
                    )
                    .unwrap();
                    assert!(f.x <= 0. && f.y <= 0.);
                    assert!(
                        f.x + cw as f64 * f.scale >= w as f64 - 1e-8
                            && f.y + ch as f64 * f.scale >= h as f64 - 1e-8
                    );
                    assert!(
                        (f.scale - (w as f64 / cw as f64).max(h as f64 / ch as f64)).abs() < 1e-8
                    );
                }
            }
        }
    }
    #[test]
    fn package_round_trip_and_validation() -> Result<()> {
        let t = tempfile::tempdir()?;
        let src = t.path().join("src");
        sample(&src)?;
        let mut p = Package::open(&src)?;
        assert_eq!(p.scene.layers.len(), 10);
        p.scene.layers[1].behaviors[0].kind = "future".into();
        assert_eq!(validate_scene(&p.scene)?.len(), 1);
        p.scene.layers[1].id = p.scene.layers[0].id.clone();
        assert!(validate_scene(&p.scene).is_err());
        let out = t.path().join("sample.wisp");
        pack(&src, &out)?;
        assert_eq!(Package::open(&out)?.manifest.id, "sample");
        fs::remove_file(src.join("layers/layer-0.png"))?;
        assert!(Package::open(&src).is_err());
        Ok(())
    }
    #[test]
    fn malformed_shape() {
        assert!(serde_json::from_str::<Behavior>(r#"{"type":"sway","params":[]}"#).is_err());
        assert!(serde_json::from_str::<Behavior>(r#"{"type":"sway"}"#).is_ok());
    }
    #[test]
    fn paths() {
        for p in [
            "../bad.png",
            "/bad.png",
            "C:/bad.png",
            "a/../b.png",
            "a\\b.png",
            "a:b.png",
            "CON.png",
            "a./b.png",
        ] {
            assert!(safe_path(p).is_err(), "{p}");
        }
    }
    #[test]
    fn hostile_archives() -> Result<()> {
        let t = tempfile::tempdir()?;
        for (i, name) in ["../escape.txt", "/abs.png", "a.exe", "C:/escape.png"]
            .iter()
            .enumerate()
        {
            let p = t.path().join(format!("{i}.zip"));
            let mut z = zip::ZipWriter::new(File::create(&p)?);
            z.start_file(*name, zip::write::SimpleFileOptions::default())?;
            z.write_all(b"bad")?;
            z.finish()?;
            assert!(extract_with_limit(&p, &t.path().join(format!("out{i}")), 64).is_err());
        }
        let p = t.path().join("bomb.zip");
        let mut z = zip::ZipWriter::new(File::create(&p)?);
        z.start_file(
            "big.txt",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )?;
        z.write_all(&[0; 4096])?;
        z.finish()?;
        assert!(extract_with_limit(&p, &t.path().join("bomb"), 64).is_err());
        let p = t.path().join("link.zip");
        let mut z = zip::ZipWriter::new(File::create(&p)?);
        z.add_symlink(
            "link.txt",
            "../target",
            zip::write::SimpleFileOptions::default(),
        )?;
        z.finish()?;
        assert!(extract_with_limit(&p, &t.path().join("link"), 1024).is_err());
        Ok(())
    }
    #[test]
    fn schema_and_limits() -> Result<()> {
        let good = include_str!("../tests/fixtures/valid-scene.json");
        let base: Scene = serde_json::from_str(good)?;
        assert!(validate_scene(&base)?.is_empty());
        assert!(
            serde_json::from_str::<Scene>(include_str!("../tests/fixtures/bad-behavior.json"))
                .is_err()
        );
        for kind in 0..8 {
            let mut s = base.clone();
            match kind {
                0 => s.format = 2,
                1 => s.canvas.width = 8193,
                2 => s.layers[0].rect.x = 1,
                3 => s.layers[0].opacity = 1.1,
                4 => s.layers[0].depth = f32::NAN,
                5 => s.focus.x = 1.1,
                6 => s.layers = vec![s.layers[0].clone(); 33],
                _ => s.background = "#zzzzzz".into(),
            };
            assert!(validate_scene(&s).is_err(), "bad case {kind}");
        }
        let mut s = base;
        s.canvas = Size {
            width: 8192,
            height: 8192,
        };
        let mut l = s.layers[0].clone();
        l.rect = Rect {
            x: 0,
            y: 0,
            w: 8192,
            h: 8192,
        };
        s.layers = (0..5)
            .map(|i| Layer {
                id: format!("l-{i}"),
                ..l.clone()
            })
            .collect();
        assert!(validate_scene(&s).is_err());
        Ok(())
    }
    #[test]
    fn mismatched_and_corrupt_png() -> Result<()> {
        let t = tempfile::tempdir()?;
        let src = t.path().join("src");
        sample(&src)?;
        image::RgbaImage::new(1, 1).save(src.join("layers/layer-0.png"))?;
        assert!(Package::open(&src).is_err());
        fs::write(src.join("layers/layer-0.png"), b"invalid PNG")?;
        assert!(Package::open(&src).is_err());
        Ok(())
    }
    #[test]
    fn focus_is_clamped_optimally() -> Result<()> {
        let c = Size {
            width: 200,
            height: 100,
        };
        let s = Size {
            width: 100,
            height: 100,
        };
        assert_eq!(cover_fit(c, s, Focus { x: 0., y: 0.5 })?.x, 0.);
        assert_eq!(cover_fit(c, s, Focus { x: 1., y: 0.5 })?.x, -100.);
        assert_eq!(cover_fit(c, s, Focus::default())?.x, -50.);
        Ok(())
    }
}
