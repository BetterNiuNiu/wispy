use crate::{read_json, write_json};
use anyhow::{ensure, Result};
use serde_json::{Map, Value};
use std::{fmt, path::Path};
use wispy_scene::Manifest;

#[derive(Debug)]
pub struct ComplianceRefusal(pub String);
impl fmt::Display for ComplianceRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f,"redraw refused: {}. Review rights, safety and consent, then record with wispy comply; crop remains available",self.0)
    }
}
impl std::error::Error for ComplianceRefusal {}

/// Strict RFC3339 shape, date/time and timezone validation (including leap years).
pub fn rfc3339(s: &str) -> bool {
    fn number(s: &str) -> Option<u32> {
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())
            .flatten()
    }
    if !s.is_ascii() || s.len() < 20 {
        return false;
    }
    if &s[4..5] != "-"
        || &s[7..8] != "-"
        || !matches!(&s[10..11], "T" | "t")
        || &s[13..14] != ":"
        || &s[16..17] != ":"
    {
        return false;
    }
    let values = [
        &s[..4],
        &s[5..7],
        &s[8..10],
        &s[11..13],
        &s[14..16],
        &s[17..19],
    ]
    .map(number);
    let [Some(y), Some(m), Some(d), Some(h), Some(min), Some(sec)] = values else {
        return false;
    };
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    if d == 0 || d > days || h > 23 || min > 59 || sec > 59 {
        return false;
    }
    let mut tail = &s[19..];
    if let Some(fraction) = tail.strip_prefix('.') {
        let n = fraction.bytes().take_while(|c| c.is_ascii_digit()).count();
        if n == 0 {
            return false;
        }
        tail = &fraction[n..];
    }
    if matches!(tail, "Z" | "z") {
        return true;
    }
    tail.len() == 6
        && matches!(&tail[..1], "+" | "-")
        && &tail[3..4] == ":"
        && number(&tail[1..3]).is_some_and(|v| v <= 23)
        && number(&tail[4..]).is_some_and(|v| v <= 59)
}
pub fn require_compliance(manifest: &Manifest) -> Result<()> {
    let reject = |why: &str| Err(ComplianceRefusal(why.into()).into());
    let Some(c) = manifest.compliance.as_ref().and_then(Value::as_object) else {
        return reject("compliance record is missing or incomplete");
    };
    if !matches!(
        c.get("checked_by").and_then(Value::as_str),
        Some("agent" | "user")
    ) {
        return reject("checked_by must be agent or user");
    }
    if !c
        .get("checked_at")
        .and_then(Value::as_str)
        .is_some_and(rfc3339)
    {
        return reject("checked_at must be an RFC3339 timestamp");
    }
    if c.get("content_safe").and_then(Value::as_bool) != Some(true) {
        return reject("content_safe must be true");
    }
    if !matches!(
        c.get("rights").and_then(Value::as_str),
        Some("user-owned" | "ai-generated" | "licensed")
    ) {
        return reject("rights must be user-owned, ai-generated or licensed");
    }
    if c.get("no_watermark_or_signature_removed")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return reject("no_watermark_or_signature_removed must be true");
    }
    if !matches!(
        c.get("real_person").and_then(Value::as_str),
        Some("none" | "consented")
    ) {
        return reject("real_person must be none or consented");
    }
    Ok(())
}
/// Records declarations; it does not assess an image or grant permission.
pub fn comply(pkg: &Path, settings: &[String]) -> Result<()> {
    ensure!(
        pkg.is_dir(),
        "comply requires an unpacked package directory"
    );
    let package = wispy_scene::Package::open(pkg)?;
    let mut manifest = package.manifest;
    let mut record = manifest
        .compliance
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(Map::new);
    ensure!(!settings.is_empty(), "provide at least one --set key=value");
    for setting in settings {
        let (key, value) = setting
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("expected key=value"))?;
        let v = match key {
            "content_safe" | "no_watermark_or_signature_removed" => {
                Value::Bool(value.parse::<bool>()?)
            }
            "checked_at" => {
                ensure!(rfc3339(value), "checked_at must be RFC3339");
                Value::String(value.into())
            }
            "checked_by" | "rights" | "real_person" => {
                ensure!(!value.is_empty(), "empty compliance value");
                Value::String(value.into())
            }
            _ => anyhow::bail!("unknown compliance key: {key}"),
        };
        record.insert(key.into(), v);
    }
    manifest.compliance = Some(Value::Object(record));
    write_json(&pkg.join("manifest.json"), &manifest)
}
pub fn read_manifest(pkg: &Path) -> Result<Manifest> {
    read_json(&pkg.join("manifest.json"))
}
