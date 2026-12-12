//! Per-user portable installation. Side effects are injectable for tests.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use wispy_ipc::{ApiError, ErrorCode};
use wispy_platform::simplified_path;

const EXES: [&str; 3] = ["wispy.exe", "wispyd.exe", "wispy-settings.exe"];
const MARKER: &str = ".wispy-install.json";

struct Locations {
    prefix: PathBuf,
    data: PathBuf,
    library: PathBuf,
    isolated: bool,
}
impl Locations {
    fn discover(prefix: Option<PathBuf>, installed_cli: Option<&Path>) -> Result<Self> {
        let home = std::env::var_os("WISPY_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Self::discover_at(
            prefix,
            installed_cli,
            home,
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        )
    }
    fn discover_at(
        prefix: Option<PathBuf>,
        installed_cli: Option<&Path>,
        home: Option<PathBuf>,
        local_app_data: Option<PathBuf>,
    ) -> Result<Self> {
        let explicit = prefix.is_some();
        let default_prefix = home
            .as_ref()
            .or(local_app_data.as_ref())
            .map(|p| p.join("Programs/Wispy"));
        let prefix = prefix
            .or_else(|| {
                installed_cli
                    .filter(|p| valid_marker(p))
                    .map(Path::to_owned)
            })
            .or_else(|| default_prefix.clone())
            .context("LOCALAPPDATA missing")?;
        let prefix = std::path::absolute(prefix)?;
        let is_default = default_prefix.as_ref().is_some_and(|default| {
            std::path::absolute(default).is_ok_and(|p| p == prefix)
                || std::fs::canonicalize(default)
                    .is_ok_and(|p| std::fs::canonicalize(&prefix).is_ok_and(|actual| actual == p))
        });
        let isolated = explicit || home.is_some() || !is_default;
        let data = std::path::absolute(match home {
            Some(home) => home,
            None if isolated => {
                let mut data = prefix.as_os_str().to_owned();
                data.push(".data");
                data.into()
            }
            None => local_app_data
                .context("LOCALAPPDATA missing")?
                .join("Wispy"),
        })?;
        ensure!(
            prefix.parent().is_some() && data.parent().is_some(),
            "install paths must not be filesystem roots"
        );
        ensure!(
            !data.starts_with(&prefix),
            "data root must be outside the program folder"
        );
        Ok(Self {
            library: data.join("library"),
            prefix,
            data,
            isolated,
        })
    }
}

fn valid_marker(prefix: &Path) -> bool {
    std::fs::read(prefix.join(MARKER))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|marker| marker["product"] == "Wispy")
}

trait Backend {
    fn autostart(&mut self, exe: &Path, enabled: bool, locations: &Locations) -> Result<()>;
    fn start(&mut self, exe: &Path, locations: &Locations) -> Result<()>;
    fn stop(&mut self, locations: &Locations) -> Result<()>;
}
struct System;
impl Backend for System {
    fn autostart(&mut self, exe: &Path, enabled: bool, loc: &Locations) -> Result<()> {
        wispy_platform::autostart::set_at(exe, enabled, loc.isolated.then_some(loc.data.as_path()))
    }
    fn start(&mut self, exe: &Path, loc: &Locations) -> Result<()> {
        super::launch::detached(
            exe,
            &["--background"],
            loc.isolated.then_some(loc.data.as_path()),
        )?;
        wait_ready(std::time::Duration::from_secs(5), || {
            let request = wispy_ipc::Request {
                id: 1,
                command: wispy_ipc::Command::Status,
            };
            let reply = if loc.isolated {
                wispy_ipc::call_at_home_with_timeout(
                    &request,
                    &loc.data,
                    std::time::Duration::from_millis(250),
                )
            } else {
                wispy_ipc::call_with_timeout(&request, Some(std::time::Duration::from_millis(250)))
            };
            reply.is_ok_and(|r| r.ok)
        })
    }
    fn stop(&mut self, loc: &Locations) -> Result<()> {
        wispy_platform::processes::stop(
            &loc.prefix,
            |pids| {
                wispy_ipc::quit_processes(Some(&loc.data), pids);
                wispy_ipc::quit_processes(None, pids);
                Ok(())
            },
            std::time::Duration::from_secs(10),
        )
    }
}

fn wait_ready(timeout: std::time::Duration, mut probe: impl FnMut() -> bool) -> Result<()> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if probe() {
            return Ok(());
        }
        ensure!(
            std::time::Instant::now() < deadline,
            "installed daemon did not become ready within {} ms",
            timeout.as_millis()
        );
        std::thread::sleep(std::time::Duration::from_millis(50).min(timeout));
    }
}
pub fn execute(
    install: bool,
    prefix: Option<PathBuf>,
    purge: bool,
    no_start: bool,
) -> Result<Value> {
    let result = (|| {
        let source = std::env::current_exe()?
            .parent()
            .context("executable has no parent")?
            .to_owned();
        let mut loc = Locations::discover(prefix, (!install).then_some(source.as_path()))?;
        if loc.prefix.exists() {
            loc.prefix = std::fs::canonicalize(&loc.prefix)?;
        }
        perform(install, &source, &loc, purge, no_start, &mut System)
    })();
    result
        .map_err(|e: anyhow::Error| ApiError::new(ErrorCode::InstallError, format!("{e:#}")).into())
}

fn perform(
    install: bool,
    source: &Path,
    loc: &Locations,
    purge: bool,
    no_start: bool,
    backend: &mut impl Backend,
) -> Result<Value> {
    let daemon = loc.prefix.join("wispyd.exe");
    let mut removal = json!({});
    if install {
        for exe in EXES {
            ensure!(source.join(exe).is_file(), "{exe} must be beside wispy.exe");
        }
        if loc.prefix.exists() {
            ensure!(
                loc.prefix.join(MARKER).is_file()
                    || std::fs::read_dir(&loc.prefix)?.next().is_none(),
                "refusing to overwrite an unrecognised directory"
            );
            backend.stop(loc)?;
        }
        std::fs::create_dir_all(&loc.prefix)?;
        let prefix = std::fs::canonicalize(&loc.prefix)?;
        let source = std::fs::canonicalize(source)?;
        for exe in EXES {
            if source != prefix {
                std::fs::copy(source.join(exe), prefix.join(exe))?;
            }
        }
        std::fs::write(
            prefix.join(MARKER),
            serde_json::to_vec(&json!({"product":"Wispy","version":env!("CARGO_PKG_VERSION")}))?,
        )?;
        backend.autostart(&daemon, true, loc)?;
        if !no_start {
            backend.start(&daemon, loc)?;
        }
    } else {
        verify_removal(&loc.prefix)?;
        // Resolve and verify before any recursive deletion.
        let prefix = std::fs::canonicalize(&loc.prefix)?;
        ensure!(
            prefix.parent().is_some(),
            "refusing to remove filesystem root"
        );
        backend.stop(loc)?;
        backend.autostart(&daemon, false, loc)?;
        removal = remove_programs(&prefix, loc)?;
        if purge && loc.library.exists() {
            let library = std::fs::canonicalize(&loc.library)?;
            let data = std::fs::canonicalize(&loc.data)?;
            ensure!(
                library.parent() == Some(data.as_path()),
                "library escaped data root"
            );
            std::fs::remove_dir_all(library)?;
        }
    }
    let mut result = json!({"prefix":simplified_path(&loc.prefix),"library_root":simplified_path(&loc.library),"autostart_backend":if loc.isolated {"file"} else {"registry"},"started":install && !no_start});
    if removal["pending_removal"] == true {
        result["pending_removal"] = json!(true);
        result["result_file"] = removal["result_file"].clone();
    } else {
        result["installed"] = json!(install);
        result["pending_removal"] = json!(false);
        result["remaining_files"] = removal
            .get("remaining_files")
            .cloned()
            .unwrap_or_else(|| json!([]));
    }
    Ok(result)
}
fn verify_removal(prefix: &Path) -> Result<()> {
    ensure!(prefix.parent().is_some(), "refusing filesystem root");
    ensure!(
        prefix.is_dir(),
        "no Wispy installation found at {}",
        simplified_path(prefix).display()
    );
    if prefix.join(MARKER).is_file() {
        ensure!(
            valid_marker(prefix),
            "no Wispy installation found at {}",
            simplified_path(prefix).display()
        );
    } else {
        let entries = std::fs::read_dir(prefix)?.collect::<std::io::Result<Vec<_>>>()?;
        ensure!(
            !entries.is_empty()
                && entries
                    .iter()
                    .all(|e| e.file_type().is_ok_and(|t| t.is_file())
                        && EXES
                            .iter()
                            .any(|exe| e.file_name().eq_ignore_ascii_case(exe))),
            "no Wispy installation found at {}",
            simplified_path(prefix).display()
        );
    }
    Ok(())
}
fn remove_known(prefix: &Path, timeout: std::time::Duration) -> Result<Value> {
    verify_removal(prefix)?;
    if !prefix.join(MARKER).exists() {
        // Restore the retry marker before touching a recoverable partial tree.
        let file = std::fs::File::create(prefix.join(MARKER))?;
        serde_json::to_writer(
            &file,
            &json!({"product":"Wispy","version":env!("CARGO_PKG_VERSION")}),
        )?;
        file.sync_all()?;
    }
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let mut errors = Vec::new();
        for exe in EXES {
            match std::fs::remove_file(prefix.join(exe)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => errors.push(format!("{exe}: {e}")),
            }
        }
        if errors.is_empty() {
            break;
        }
        ensure!(
            std::time::Instant::now() < deadline,
            "could not remove executables; installation marker retained: {}",
            errors.join("; ")
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    match std::fs::remove_file(prefix.join(MARKER)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let mut remaining = std::fs::read_dir(prefix)?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<Vec<_>>>()?;
    remaining.sort();
    if remaining.is_empty() {
        std::fs::remove_dir(prefix)?;
    }
    Ok(json!({"installed":false,"pending_removal":false,"remaining_files":remaining}))
}
fn remove_programs(prefix: &Path, loc: &Locations) -> Result<Value> {
    let current = std::fs::canonicalize(std::env::current_exe()?)?;
    if current.starts_with(prefix) {
        // Run the same Rust removal logic outside the image-locked program folder.
        // The result persists even if the initiating CLI has already exited.
        std::fs::create_dir_all(&loc.data)?;
        let helper = loc
            .data
            .join(format!("uninstall-helper-{}.exe", std::process::id()));
        let result_file = loc.data.join("uninstall-result.json");
        if result_file.exists() {
            std::fs::remove_file(&result_file)?;
        }
        std::fs::copy(&current, &helper)?;
        let pid = std::process::id().to_string();
        super::launch::detached(
            &helper,
            &[
                "finish-removal",
                "--prefix",
                prefix.to_str().context("non-Unicode prefix")?,
                "--data",
                loc.data.to_str().context("non-Unicode data root")?,
                "--parent",
                &pid,
            ],
            Some(&loc.data),
        )?;
        Ok(json!({"pending_removal":true,"result_file":simplified_path(result_file)}))
    } else {
        remove_known(prefix, std::time::Duration::from_secs(5))
    }
}
/// Private helper entry point; never touches the desktop or autostart.
pub fn finish_removal(prefix: PathBuf, data: PathBuf, parent: u32) -> Result<()> {
    let data = std::fs::canonicalize(data)?;
    let prefix = std::fs::canonicalize(prefix)?;
    ensure!(
        data.parent().is_some() && !data.starts_with(&prefix),
        "unsafe removal result location"
    );
    let result = (|| -> Result<Value> {
        verify_removal(&prefix)?;
        wispy_platform::processes::wait_for_cli(parent, &prefix, std::time::Duration::from_secs(15))?;
        let loc = Locations { prefix: prefix.clone(), library:data.join("library"), data:data.clone(), isolated:true };
        System.stop(&loc)?;
        remove_known(&prefix, std::time::Duration::from_secs(5))
    })().unwrap_or_else(|e|json!({"error":ApiError::new(ErrorCode::InstallError, format!("{e:#}")),"pending_removal":false}));
    let file = std::fs::File::create(data.join("uninstall-result.json"))?;
    serde_json::to_writer(&file, &result)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn implicit_prefix_requires_a_valid_marker_and_keeps_the_right_backend() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path().join("local");
        let custom = temp.path().join("custom");
        let default = local.join("Programs/Wispy");
        std::fs::create_dir_all(&custom)?;
        std::fs::create_dir_all(&default)?;
        for marker in [
            None,
            Some(b"broken".as_slice()),
            Some(br#"{"product":"Other"}"#.as_slice()),
        ] {
            if let Some(marker) = marker {
                std::fs::write(custom.join(MARKER), marker)?;
            }
            let loc = Locations::discover_at(None, Some(&custom), None, Some(local.clone()))?;
            assert_eq!(loc.prefix, default);
            assert!(!loc.isolated);
        }
        std::fs::write(custom.join(MARKER), br#"{"product":"Wispy"}"#)?;
        let loc = Locations::discover_at(None, Some(&custom), None, Some(local.clone()))?;
        assert_eq!(loc.prefix, custom);
        assert_eq!(loc.data, temp.path().join("custom.data"));
        assert!(loc.isolated);
        let explicit = temp.path().join("explicit");
        let loc = Locations::discover_at(
            Some(explicit.clone()),
            Some(&custom),
            None,
            Some(local.clone()),
        )?;
        assert_eq!(loc.prefix, explicit);
        // Install never passes an installed CLI directory.
        let loc = Locations::discover_at(None, None, None, Some(local.clone()))?;
        assert_eq!(loc.prefix, default);
        std::fs::write(default.join(MARKER), br#"{"product":"Wispy"}"#)?;
        let loc = Locations::discover_at(None, Some(&default), None, Some(local))?;
        assert_eq!(loc.prefix, default);
        assert!(!loc.isolated);
        Ok(())
    }
    #[test]
    fn invalid_or_missing_install_never_stops_processes_or_changes_autostart() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let loc = Locations {
            prefix: temp.path().join("programs"),
            data: temp.path().join("home"),
            library: temp.path().join("home/library"),
            isolated: true,
        };
        let mut fake = Fake::default();
        for marker in [
            None,
            Some(b"broken".as_slice()),
            Some(br#"{"product":"Other"}"#.as_slice()),
        ] {
            if let Some(marker) = marker {
                std::fs::create_dir_all(&loc.prefix)?;
                std::fs::write(loc.prefix.join(MARKER), marker)?;
            }
            assert!(perform(false, temp.path(), &loc, false, true, &mut fake).is_err());
            assert!(fake.events.is_empty());
        }
        Ok(())
    }
    #[test]
    fn started_requires_a_successful_status_probe() -> Result<()> {
        let mut probes = 0;
        wait_ready(std::time::Duration::from_millis(200), || {
            probes += 1;
            probes == 3
        })?;
        assert_eq!(probes, 3);
        assert!(wait_ready(std::time::Duration::from_millis(20), || false).is_err());
        Ok(())
    }
    #[test]
    #[ignore = "fake child process, invoked by uninstall_waits_for_image_lock"]
    fn long_exiting_process() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = std::env::var_os("WISPY_TEST_LOCK").context("missing fake lock")?;
        let ready = std::env::var_os("WISPY_TEST_READY").context("missing fake ready")?;
        let _file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(lock)?;
        std::fs::write(ready, b"ready")?;
        let delay = std::env::var("WISPY_TEST_DELAY_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(750);
        std::thread::sleep(std::time::Duration::from_millis(delay));
        Ok(())
    }
    #[test]
    fn settings_timeout_does_not_terminate_a_sibling_install() -> Result<()> {
        let _guard = crate::launch::PROCESS_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use std::os::windows::process::CommandExt;
        let temp = tempfile::tempdir()?;
        let prefix = temp.path().join("programs");
        let outside = temp.path().join("programs-other");
        let home = temp.path().join("home");
        std::fs::create_dir(&prefix)?;
        std::fs::create_dir(&outside)?;
        std::fs::create_dir(&home)?;
        let lock = home.join("lock");
        std::fs::write(&lock, b"lock")?;
        for dir in [&prefix, &outside] {
            std::fs::copy(std::env::current_exe()?, dir.join("wispy-settings.exe"))?;
        }
        let spawn = |dir: &Path, ready: &Path| -> Result<std::process::Child> {
            Ok(std::process::Command::new(dir.join("wispy-settings.exe"))
                .args([
                    "--ignored",
                    "--exact",
                    "install::tests::long_exiting_process",
                ])
                .env("WISPY_HOME", &home)
                .env("WISPY_TEST_LOCK", &lock)
                .env("WISPY_TEST_READY", ready)
                .env("WISPY_TEST_DELAY_MS", "3000")
                .creation_flags(0x08000000)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?)
        };
        let ready = home.join("inside-ready");
        let other_ready = home.join("outside-ready");
        let mut inside = spawn(&prefix, &ready)?;
        let mut other = spawn(&outside, &other_ready)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !(ready.exists() && other_ready.exists()) {
            ensure!(
                std::time::Instant::now() < deadline,
                "fake settings did not start"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        wispy_platform::processes::stop(&prefix, |_| Ok(()), std::time::Duration::from_millis(75))?;
        assert!(!inside.wait()?.success());
        assert!(
            other.try_wait()?.is_none(),
            "sibling install was terminated"
        );
        assert!(other.wait()?.success());
        Ok(())
    }
    #[test]
    fn uninstall_waits_for_image_lock_even_without_home_or_pipe() -> Result<()> {
        let _guard = crate::launch::PROCESS_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use std::os::windows::process::CommandExt;
        let temp = tempfile::tempdir()?;
        let prefix = temp.path().join("programs");
        let data = temp.path().join("home");
        std::fs::create_dir(&prefix)?;
        std::fs::create_dir(&data)?;
        for exe in EXES {
            std::fs::write(prefix.join(exe), b"fake")?;
        }
        std::fs::copy(std::env::current_exe()?, prefix.join("wispyd.exe"))?;
        std::fs::write(prefix.join(MARKER), br#"{"product":"Wispy"}"#)?;
        let loc = Locations {
            library: data.join("library"),
            prefix: prefix.clone(),
            data: data.clone(),
            isolated: true,
        };
        let ready = data.join("ready");
        let mut child = std::process::Command::new(prefix.join("wispyd.exe"))
            .args([
                "--ignored",
                "--exact",
                "install::tests::long_exiting_process",
            ])
            // This is a test harness, not a daemon: exercise image-based discovery
            // of the no-WISPY_HOME case without opening a desktop or registry.
            .env_remove("WISPY_HOME")
            .env("WISPY_TEST_LOCK", prefix.join("wispy-settings.exe"))
            .env("WISPY_TEST_READY", &ready)
            .creation_flags(0x08000000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ready.exists() {
            ensure!(
                std::time::Instant::now() < deadline,
                "fake child did not start"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let start = std::time::Instant::now();
        let result = perform(false, temp.path(), &loc, false, true, &mut System)?;
        assert!(start.elapsed() >= std::time::Duration::from_millis(400));
        assert!(child.wait()?.success());
        assert_eq!(result["pending_removal"], false);
        assert!(!prefix.exists());
        Ok(())
    }
    #[test]
    fn partial_removal_retry_and_locked_exe_preserve_marker() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = tempfile::tempdir()?;
        let prefix = temp.path().join("programs");
        std::fs::create_dir(&prefix)?;
        std::fs::write(prefix.join("wispyd.exe"), b"partial")?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(prefix.join("wispyd.exe"))?;
        assert!(remove_known(&prefix, std::time::Duration::from_millis(75)).is_err());
        assert!(prefix.join(MARKER).exists());
        drop(file);
        remove_known(&prefix, std::time::Duration::from_secs(1))?;
        assert!(!prefix.exists());
        std::fs::create_dir(&prefix)?;
        std::fs::write(prefix.join("wispy.exe"), b"unmarked partial")?;
        remove_known(&prefix, std::time::Duration::from_secs(1))?;
        assert!(!prefix.exists());
        Ok(())
    }
    #[derive(Default)]
    struct Fake {
        events: Vec<&'static str>,
    }
    impl Backend for Fake {
        fn autostart(&mut self, _: &Path, enabled: bool, _: &Locations) -> Result<()> {
            self.events.push(if enabled { "enable" } else { "disable" });
            Ok(())
        }
        fn start(&mut self, _: &Path, _: &Locations) -> Result<()> {
            self.events.push("start");
            Ok(())
        }
        fn stop(&mut self, _: &Locations) -> Result<()> {
            self.events.push("stop");
            Ok(())
        }
    }
    #[test]
    fn isolated_install_uninstall_preserves_library_and_purge_removes_it() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("source");
        std::fs::create_dir(&source)?;
        for exe in EXES {
            std::fs::write(source.join(exe), b"fake executable")?;
        }
        let loc = Locations {
            prefix: temp.path().join("programs"),
            data: temp.path().join("home"),
            library: temp.path().join("home/library"),
            isolated: true,
        };
        std::fs::create_dir_all(&loc.library)?;
        std::fs::write(loc.library.join("keep"), b"wallpaper")?;
        let mut fake = Fake::default();
        perform(true, &source, &loc, false, false, &mut fake)?;
        assert!(EXES.iter().all(|exe| loc.prefix.join(exe).is_file()));
        perform(false, &source, &loc, false, false, &mut fake)?;
        assert!(!loc.prefix.exists());
        assert!(loc.library.join("keep").exists());
        assert_eq!(fake.events, ["enable", "start", "stop", "disable"]);
        perform(true, &source, &loc, false, true, &mut fake)?;
        perform(false, &source, &loc, true, true, &mut fake)?;
        assert!(!loc.library.exists());
        Ok(())
    }
    #[test]
    fn uninstall_preserves_unknown_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("source");
        std::fs::create_dir(&source)?;
        for exe in EXES {
            std::fs::write(source.join(exe), b"fake")?;
        }
        let loc = Locations {
            prefix: temp.path().join("programs"),
            data: temp.path().join("home"),
            library: temp.path().join("home/library"),
            isolated: true,
        };
        perform(true, &source, &loc, false, true, &mut Fake::default())?;
        std::fs::write(loc.prefix.join("keep.txt"), b"user data")?;
        let result = perform(false, &source, &loc, false, true, &mut Fake::default())?;
        assert!(
            loc.prefix.join("keep.txt").exists(),
            "uninstall deleted user data"
        );
        assert_eq!(result["remaining_files"], json!(["keep.txt"]));
        Ok(())
    }
    #[test]
    fn refuses_unmarked_prefix() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let loc = Locations {
            prefix: temp.path().to_owned(),
            data: temp.path().join("data"),
            library: temp.path().join("data/library"),
            isolated: true,
        };
        assert!(perform(false, temp.path(), &loc, true, false, &mut Fake::default()).is_err());
        assert!(temp.path().exists());
        Ok(())
    }
}
