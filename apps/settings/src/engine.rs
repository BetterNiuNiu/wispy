// Talks to the engine only through the `wispy` command-line tool.
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Every call runs `wispy.exe` directly (never through a shell) with an
// allow-listed subcommand and validated arguments, and parses its JSON stdout.

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    hash::{Hash, Hasher},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// Error codes the web side recognises and turns into friendly states.
const CLI_MISSING: &str = "CLI_MISSING";

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct EngineError {
    code: String,
    message: String,
}
impl From<String> for EngineError {
    fn from(message: String) -> Self {
        Self {
            code: if message == CLI_MISSING {
                "cli_missing"
            } else {
                "invalid_request"
            }
            .into(),
            message,
        }
    }
}
impl From<&str> for EngineError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

const SHORT: Duration = Duration::from_secs(20);
const LONG: Duration = Duration::from_secs(180);
const MAX_OUTPUT: usize = 4 << 20;
const MAX_PREVIEW_BYTES: u64 = 16 << 20;

/// Operations the window may ask for. Anything else is rejected by serde.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Status,
    Displays,
    List,
    Import {
        path: String,
        #[serde(default)]
        apply: bool,
    },
    Apply {
        id: String,
        monitor: Option<MonitorSelector>,
    },
    Remove {
        id: String,
    },
    Pause,
    Resume,
    SetFpsCap {
        value: u32,
    },
    SetPauseWhenHidden {
        value: bool,
    },
    Autostart {
        enabled: Option<bool>,
    },
    DaemonStart,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum MonitorSelector {
    Id(u32),
    Key(String),
}

impl Op {
    fn into_args(self) -> Result<(Vec<OsString>, Duration), String> {
        let a = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();
        Ok(match self {
            Op::Status => (a(&["status"]), SHORT),
            Op::Displays => (a(&["displays"]), SHORT),
            Op::List => (a(&["list"]), SHORT),
            Op::Import { path, apply } => {
                let path = import_path(&path)?;
                let mut args = vec![OsString::from("import"), path.into_os_string()];
                if apply {
                    args.push("--apply".into());
                }
                (args, LONG)
            }
            Op::Apply { id, monitor } => {
                check_id(&id)?;
                let mut args = a(&["apply", &id]);
                if let Some(m) = monitor {
                    let m = match m {
                        MonitorSelector::Id(id) if id > 0 && id <= 64 => id.to_string(),
                        MonitorSelector::Key(key)
                            if !key.is_empty()
                                && key.len() <= 1024
                                && !key.chars().any(char::is_control) =>
                        {
                            key
                        }
                        _ => return Err("invalid monitor".into()),
                    };
                    args.push("--monitor".into());
                    args.push(m.to_string().into());
                }
                (args, LONG)
            }
            Op::Remove { id } => {
                check_id(&id)?;
                (a(&["remove", &id]), SHORT)
            }
            Op::Pause => (a(&["pause"]), SHORT),
            Op::Resume => (a(&["resume"]), SHORT),
            Op::SetFpsCap { value } => {
                if !matches!(value, 0 | 30 | 60 | 120 | 144) {
                    return Err("不支持的帧率上限".into());
                }
                (a(&["set", "fps_cap", &value.to_string()]), LONG)
            }
            Op::SetPauseWhenHidden { value } => (
                a(&[
                    "set",
                    "pause_when_hidden",
                    if value { "true" } else { "false" },
                ]),
                SHORT,
            ),
            Op::Autostart { enabled } => (
                a(&[
                    "autostart",
                    match enabled {
                        Some(true) => "on",
                        Some(false) => "off",
                        None => "status",
                    },
                ]),
                SHORT,
            ),
            Op::DaemonStart => (a(&["daemon", "start"]), SHORT),
        })
    }
}

#[tauri::command]
pub async fn engine(app: tauri::AppHandle, op: Op) -> Result<Value, EngineError> {
    let removal = match &op {
        Op::Remove { id } => Some((id.clone(), cache_dir(&app)?)),
        _ => None,
    };
    tauri::async_runtime::spawn_blocking(move || {
        if let Some((id, cache)) = removal {
            invalidate_thumbnails(&cache, &id)?;
        }
        execute(op)
    })
    .await
    .map_err(|e| EngineError {
        code: "internal_error".into(),
        message: e.to_string(),
    })?
}

/// What the window needs before its first engine call.
#[tauri::command]
pub async fn environment() -> Result<Value, String> {
    blocking(|| {
        Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "cli": cli_path().is_ok(),
            "engine": execute(Op::Status).is_ok(),
        }))
    })
    .await
}

/// Returns a wallpaper's preview as a data URL. Uses the package's own preview
/// image when it has one, otherwise renders a still frame once and caches it.
#[tauri::command]
pub async fn thumbnail(
    app: tauri::AppHandle,
    id: String,
    package: String,
    preview: Option<String>,
) -> Result<String, String> {
    let cache = cache_dir(&app)?;
    blocking(move || load_thumbnail(&id, &package, preview.as_deref(), &cache)).await
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

fn execute(op: Op) -> Result<Value, EngineError> {
    let starting = matches!(op, Op::DaemonStart);
    let (mut args, timeout) = op.into_args()?;
    if !starting {
        args.insert(0, "--no-start".into());
    }
    let out = run(args, timeout)?;
    let text = out.trim();
    if text.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).map_err(|_| EngineError {
        code: "ipc_error".into(),
        message: "无法解析引擎返回的数据".into(),
    })
}

fn cli_path() -> Result<PathBuf, String> {
    let path = match std::env::var_os("WISPY_CLI") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("wispy.exe"),
    };
    if path.is_file() {
        Ok(path)
    } else {
        Err(CLI_MISSING.into())
    }
}

fn run(args: Vec<OsString>, timeout: Duration) -> Result<String, EngineError> {
    let mut cmd = Command::new(cli_path()?);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法运行 wispy.exe：{e}"))?;
    let stdout = collect(child.stdout.take());
    let stderr = collect(child.stderr.take());
    let end = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(15)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("引擎没有及时响应，请稍后再试".into());
            }
            Err(e) => return Err(e.to_string().into()),
        }
    };
    let stdout = drain(stdout);
    if status.success() {
        return Ok(stdout);
    }
    let message = drain(stderr);
    if let Ok(value) = serde_json::from_str::<Value>(&stdout) {
        if let Some(error) = value
            .get("error")
            .and_then(|v| serde_json::from_value::<EngineError>(v.clone()).ok())
        {
            return Err(error);
        }
    }
    Err(EngineError {
        code: "ipc_error".into(),
        message: if message.trim().is_empty() {
            format!("wispy.exe 返回了错误（{status}）")
        } else {
            message.trim().into()
        },
    })
}

/// Drain bounded output concurrently so a full pipe cannot block the CLI.
fn collect(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        std::thread::spawn(move || {
            let mut total = 0;
            let mut buf = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 || total + n > MAX_OUTPUT || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
                total += n;
            }
        });
    }
    rx
}

fn drain(rx: mpsc::Receiver<Vec<u8>>) -> String {
    let mut bytes = Vec::new();
    while let Ok(chunk) = rx.recv() {
        bytes.extend(chunk);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn check_id(id: &str) -> Result<(), String> {
    let ok = !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'));
    if ok {
        Ok(())
    } else {
        Err("壁纸 ID 无效".into())
    }
}

fn import_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() || raw.len() > 4096 || raw.contains('\0') {
        return Err("路径无效".into());
    }
    let path = std::fs::canonicalize(raw).map_err(|_| "找不到这个文件或文件夹".to_string())?;
    let wisp = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wisp"));
    if path.is_dir() {
        if !path.join("manifest.json").is_file() {
            return Err("这个文件夹里没有 manifest.json，不是 Wispy 壁纸".into());
        }
    } else if !(path.is_file() && wisp) {
        return Err("只能导入壁纸文件夹或 .wisp 文件".into());
    }
    Ok(path)
}

fn wispy_home() -> Option<PathBuf> {
    std::env::var_os("WISPY_HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn cache_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    use tauri::Manager;
    let dir = match wispy_home() {
        Some(home) => home.join("settings-cache"),
        None => app.path().app_cache_dir().map_err(|e| e.to_string())?,
    };
    Ok(dir.join("previews"))
}

fn load_thumbnail(
    id: &str,
    package: &str,
    preview: Option<&str>,
    cache: &Path,
) -> Result<String, String> {
    check_id(id)?;
    let status = run(vec!["--no-start".into(), "status".into()], SHORT).map_err(|e| e.message)?;
    let status: Value =
        serde_json::from_str(&status).map_err(|e| format!("invalid status: {e}"))?;
    let library = std::fs::canonicalize(
        status["library_root"]
            .as_str()
            .ok_or("missing library_root")?,
    )
    .map_err(|e| e.to_string())?;
    let root = std::fs::canonicalize(package).map_err(|_| "壁纸不存在".to_string())?;
    if root.parent() != Some(library.as_path())
        || root.file_name().and_then(|s| s.to_str()) != Some(id)
    {
        return Err("invalid library path".into());
    }
    if let Some(name) = preview {
        if let Ok(file) = std::fs::canonicalize(name) {
            if file.starts_with(&root) && file.is_file() {
                return data_url(&file);
            }
        }
    }
    std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let out = thumbnail_path(cache, id, &root)?;
    if !out.is_file() {
        let args = vec![
            OsString::from("preview"),
            root.into_os_string(),
            "--out".into(),
            out.clone().into_os_string(),
            "--size".into(),
            "640x360".into(),
            "--time".into(),
            "2".into(),
        ];
        run(args, Duration::from_secs(60)).map_err(|e| e.message)?;
    }
    data_url(&out)
}

fn thumbnail_path(cache: &Path, id: &str, root: &Path) -> Result<PathBuf, String> {
    check_id(id)?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for file in ["manifest.json", "scene.json"] {
        std::fs::read(root.join(file))
            .map_err(|e| e.to_string())?
            .hash(&mut hash);
    }
    Ok(cache.join(format!("{id}-{:016x}.png", hash.finish())))
}
fn invalidate_thumbnails(cache: &Path, id: &str) -> Result<(), String> {
    check_id(id)?;
    if !cache.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(cache).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let matches = name == format!("{id}.png")
            || name
                .strip_prefix(&format!("{id}-"))
                .and_then(|s| s.strip_suffix(".png"))
                .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        if matches && entry.file_type().map_err(|e| e.to_string())?.is_file() {
            std::fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn data_url(file: &Path) -> Result<String, String> {
    let mime = match file
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("webp") => "image/webp",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        _ => return Err("不支持的预览图格式".into()),
    };
    let size = std::fs::metadata(file).map_err(|e| e.to_string())?.len();
    if size > MAX_PREVIEW_BYTES {
        return Err("预览图过大".into());
    }
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thumbnails_track_content_and_remove_only_matching_id(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("package");
        let cache = temp.path().join("cache");
        std::fs::create_dir(&root)?;
        std::fs::create_dir(&cache)?;
        std::fs::write(root.join("manifest.json"), b"first")?;
        std::fs::write(root.join("scene.json"), b"scene")?;
        let first = thumbnail_path(&cache, "sample", &root).unwrap();
        std::fs::write(&first, b"cached")?;
        std::fs::write(root.join("manifest.json"), b"other")?;
        let second = thumbnail_path(&cache, "sample", &root).unwrap();
        assert_ne!(first, second);
        std::fs::write(&second, b"new cached")?;
        let other = cache.join("sample-other-0000000000000000.png");
        std::fs::write(&other, b"keep")?;
        invalidate_thumbnails(&cache, "sample").unwrap();
        assert!(!first.exists() && !second.exists());
        assert!(other.exists());
        Ok(())
    }
    #[test]
    fn apply_accepts_stable_keys_and_legacy_numeric_labels() {
        for monitor in [json!(2), json!(r"\\?\DISPLAY#test")] {
            let op: Op =
                serde_json::from_value(json!({"op":"apply","id":"sample","monitor":monitor}))
                    .unwrap();
            let (args, _) = op.into_args().unwrap();
            assert_eq!(args[2], "--monitor");
        }
        for monitor in [json!(0), json!(""), json!("a\n")] {
            let op: Op =
                serde_json::from_value(json!({"op":"apply","id":"sample","monitor":monitor}))
                    .unwrap();
            assert!(op.into_args().is_err());
        }
    }

    #[test]
    fn ids_are_slugs() {
        assert!(check_id("aurora-01_b").is_ok());
        for bad in ["", "Aurora", "a b", "../x", "a/b", "a;b", &"x".repeat(81)] {
            assert!(check_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unknown_ops_are_rejected() {
        let parse = |s: &str| serde_json::from_str::<Op>(s);
        assert!(parse(r#"{"op":"status"}"#).is_ok());
        assert!(parse(r#"{"op":"quit"}"#).is_err());
        assert!(parse(r#"{"op":"bench"}"#).is_err());
        let fps = parse(r#"{"op":"set_fps_cap","value":75}"#).unwrap();
        assert!(fps.into_args().is_err());
        let apply = parse(r#"{"op":"apply","id":"x y","monitor":null}"#).unwrap();
        assert!(apply.into_args().is_err());
    }
}
