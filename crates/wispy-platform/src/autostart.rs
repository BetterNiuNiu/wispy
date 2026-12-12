//! One ownership check shared by the registry, isolated file backend and tests.
use anyhow::Result;
use std::path::{Path, PathBuf};

pub trait Backend {
    fn read(&self) -> Result<Option<String>>;
    fn write(&mut self, command: Option<&str>) -> Result<()>;
}
fn command(exe: &Path) -> String {
    format!("\"{}\" --background", exe.display())
}
fn owns(stored: &str, exe: &Path) -> bool {
    // Only our exact command, including its executable, belongs to this install.
    let normalize = |s: &str| {
        s.trim()
            .replace(r"\\?\", "")
            .replace('/', "\\")
            .to_lowercase()
    };
    normalize(stored) == normalize(&command(exe))
}
pub fn is_enabled_with(backend: &impl Backend, exe: &Path) -> Result<bool> {
    Ok(backend.read()?.is_some_and(|stored| owns(&stored, exe)))
}
pub fn set_with(backend: &mut impl Backend, exe: &Path, enabled: bool) -> Result<()> {
    if enabled {
        backend.write(Some(&command(exe)))
    } else if is_enabled_with(backend, exe)? {
        backend.write(None)
    } else {
        Ok(())
    }
}
struct FileBackend(PathBuf);
impl Backend for FileBackend {
    fn read(&self) -> Result<Option<String>> {
        if !self.0.exists() {
            return Ok(None);
        }
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&self.0)?)?;
        Ok(v["executable"].as_str().map(|exe| command(Path::new(exe))))
    }
    fn write(&mut self, value: Option<&str>) -> Result<()> {
        if let Some(value) = value {
            std::fs::create_dir_all(self.0.parent().unwrap())?;
            let exe = value
                .strip_prefix('"')
                .unwrap()
                .strip_suffix("\" --background")
                .unwrap();
            std::fs::write(
                &self.0,
                serde_json::to_vec(&serde_json::json!({"executable":exe}))?,
            )?;
        } else if self.0.exists() {
            std::fs::remove_file(&self.0)?;
        }
        Ok(())
    }
}
fn home() -> Option<PathBuf> {
    std::env::var_os("WISPY_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}
pub fn set_at(exe: &Path, enabled: bool, home: Option<&Path>) -> Result<()> {
    if let Some(home) = home {
        return set_with(&mut FileBackend(home.join("autostart.json")), exe, enabled);
    }
    #[cfg(windows)]
    {
        set_with(&mut registry::Registry, exe, enabled)
    }
    #[cfg(not(windows))]
    {
        anyhow::bail!("autostart requires Windows")
    }
}
pub fn enable(exe: &Path) -> Result<()> {
    set_at(exe, true, home().as_deref())
}
pub fn disable(exe: &Path) -> Result<()> {
    set_at(exe, false, home().as_deref())
}
pub fn is_enabled(exe: &Path) -> Result<bool> {
    if let Some(home) = home() {
        return is_enabled_with(&FileBackend(home.join("autostart.json")), exe);
    }
    #[cfg(windows)]
    {
        is_enabled_with(&registry::Registry, exe)
    }
    #[cfg(not(windows))]
    {
        anyhow::bail!("autostart requires Windows")
    }
}
#[cfg(windows)]
mod registry {
    use super::*;
    use windows::{
        core::{w, PCWSTR},
        Win32::{Foundation::*, System::Registry::*},
    };
    const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    pub struct Registry;
    impl Backend for Registry {
        fn read(&self) -> Result<Option<String>> {
            unsafe {
                let mut bytes = 0;
                let r = RegGetValueW(
                    HKEY_CURRENT_USER,
                    RUN,
                    w!("Wispy"),
                    RRF_RT_REG_SZ,
                    None,
                    None,
                    Some(&mut bytes),
                );
                if r == ERROR_FILE_NOT_FOUND {
                    return Ok(None);
                }
                r.ok()?;
                anyhow::ensure!(bytes <= 65536, "autostart command size limit");
                let mut data = vec![0u16; (bytes as usize).div_ceil(2)];
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    RUN,
                    w!("Wispy"),
                    RRF_RT_REG_SZ,
                    None,
                    Some(data.as_mut_ptr().cast()),
                    Some(&mut bytes),
                )
                .ok()?;
                Ok(Some(
                    String::from_utf16_lossy(&data[..bytes as usize / 2])
                        .trim_end_matches('\0')
                        .into(),
                ))
            }
        }
        fn write(&mut self, command: Option<&str>) -> Result<()> {
            unsafe {
                let mut key = HKEY::default();
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    RUN,
                    Some(0),
                    None,
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    None,
                    &mut key,
                    None,
                )
                .ok()?;
                let result = if let Some(command) = command {
                    let data: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
                    RegSetValueExW(
                        key,
                        w!("Wispy"),
                        Some(0),
                        REG_SZ,
                        Some(std::slice::from_raw_parts(
                            data.as_ptr().cast(),
                            data.len() * 2,
                        )),
                    )
                    .ok()
                } else {
                    let r = RegDeleteValueW(key, w!("Wispy"));
                    if r == ERROR_FILE_NOT_FOUND {
                        Ok(())
                    } else {
                        r.ok()
                    }
                };
                let _ = RegCloseKey(key);
                result?;
                Ok(())
            }
        }
    }
    #[test]
    #[ignore = "real HKCU Run key must never be mutated by automated tests"]
    fn real_registry() -> Result<()> {
        Registry.read().map(|_| ())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Fake {
        value: Option<String>,
        writes: usize,
    }
    impl Backend for Fake {
        fn read(&self) -> Result<Option<String>> {
            Ok(self.value.clone())
        }
        fn write(&mut self, command: Option<&str>) -> Result<()> {
            self.value = command.map(str::to_owned);
            self.writes += 1;
            Ok(())
        }
    }
    #[test]
    fn only_our_executable_is_enabled_or_disabled() -> Result<()> {
        let expected = Path::new(r"X:\test\wispyd.exe");
        let mut fake = Fake {
            value: Some(command(Path::new(r"X:\other\wispyd.exe"))),
            writes: 0,
        };
        assert!(!is_enabled_with(&fake, expected)?);
        set_with(&mut fake, expected, false)?;
        assert_eq!(fake.writes, 0);
        set_with(&mut fake, expected, true)?;
        assert!(is_enabled_with(&fake, expected)?);
        set_with(&mut fake, expected, false)?;
        assert!(fake.value.is_none());
        Ok(())
    }
    #[test]
    fn isolated_file_backend_preserves_other_install() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ours = temp.path().join("wispyd.exe");
        let other = temp.path().join("other/wispyd.exe");
        set_at(&ours, true, Some(temp.path()))?;
        let mut file = FileBackend(temp.path().join("autostart.json"));
        assert!(is_enabled_with(&file, &ours)?);
        set_with(&mut file, &other, false)?;
        assert!(is_enabled_with(&file, &ours)?);
        set_at(&ours, false, Some(temp.path()))?;
        assert!(!file.0.exists());
        Ok(())
    }
}
