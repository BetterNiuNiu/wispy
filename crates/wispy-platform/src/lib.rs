//! Platform boundary. Only Windows is implemented in this milestone.
pub mod autostart;
mod config;
mod layout;
pub mod pacing;
#[cfg(windows)]
pub mod processes;
pub mod stats;
pub use config::*;
#[cfg(windows)]
mod windows;
use anyhow::Result;
use serde::{Deserialize, Serialize};
#[cfg(windows)]
pub use windows::{
    cursor_offset, process_usage, process_user_sid, user_sid, Pacer, Security, SingleInstance,
    WindowsPlatform,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Display {
    pub id: u32,
    pub key: String,
    pub name: String,
    pub rect: DesktopRect,
    pub size: [u32; 2],
    pub refresh_hz: f64,
    pub primary: bool,
}
impl Display {
    /// Numeric labels/primary order do not affect an existing output.
    pub fn same_output(&self, other: &Self) -> bool {
        self.key == other.key
            && self.name == other.name
            && self.rect == other.rect
            && self.size == other.size
            && self.refresh_hz == other.refresh_hz
    }
}
pub fn valid_monitor_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 1024 && !key.chars().any(char::is_control)
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MonitorSelector {
    Id(u32),
    Key(String),
}
impl MonitorSelector {
    pub fn valid(&self) -> bool {
        match self {
            Self::Id(id) => *id > 0,
            Self::Key(key) => valid_monitor_key(key),
        }
    }
    pub fn matches(&self, display: &Display) -> bool {
        match self {
            Self::Id(id) => *id == display.id,
            Self::Key(key) => key.eq_ignore_ascii_case(&display.key),
        }
    }
}
/// Present normal short drive paths without Windows' verbatim namespace prefix.
/// Retain the prefix for long paths and other namespaces that need it.
pub fn reported_path(path: impl AsRef<std::path::Path>) -> Result<std::path::PathBuf> {
    let path = std::fs::canonicalize(path)?;
    Ok(simplified_path(path))
}
/// Simplify an already resolved output path, even after its target was removed.
pub fn simplified_path(path: impl AsRef<std::path::Path>) -> std::path::PathBuf {
    let path = path.as_ref();
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let text = path.to_string_lossy();
        if let Some(short) = text.strip_prefix(r"\\?\") {
            let bytes = short.as_bytes();
            if bytes.len() > 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1..3] == *b":\\"
                && path.as_os_str().encode_wide().count() < 264
            {
                return short.into();
            }
        }
    }
    path.to_owned()
}
#[derive(Default)]
pub struct DisplayDebounce(Option<std::time::Instant>);
impl DisplayDebounce {
    pub fn poll(&mut self, changed: bool, now: std::time::Instant) -> bool {
        if changed {
            self.0 = Some(now + std::time::Duration::from_millis(500));
        }
        if self.0.is_some_and(|deadline| now >= deadline) {
            self.0 = None;
            true
        } else {
            false
        }
    }
}
/// Screen position converted to the embedding parent's client origin.
pub fn client_origin(screen: [i32; 2], parent_origin: [i32; 2]) -> [i32; 2] {
    [screen[0] - parent_origin[0], screen[1] - parent_origin[1]]
}
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub handle: isize,
    pub composition: bool,
    pub embedded: bool,
}
#[derive(Default)]
pub struct Events {
    pub outputs_changed: bool,
    pub shell_changed: bool,
    pub visibility_changed: bool,
    pub quit: bool,
}
/// Outputs are owned by the message thread. Join render workers before destroying them.
pub trait Platform {
    fn displays(&self) -> Result<Vec<Display>>;
    fn create_output(&mut self, display: &Display) -> Result<Target>;
    fn destroy_output(&mut self, target: Target);
    fn poll(&mut self) -> Events;
    fn hidden_reason(&self, target: Target, display: &Display) -> Option<&'static str>;
}
/// Console power notifications describe the physical console, not every output.
pub fn display_power_pause(active: Option<bool>, attached: bool, power_on: bool) -> bool {
    // Keep unknown topology awake when GDI still exposes a desktop attachment.
    !(power_on || attached || active == Some(true))
}
/// Isolate overridden homes from the user's normal daemon and instance lock.
pub fn instance_suffix() -> Result<String> {
    let Some(home) = std::env::var_os("WISPY_HOME").filter(|s| !s.is_empty()) else {
        return Ok(String::new());
    };
    instance_suffix_for_home(std::path::Path::new(&home))
}
pub fn instance_suffix_for_home(home: &std::path::Path) -> Result<String> {
    let home = std::path::absolute(home)?
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
    let hash = home.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    Ok(format!("-{hash:016x}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn display(id: u32, key: &str) -> Display {
        Display {
            id,
            key: key.into(),
            name: format!("display-{id}"),
            rect: DesktopRect {
                left: 0,
                top: 0,
                right: 16,
                bottom: 9,
            },
            size: [16, 9],
            refresh_hz: 60.,
            primary: id == 1,
        }
    }
    #[test]
    fn numeric_monitor_keys_migrate_and_survive_reordering() -> Result<()> {
        let t = tempfile::tempdir()?;
        let paths = Paths {
            config: t.path().join("config.toml"),
            library: t.path().join("library"),
            logs: t.path().join("logs"),
        };
        paths.ensure()?;
        let mut config = Config::default();
        config.set(
            "wallpaper",
            serde_json::json!({"1":"one","2":"two","4":"disconnected","stable-three":"three","all":"fallback"}),
        )?;
        config.save(&paths)?;
        let mut loaded = Config::load(&paths)?;
        assert!(loaded
            .wallpaper
            .migrate_monitors(&[display(1, "stable-one"), display(2, "stable-two")]));
        loaded.save(&paths)?;
        let loaded = Config::load(&paths)?;
        assert_eq!(
            loaded.wallpaper.for_monitor(&display(1, "stable-two").key),
            Some("two")
        );
        assert_eq!(loaded.wallpaper.for_monitor("stable-three"), Some("three"));
        assert_eq!(loaded.wallpaper.for_monitor("1"), Some("fallback"));
        assert_eq!(
            loaded.wallpaper.for_monitor("legacy-index:4"),
            Some("disconnected")
        );
        assert!(MonitorSelector::Key("stable-two".into()).matches(&display(1, "stable-two")));
        Ok(())
    }
    #[test]
    fn output_diff_uses_identity_geometry_name_and_refresh() {
        let original = display(1, "stable");
        let mut next = original.clone();
        next.id = 2;
        next.primary = false;
        assert!(original.same_output(&next));
        next.key = "other".into();
        assert!(!original.same_output(&next));
        next = original.clone();
        next.rect.left = -16;
        assert!(!original.same_output(&next));
        next = original.clone();
        next.refresh_hz = 144.;
        assert!(!original.same_output(&next));
        next = original.clone();
        next.name = "new-gdi-name".into();
        assert!(!original.same_output(&next));
    }
    #[test]
    fn display_messages_are_debounced_for_half_a_second() {
        let mut debounce = DisplayDebounce::default();
        let now = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        assert!(!debounce.poll(true, now));
        assert!(!debounce.poll(true, now + ms(400)));
        assert!(!debounce.poll(false, now + ms(899)));
        assert!(debounce.poll(false, now + ms(900)));
        assert!(!debounce.poll(false, now + ms(1500)));
    }
    #[test]
    fn reported_short_paths_have_no_verbatim_prefix() -> Result<()> {
        let t = tempfile::tempdir()?;
        let path = reported_path(t.path())?;
        assert!(path.is_absolute());
        assert!(!path.to_string_lossy().starts_with(r"\\?\"));
        assert!(path.exists());
        Ok(())
    }
    #[test]
    fn output_simplification_does_not_require_an_existing_target() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let missing = std::fs::canonicalize(temp.path())?.join("removed/library");
        let path = simplified_path(&missing);
        assert!(!path.exists());
        assert!(path.is_absolute());
        assert!(!path.to_string_lossy().starts_with(r"\\?\"));
        let long = std::path::PathBuf::from(format!(r"\\?\C:\{}", "a".repeat(260)));
        assert_eq!(simplified_path(&long), long);
        let unc = std::path::PathBuf::from(r"\\?\UNC\server\share\wallpapers");
        assert_eq!(simplified_path(&unc), unc);
        Ok(())
    }
    #[test]
    fn active_remote_display_survives_console_power_off() {
        assert!(!display_power_pause(Some(true), true, false));
        assert!(display_power_pause(Some(false), false, false));
        assert!(!display_power_pause(None, true, false));
        assert!(!display_power_pause(Some(false), false, true));
        // Two monitors can make different decisions after the same notification.
        assert_eq!(
            [
                display_power_pause(Some(false), false, false),
                display_power_pause(Some(true), true, false)
            ],
            [true, false]
        );
    }
    #[test]
    fn negative_origin_layout() {
        assert_eq!(client_origin([0, 0], [-3840, 0]), [3840, 0]);
        assert_eq!(client_origin([-3840, -1080], [-3840, -1080]), [0, 0]);
        assert_eq!(client_origin([1920, 200], [-1920, -200]), [3840, 400]);
    }
}
