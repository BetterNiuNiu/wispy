use serde_json::Value;
use std::{
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

#[test]
fn missing_daemon_json_and_ipc_codes() {
    let home = tempfile::tempdir().unwrap();
    // This integration test binary has one test; its named pipe is isolated from
    // every real daemon. It never launches a daemon or touches autostart.
    std::env::set_var("WISPY_HOME", home.path());
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_wispy"))
            .env("WISPY_HOME", home.path())
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        vec!["status"],
        vec!["list"],
        vec!["displays"],
        vec!["get", "fps_cap"],
        vec!["bench"],
        vec!["pause"],
        vec!["resume"],
        vec!["remove", "sample"],
        vec!["--no-start", "daemon", "start"],
        vec!["apply", "sample", "--no-start"],
    ] {
        let out = invoke(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {:?}", out);
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["error"]["code"], "daemon_not_running");
        assert!(out.stderr.is_empty());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let server = std::thread::spawn(move || {
        wispy_ipc::serve(server_stop, |request| {
            wispy_ipc::Response::failure(
                request.id,
                wispy_ipc::ErrorCode::WallpaperNotFound,
                "arbitrary localized message",
            )
        })
        .unwrap()
    });
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let out = loop {
        let out = invoke(&["--no-start", "apply", "missing"]);
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        if value["error"]["code"] != "daemon_not_running" {
            break out;
        }
        assert!(std::time::Instant::now() < end, "fake IPC server not ready");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let other = wispy_ipc::call_at_home(
        &wispy_ipc::Request {
            id: 2,
            command: wispy_ipc::Command::Status,
        },
        &home.path().join("another-home"),
    )
    .unwrap_err();
    assert_eq!(
        other.downcast_ref::<wispy_ipc::ApiError>().unwrap().code,
        wispy_ipc::ErrorCode::DaemonNotRunning
    );
    stop.store(true, Ordering::Release);
    server.join().unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(value["error"]["code"], "wallpaper_not_found");
    assert_eq!(value["error"]["message"], "arbitrary localized message");
}
