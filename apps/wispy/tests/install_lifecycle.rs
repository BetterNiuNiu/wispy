//! Real CLI/helper removal, using fake executable payloads and isolated storage.
use serde_json::Value;
use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn deferred_removal(
    unknown: bool,
    explicit_prefix: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let prefix = temp.path().join("programs");
    let home = temp.path().join("home");
    std::fs::create_dir(&prefix)?;
    std::fs::create_dir(&home)?;
    std::fs::copy(env!("CARGO_BIN_EXE_wispy"), prefix.join("wispy.exe"))?;
    for exe in ["wispyd.exe", "wispy-settings.exe"] {
        std::fs::write(prefix.join(exe), b"fake")?;
    }
    std::fs::write(
        prefix.join(".wispy-install.json"),
        br#"{"product":"Wispy"}"#,
    )?;
    if unknown {
        std::fs::write(prefix.join("keep.txt"), b"user data")?;
    }
    let mut command = Command::new(prefix.join("wispy.exe"));
    command
        .env("WISPY_HOME", &home)
        .args(["--no-start", "uninstall"]);
    if explicit_prefix {
        command.arg("--prefix").arg(&prefix);
    }
    let output = command.output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let response: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(response["pending_removal"], true);
    assert!(response.get("installed").is_none());
    assert_normal_paths(&response);
    let result_file = Path::new(response["result_file"].as_str().unwrap());
    let deadline = Instant::now() + Duration::from_secs(20);
    let result: Value = loop {
        if let Ok(bytes) = std::fs::read(result_file) {
            if let Ok(value) = serde_json::from_slice(&bytes) {
                break value;
            }
        }
        assert!(Instant::now() < deadline, "helper result missing");
        std::thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(result["installed"], false, "{result}");
    assert_eq!(result["pending_removal"], false);
    assert_eq!(prefix.exists(), unknown);
    if unknown {
        assert_eq!(result["remaining_files"], serde_json::json!(["keep.txt"]));
        assert_eq!(std::fs::read(prefix.join("keep.txt"))?, b"user data");
    }
    std::thread::sleep(Duration::from_millis(50));
    Ok(())
}
#[test]
fn self_removal_reports_pending_then_persists_success() -> Result<(), Box<dyn std::error::Error>> {
    deferred_removal(false, true)
}
#[test]
fn self_removal_preserves_unknown_files() -> Result<(), Box<dyn std::error::Error>> {
    deferred_removal(true, true)
}

fn assert_normal_paths(response: &Value) {
    for key in ["prefix", "library_root", "result_file"] {
        if let Some(path) = response.get(key).and_then(Value::as_str) {
            assert!(Path::new(path).is_absolute(), "{key}: {path}");
            assert!(!path.starts_with(r"\\?\"), "{key}: {path}");
        }
    }
}

#[test]
fn no_prefix_removes_the_running_nondefault_install() -> Result<(), Box<dyn std::error::Error>> {
    deferred_removal(false, false)
}

#[test]
fn no_installation_is_reported_clearly() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let output = Command::new(env!("CARGO_BIN_EXE_wispy"))
        .env("WISPY_HOME", &home)
        .args(["--no-start", "uninstall"])
        .output()?;
    assert_eq!(output.status.code(), Some(1));
    let response: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(response["error"]["code"], "install_error");
    let message = response["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("no Wispy installation found at"),
        "{message}"
    );
    assert!(message.contains("Programs"), "{message}");
    assert!(!home.exists());
    Ok(())
}

#[test]
fn unmarked_cli_falls_back_to_the_default_install() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    let home = temp.path().join("home");
    let prefix = home.join("Programs/Wispy");
    std::fs::create_dir(&source)?;
    std::fs::copy(env!("CARGO_BIN_EXE_wispy"), source.join("wispy.exe"))?;
    std::fs::create_dir_all(&prefix)?;
    std::fs::write(
        prefix.join(".wispy-install.json"),
        br#"{"product":"Wispy"}"#,
    )?;
    let output = Command::new(source.join("wispy.exe"))
        .env("WISPY_HOME", &home)
        .args(["--no-start", "uninstall"])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let response: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(response["installed"], false);
    assert_normal_paths(&response);
    assert!(!prefix.exists());
    assert!(source.join("wispy.exe").exists());
    Ok(())
}

#[test]
fn install_and_immediate_uninstall_report_normal_paths() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    let prefix = temp.path().join("programs");
    let home = temp.path().join("home");
    std::fs::create_dir(&source)?;
    std::fs::copy(env!("CARGO_BIN_EXE_wispy"), source.join("wispy.exe"))?;
    for exe in ["wispyd.exe", "wispy-settings.exe"] {
        std::fs::write(source.join(exe), b"fake")?;
    }
    for action in ["install", "uninstall"] {
        let output = Command::new(source.join("wispy.exe"))
            .env("WISPY_HOME", &home)
            .args(["--no-start", action, "--prefix"])
            .arg(&prefix)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let response: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(response["installed"], action == "install");
        assert_normal_paths(&response);
    }
    assert!(!prefix.exists());
    Ok(())
}
#[test]
fn deferred_failure_is_recorded_and_the_marker_allows_retry(
) -> Result<(), Box<dyn std::error::Error>> {
    use std::os::windows::fs::OpenOptionsExt;
    let temp = tempfile::tempdir()?;
    let prefix = temp.path().join("programs");
    let home = temp.path().join("home");
    std::fs::create_dir(&prefix)?;
    std::fs::create_dir(&home)?;
    std::fs::copy(env!("CARGO_BIN_EXE_wispy"), prefix.join("wispy.exe"))?;
    std::fs::write(prefix.join("wispyd.exe"), b"locked")?;
    std::fs::write(
        prefix.join(".wispy-install.json"),
        br#"{"product":"Wispy"}"#,
    )?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(prefix.join("wispyd.exe"))?;
    let output = Command::new(prefix.join("wispy.exe"))
        .env("WISPY_HOME", &home)
        .args(["--no-start", "uninstall", "--prefix"])
        .arg(&prefix)
        .output()?;
    assert!(output.status.success());
    let result_file = home.join("uninstall-result.json");
    let deadline = Instant::now() + Duration::from_secs(15);
    let result: Value = loop {
        if let Ok(bytes) = std::fs::read(&result_file) {
            if let Ok(value) = serde_json::from_slice(&bytes) {
                break value;
            }
        }
        assert!(
            Instant::now() < deadline,
            "helper did not record its failure"
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(result["error"]["code"], "install_error");
    assert!(prefix.join(".wispy-install.json").exists());
    drop(lock);
    let retry = Command::new(env!("CARGO_BIN_EXE_wispy"))
        .env("WISPY_HOME", &home)
        .args(["--no-start", "uninstall", "--prefix"])
        .arg(&prefix)
        .output()?;
    assert!(
        retry.status.success(),
        "{}",
        String::from_utf8_lossy(&retry.stdout)
    );
    assert!(!prefix.exists());
    Ok(())
}
