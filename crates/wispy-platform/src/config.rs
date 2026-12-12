use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::Write, path::PathBuf};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Wallpaper {
    All(String),
    Monitors(BTreeMap<String, String>),
}
impl Default for Wallpaper {
    fn default() -> Self {
        Self::All(String::new())
    }
}
impl Wallpaper {
    pub fn for_monitor(&self, key: &str) -> Option<&str> {
        let s = match self {
            Self::All(s) => Some(s.as_str()),
            Self::Monitors(m) => m.get(key).or_else(|| m.get("all")).map(String::as_str),
        };
        s.filter(|s| !s.is_empty())
    }
    /// Resolve legacy numeric labels once, before a topology change can reassign them.
    pub fn migrate_monitors(&mut self, displays: &[crate::Display]) -> bool {
        let Self::Monitors(map) = self else {
            return false;
        };
        let mut changed = false;
        for display in displays {
            if let Some(id) = map.remove(&display.id.to_string()) {
                map.entry(display.key.clone()).or_insert(id);
                changed = true;
            }
        }
        // A disconnected display's old index cannot be identified reliably.
        // Preserve its selection without allowing a future label to claim it.
        let unresolved: Vec<_> = map
            .keys()
            .filter(|k| k.parse::<u32>().is_ok())
            .cloned()
            .collect();
        for key in unresolved {
            let value = map.remove(&key).unwrap();
            map.entry(format!("legacy-index:{key}")).or_insert(value);
            log::warn!(
                "monitor {key} was absent during migration; preserved as legacy-index:{key}"
            );
            changed = true;
        }
        changed
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub fps_cap: u32,
    pub pause_when_hidden: bool,
    pub wallpaper: Wallpaper,
    pub autostart: bool,
    pub log_level: String,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            fps_cap: 0,
            pause_when_hidden: true,
            wallpaper: Wallpaper::default(),
            autostart: false,
            log_level: "info".into(),
        }
    }
}
impl Config {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.fps_cap <= 1000, "fps_cap must be 0..1000");
        ensure!(
            matches!(
                self.log_level.as_str(),
                "off" | "error" | "warn" | "info" | "debug" | "trace"
            ),
            "invalid log_level"
        );
        let ids: Vec<_> = match &self.wallpaper {
            Wallpaper::All(id) => vec![id],
            Wallpaper::Monitors(m) => {
                ensure!(
                    m.len() <= 64 && m.keys().all(|k| crate::valid_monitor_key(k)),
                    "invalid monitor map"
                );
                m.values().collect()
            }
        };
        ensure!(
            ids.iter().all(|id| id.is_empty()
                || (id.len() <= 80
                    && id.bytes().all(|c| c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || matches!(c, b'-' | b'_')))),
            "invalid wallpaper id"
        );
        Ok(())
    }
    pub fn load(paths: &Paths) -> Result<Self> {
        if !paths.config.exists() {
            return Ok(Self::default());
        }
        let parsed = (|| -> Result<Self> {
            ensure!(
                std::fs::metadata(&paths.config)?.len() < 1 << 20,
                "config size limit"
            );
            let text = std::fs::read_to_string(&paths.config)?;
            ensure!(!text.trim().is_empty(), "empty config");
            let c: Self = toml::from_str(&text)?;
            c.validate()?;
            Ok(c)
        })();
        match parsed {
            Ok(config) => Ok(config),
            Err(error) => {
                std::fs::rename(&paths.config, paths.config.with_extension("toml.bad"))?;
                log::warn!("invalid config moved to config.toml.bad; using defaults: {error:#}");
                Ok(Self::default())
            }
        }
    }
    pub fn save(&self, paths: &Paths) -> Result<()> {
        self.validate()?;
        let next = paths.config.with_extension("toml.tmp");
        let mut file = std::fs::File::create(&next)?;
        file.write_all(toml::to_string_pretty(self)?.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&next, &paths.config)?;
        Ok(())
    }
    pub fn get(&self, key: &str) -> Result<serde_json::Value> {
        serde_json::to_value(self)?
            .get(key)
            .cloned()
            .context("unknown config key")
    }
    pub fn set(&mut self, key: &str, value: serde_json::Value) -> Result<()> {
        let mut v = serde_json::to_value(&*self)?;
        ensure!(v.get(key).is_some(), "unknown config key");
        v[key] = value;
        let next: Self = serde_json::from_value(v)?;
        next.validate()?;
        *self = next;
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub struct Paths {
    pub config: PathBuf,
    pub library: PathBuf,
    pub logs: PathBuf,
}
impl Paths {
    pub fn discover() -> Result<Self> {
        Self::discover_with(
            std::env::var_os("WISPY_HOME"),
            std::env::var_os("APPDATA"),
            std::env::var_os("LOCALAPPDATA"),
        )
    }
    fn discover_with(
        home: Option<std::ffi::OsString>,
        appdata: Option<std::ffi::OsString>,
        local: Option<std::ffi::OsString>,
    ) -> Result<Self> {
        let p = if let Some(root) = home.filter(|s| !s.is_empty()) {
            let root = PathBuf::from(root);
            Self {
                config: root.join("config.toml"),
                library: root.join("library"),
                logs: root.join("logs"),
            }
        } else {
            let config = PathBuf::from(appdata.context("APPDATA missing")?).join("Wispy");
            let local = PathBuf::from(local.context("LOCALAPPDATA missing")?).join("Wispy");
            Self {
                config: config.join("config.toml"),
                library: local.join("library"),
                logs: local.join("logs"),
            }
        };
        p.ensure()?;
        Ok(p)
    }
    pub fn ensure(&self) -> Result<()> {
        std::fs::create_dir_all(self.config.parent().context("config has no parent")?)?;
        std::fs::create_dir_all(&self.library)?;
        std::fs::create_dir_all(&self.logs)?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corrupt_configs_are_preserved_and_defaults_can_be_saved() -> Result<()> {
        let t = tempfile::tempdir()?;
        let p = Paths {
            config: t.path().join("config.toml"),
            library: t.path().join("library"),
            logs: t.path().join("logs"),
        };
        p.ensure()?;
        for bad in ["wallpaper = [broken", "", "fps_cap = 1001"] {
            std::fs::write(&p.config, bad)?;
            let config = Config::load(&p)?;
            assert_eq!(config.fps_cap, 0);
            assert_eq!(
                std::fs::read_to_string(p.config.with_extension("toml.bad"))?,
                bad
            );
            assert!(!p.config.exists());
            config.save(&p)?;
            assert_eq!(Config::load(&p)?.fps_cap, 0);
            assert!(!p.config.with_extension("toml.tmp").exists());
        }
        Ok(())
    }
    #[test]
    fn empty_home_uses_injected_default_locations() -> Result<()> {
        let t = tempfile::tempdir()?;
        let app = t.path().join("roaming").into_os_string();
        let local = t.path().join("local").into_os_string();
        let unset = Paths::discover_with(None, Some(app.clone()), Some(local.clone()))?;
        let empty = Paths::discover_with(Some("".into()), Some(app), Some(local))?;
        assert_eq!(empty.config, unset.config);
        assert_eq!(empty.library, unset.library);
        Ok(())
    }
    #[test]
    fn round_trip() -> Result<()> {
        let t = tempfile::tempdir()?;
        let p = Paths {
            config: t.path().join("config.toml"),
            library: t.path().join("library"),
            logs: t.path().join("logs"),
        };
        p.ensure()?;
        let mut c = Config::default();
        c.set(
            "wallpaper",
            serde_json::json!({"1":"sample","all":"fallback"}),
        )?;
        c.set("fps_cap", serde_json::json!(144))?;
        c.save(&p)?;
        let read = Config::load(&p)?;
        assert_eq!(read.fps_cap, 144);
        assert_eq!(read.wallpaper.for_monitor("1"), Some("sample"));
        assert_eq!(read.wallpaper.for_monitor("2"), Some("fallback"));
        assert!(c.set("fps_cap", serde_json::json!(-1)).is_err());
        assert!(c.set("unknown", serde_json::Value::Null).is_err());
        Ok(())
    }
}
