#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(not(windows))]
compile_error!("M1 supports Windows only");
mod logging;
mod output;
mod tray;
use anyhow::{ensure, Context, Result};
use clap::Parser;
use output::Output;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
use wispy_ipc::{ApiError, Command, ErrorCode, Request, Response};
use wispy_platform::{
    autostart, Config, Paths, Platform, SingleInstance, Wallpaper, WindowsPlatform,
};
#[derive(Parser)]
#[command(version, about = "Wispy desktop wallpaper daemon")]
struct Args {
    #[arg(long)]
    background: bool,
    #[arg(long)]
    foreground_log: bool,
    #[arg(long,value_parser=seconds)]
    duration: Option<f64>,
}
fn seconds(s: &str) -> std::result::Result<f64, String> {
    let n: f64 = s.parse().map_err(|_| "expected seconds")?;
    if n.is_finite() && n > 0. && n <= 86400. {
        Ok(n)
    } else {
        Err("duration must be (0,86400]".into())
    }
}
fn acquire_instance<T>(
    mut acquire: impl FnMut() -> Result<Option<T>>,
    timeout: Duration,
) -> Result<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(instance) = acquire()? {
            return Ok(instance);
        }
        if Instant::now() >= deadline {
            log::error!(
                "single-instance mutex still held after {} ms",
                timeout.as_millis()
            );
            anyhow::bail!(
                "single-instance mutex still held after {} ms",
                timeout.as_millis()
            );
        }
        std::thread::sleep(Duration::from_millis(50).min(timeout));
    }
}
enum InternalCommand {
    Engine(Command),
    OpenLibrary,
}
struct Envelope {
    request: Request,
    reply: mpsc::SyncSender<Response>,
}
struct Benchmark {
    id: u64,
    reply: mpsc::SyncSender<Response>,
    start: Instant,
    end: Instant,
    frames: Vec<u64>,
    generation: u64,
    cpu_start: Option<wispy_platform::stats::ProcessUsage>,
    warmup_until: Option<Instant>,
    seconds: f64,
}
#[derive(serde::Serialize)]
struct LibraryEntry {
    #[serde(flatten)]
    manifest: wispy_scene::Manifest,
    fits: Vec<String>,
    path: std::path::PathBuf,
    preview_path: Option<std::path::PathBuf>,
}
impl std::ops::Deref for LibraryEntry {
    type Target = wispy_scene::Manifest;
    fn deref(&self) -> &Self::Target {
        &self.manifest
    }
}
struct Runtime<P: Platform> {
    platform: P,
    paths: Paths,
    config: Config,
    outputs: Vec<Output>,
    gpu: Option<Arc<wispy_render::Gpu>>,
    library: BTreeMap<String, LibraryEntry>,
    paused: bool,
    quit: bool,
    generation: u64,
    started: Instant,
}
impl<P: Platform> Runtime<P> {
    fn index(&mut self) -> Result<()> {
        let mut library = BTreeMap::new();
        for entry in std::fs::read_dir(&self.paths.library)? {
            let path = entry?.path();
            let Some(id) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !wispy_scene::valid_id(id) || !path.is_dir() {
                continue;
            }
            match wispy_scene::Package::open_indexed(&path) {
                Ok(p) if p.manifest.id == id => {
                    library.insert(
                        id.into(),
                        LibraryEntry {
                            path: wispy_platform::reported_path(&path)?,
                            preview_path: p
                                .manifest
                                .preview
                                .as_ref()
                                .map(|name| wispy_platform::reported_path(path.join(name)))
                                .transpose()?,
                            manifest: p.manifest,
                            fits: p.validation.fits,
                        },
                    );
                }
                Ok(_) => log::warn!("library directory/manifest id mismatch: {id}"),
                Err(e) => log::warn!("skipping invalid library package {id}: {e:#}"),
            }
        }
        self.library = library;
        Ok(())
    }
    fn stop_outputs(&mut self) {
        for mut output in self.outputs.drain(..) {
            output.stop();
            self.platform.destroy_output(output.target);
        }
        self.gpu = None;
    }
    fn rebuild(&mut self) -> Result<()> {
        self.rebuild_outputs(false)
    }
    fn rebuild_outputs(&mut self, mut force: bool) -> Result<()> {
        let displays = self.platform.displays()?;
        if self.gpu.as_ref().is_some_and(|g| g.is_lost()) {
            self.stop_outputs();
            force = true;
        }
        let mut previous = std::mem::take(&mut self.outputs);
        let mut changed = false;
        for display in displays {
            let id = self
                .config
                .wallpaper
                .for_monitor(&display.key)
                .map(str::to_owned);
            let root = id
                .as_ref()
                .filter(|id| self.library.contains_key(*id))
                .map(|id| self.paths.library.join(id));
            if root.is_none() {
                continue;
            }
            if let Some(i) = previous
                .iter()
                .position(|o| !force && o.matches(&display, id.as_deref(), self.config.fps_cap))
            {
                let mut output = previous.remove(i);
                output.display = display;
                self.outputs.push(output);
                continue;
            }
            changed = true;
            // Release only this monitor's old swapchain/window before replacement.
            if let Some(i) = previous.iter().position(|o| o.display.key == display.key) {
                let mut old = previous.remove(i);
                old.stop();
                self.platform.destroy_output(old.target);
            }
            let target = match self.platform.create_output(&display) {
                Ok(t) => t,
                Err(e) => {
                    log::error!("monitor {} output creation: {e:#}", display.id);
                    continue;
                }
            };
            if target.embedded && self.gpu.is_none() {
                match wispy_render::Gpu::new(target.composition) {
                    Ok(gpu) => self.gpu = Some(Arc::new(gpu)),
                    Err(e) => {
                        log::error!("GPU initialization: {e:#}");
                        self.platform.destroy_output(target);
                        continue;
                    }
                }
            }
            let gpu = if target.embedded {
                self.gpu.clone()
            } else {
                None
            };
            match Output::new(display, target, id, root, gpu, self.config.fps_cap) {
                Ok(o) => self.outputs.push(o),
                Err(e) => {
                    log::error!("render worker creation: {e:#}");
                    self.platform.destroy_output(target);
                }
            }
        }
        for mut old in previous {
            changed = true;
            old.stop();
            self.platform.destroy_output(old.target);
        }
        if changed {
            self.generation += 1;
        }
        self.visibility();
        Ok(())
    }
    fn visibility(&mut self) {
        for o in &mut self.outputs {
            o.visibility(&self.platform, self.paused, self.config.pause_when_hidden);
        }
    }
    fn apply(
        &mut self,
        id: String,
        monitor: Option<wispy_platform::MonitorSelector>,
    ) -> Result<()> {
        ensure!(
            self.library.contains_key(&id),
            ApiError::new(ErrorCode::WallpaperNotFound, "wallpaper not found")
        );
        let mut next = self.config.clone();
        if let Some(monitor) = monitor {
            let display = self
                .platform
                .displays()?
                .into_iter()
                .find(|d| monitor.matches(d))
                .ok_or_else(|| ApiError::new(ErrorCode::MonitorNotFound, "monitor not found"))?;
            let mut map = match next.wallpaper {
                Wallpaper::All(id) => BTreeMap::from([("all".into(), id)]),
                Wallpaper::Monitors(m) => m,
            };
            map.insert(display.key, id);
            next.wallpaper = Wallpaper::Monitors(map);
        } else {
            next.wallpaper = Wallpaper::All(id);
        }
        next.save(&self.paths)?;
        self.config = next;
        self.rebuild()
    }
    fn autostart(&mut self, enabled: Option<bool>) -> Result<Value> {
        if let Some(enabled) = enabled {
            if enabled {
                autostart::enable(&std::env::current_exe()?)?;
            } else {
                autostart::disable(&std::env::current_exe()?)?;
            }
        }
        self.config.autostart = autostart::is_enabled(&std::env::current_exe()?)?;
        self.config.save(&self.paths)?;
        Ok(json!(self.config.autostart))
    }
    fn dispatch(&mut self, command: InternalCommand) -> Result<Value> {
        match command {
            InternalCommand::Engine(command) => self.command(command),
            InternalCommand::OpenLibrary => {
                let path = std::env::current_exe()?.with_file_name("wispy-settings.exe");
                if path.is_file() {
                    std::process::Command::new(path).spawn()?;
                }
                Ok(json!(true))
            }
        }
    }
    fn command(&mut self, command: Command) -> Result<Value> {
        match command {
            Command::Status => {
                let elapsed = self.started.elapsed().as_secs_f64();
                let usage = wispy_platform::process_usage().ok();
                Ok(
                    json!({"library_root":wispy_platform::reported_path(&self.paths.library)?,"working_set_bytes":usage.map(|u|u.working_set_bytes),"version":env!("CARGO_PKG_VERSION"),"paused":self.paused,"outputs":self.outputs.iter().map(|o|o.report(self.started,elapsed,0)).collect::<Vec<_>>(),"config":self.config}),
                )
            }
            Command::Displays => Ok(serde_json::to_value(self.platform.displays()?)?),
            Command::List => Ok(serde_json::to_value(
                self.library.values().collect::<Vec<_>>(),
            )?),
            Command::Import { path, apply } => {
                let p = wispy_scene::Package::open(Path::new(&path)).map_err(|e| {
                    ApiError::new(
                        if e.downcast_ref::<wispy_scene::UnsupportedVersion>()
                            .is_some()
                        {
                            ErrorCode::UnsupportedVersion
                        } else {
                            ErrorCode::InvalidPackage
                        },
                        e,
                    )
                })?;
                let id = p.manifest.id.clone();
                ensure!(
                    !self.library.contains_key(&id),
                    ApiError::new(ErrorCode::WallpaperExists, "wallpaper id already exists")
                );
                let stage = self
                    .paths
                    .library
                    .join(format!(".import-{}", std::process::id()));
                ensure!(
                    !stage.exists(),
                    "staging directory exists; inspect it before retrying"
                );
                let result = (|| -> Result<()> {
                    p.copy_to(&stage)?;
                    let staged = wispy_scene::Package::open(&stage)?;
                    ensure!(staged.manifest.id == id, "package id changed during import");
                    std::fs::rename(&stage, self.paths.library.join(&id))?;
                    Ok(())
                })();
                if result.is_err() && stage.exists() {
                    std::fs::remove_dir_all(&stage)?;
                }
                result?;
                let warnings = p.validation.warnings;
                self.library.insert(
                    id.clone(),
                    LibraryEntry {
                        path: wispy_platform::reported_path(self.paths.library.join(&id))?,
                        preview_path: p
                            .manifest
                            .preview
                            .as_ref()
                            .map(|name| {
                                wispy_platform::reported_path(
                                    self.paths.library.join(&id).join(name),
                                )
                            })
                            .transpose()?,
                        manifest: p.manifest,
                        fits: p.validation.fits,
                    },
                );
                let apply_error = if apply {
                    self.apply(id.clone(), None)
                        .err()
                        .map(|e| ApiError::from_error(&e))
                } else {
                    None
                };
                Ok(
                    json!({"id":id,"warnings":warnings,"applied":apply && apply_error.is_none(),"apply_error":apply_error}),
                )
            }
            Command::Apply { id, monitor } => {
                self.apply(id, monitor)?;
                Ok(json!(true))
            }
            Command::Remove { id } => {
                ensure!(
                    self.library.contains_key(&id),
                    ApiError::new(ErrorCode::WallpaperNotFound, "wallpaper not found")
                );
                let active = match &self.config.wallpaper {
                    Wallpaper::All(s) => s == &id,
                    Wallpaper::Monitors(m) => m.values().any(|s| s == &id),
                };
                ensure!(
                    !active,
                    ApiError::new(
                        ErrorCode::WallpaperActive,
                        "wallpaper is active; apply another wallpaper first"
                    )
                );
                let path = self.paths.library.join(&id);
                let canonical = std::fs::canonicalize(&path)?;
                ensure!(
                    canonical.parent()
                        == Some(std::fs::canonicalize(&self.paths.library)?.as_path()),
                    "library path escaped root"
                );
                std::fs::remove_dir_all(path)?;
                self.library.remove(&id);
                Ok(json!(true))
            }
            Command::Pause => {
                self.paused = true;
                self.visibility();
                Ok(json!(true))
            }
            Command::Resume => {
                self.paused = false;
                self.visibility();
                Ok(json!(true))
            }
            Command::Get { key } => {
                if key == "autostart" {
                    self.autostart(None)
                } else {
                    self.config.get(&key)
                }
            }
            Command::Set { key, value } => {
                if key == "autostart" {
                    return self.autostart(Some(
                        value.as_bool().context("autostart expects a boolean")?,
                    ));
                }
                let mut next = self.config.clone();
                next.set(&key, value)
                    .map_err(|e| ApiError::new(ErrorCode::InvalidConfig, e))?;
                if key == "wallpaper" {
                    match &next.wallpaper {
                        Wallpaper::All(id) => ensure!(
                            id.is_empty() || self.library.contains_key(id),
                            ApiError::new(ErrorCode::WallpaperNotFound, "wallpaper not found")
                        ),
                        Wallpaper::Monitors(m) => ensure!(
                            m.values()
                                .all(|id| id.is_empty() || self.library.contains_key(id)),
                            ApiError::new(ErrorCode::WallpaperNotFound, "wallpaper not found")
                        ),
                    }
                }
                next.save(&self.paths)?;
                self.config = next;
                logging::set_level(&self.config.log_level);
                if matches!(key.as_str(), "wallpaper" | "fps_cap") {
                    self.rebuild()?;
                }
                self.visibility();
                self.config.get(&key)
            }
            Command::Autostart { enabled } => self.autostart(enabled),
            Command::Reload => {
                let mut config = Config::load(&self.paths)?;
                config.autostart = autostart::is_enabled(&std::env::current_exe()?)?;
                if config
                    .wallpaper
                    .migrate_monitors(&self.platform.displays()?)
                {
                    config.save(&self.paths)?;
                }
                self.config = config;
                logging::set_level(&self.config.log_level);
                self.index()?;
                self.rebuild()?;
                Ok(json!(true))
            }
            Command::Quit => {
                self.quit = true;
                Ok(json!(true))
            }
            Command::Bench { .. } => anyhow::bail!("benchmark must run through command queue"),
        }
    }
}
impl<P: Platform> Drop for Runtime<P> {
    fn drop(&mut self) {
        self.stop_outputs();
    }
}
fn run(args: Args) -> Result<()> {
    if args.foreground_log {
        WindowsPlatform::attach_console();
    }
    let paths = Paths::discover()?;
    logging::init(paths.logs.clone(), args.foreground_log, "info")?;
    let _instance = acquire_instance(SingleInstance::acquire, Duration::from_secs(3))?;
    let mut config = Config::load(&paths)?;
    logging::set_level(&config.log_level);
    config.autostart = autostart::is_enabled(&std::env::current_exe()?)?;
    let platform = WindowsPlatform::new(args.foreground_log)?;
    if config.wallpaper.migrate_monitors(&platform.displays()?) {
        config.save(&paths)?;
    }
    log::info!("Wispy starting version={}", env!("CARGO_PKG_VERSION"));
    let mut runtime = Runtime {
        platform,
        paths,
        config,
        outputs: Vec::new(),
        gpu: None,
        library: BTreeMap::new(),
        paused: false,
        quit: false,
        generation: 0,
        started: Instant::now(),
    };
    runtime.index()?;
    runtime.rebuild()?;
    let tray = match tray::Tray::new(runtime.config.autostart) {
        Ok(t) => Some(t),
        Err(e) => {
            log::warn!("tray unavailable: {e:#}");
            None
        }
    };
    let (tx, rx) = mpsc::sync_channel::<Envelope>(32);
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let reply_stop = stop.clone();
    let server = std::thread::Builder::new()
        .name("ipc".into())
        .spawn(move || {
            wispy_ipc::serve(server_stop, move |request| {
                let id = request.id;
                let (reply, rx) = mpsc::sync_channel(1);
                if tx.try_send(Envelope { request, reply }).is_err() {
                    return Response::failure(id, ErrorCode::Busy, "daemon queue unavailable");
                }
                loop {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(r) => return r,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            return Response::failure(
                                id,
                                ErrorCode::IpcError,
                                "daemon command channel closed",
                            )
                        }
                        Err(_) if reply_stop.load(Ordering::Acquire) => {
                            return Response::failure(id, ErrorCode::Busy, "daemon stopping")
                        }
                        Err(_) => {}
                    }
                }
            })
        })?;
    let mut benchmark: Option<Benchmark> = None;
    let mut next_visibility = Instant::now();
    while !runtime.quit {
        let events = runtime.platform.poll();
        if events.quit {
            runtime.quit = true;
        }
        if events.outputs_changed
            || events.shell_changed
            || runtime.gpu.as_ref().is_some_and(|g| g.is_lost())
        {
            if let Err(e) = runtime.rebuild_outputs(events.shell_changed) {
                log::error!("output rebuild: {e:#}");
            }
        }
        if events.visibility_changed || Instant::now() >= next_visibility {
            runtime.visibility();
            next_visibility = Instant::now() + Duration::from_millis(250);
        }
        for output in &mut runtime.outputs {
            if output.finished() {
                output.stop();
                runtime.platform.destroy_output(output.target);
                output.target.handle = 0;
                output.target.embedded = false;
                output.hidden = Some("output_stopped");
            }
        }
        if let Some(tray) = &tray {
            if let Some(command) = tray.command(runtime.paused) {
                if let Err(e) = runtime.dispatch(command) {
                    log::error!("tray command: {e:#}");
                }
            }
            let name = runtime
                .outputs
                .first()
                .and_then(|o| o.wallpaper.as_ref())
                .and_then(|id| runtime.library.get(id))
                .map_or("Wispy", |p| p.name.as_str());
            tray.update(name, runtime.paused, runtime.config.autostart);
        }
        while let Ok(envelope) = rx.try_recv() {
            let id = envelope.request.id;
            if let Err(e) = envelope.request.validate() {
                let _ = envelope.reply.send(Response::from_error(id, &e));
                continue;
            }
            if let Command::Bench { seconds, scene } = envelope.request.command {
                if benchmark.is_some() {
                    let _ = envelope.reply.send(Response::failure(
                        id,
                        ErrorCode::Busy,
                        "benchmark already running",
                    ));
                    continue;
                }
                let mut changed = false;
                if let Some(scene) = scene {
                    if !matches!(&runtime.config.wallpaper,Wallpaper::All(current) if current==&scene)
                    {
                        if let Err(e) = runtime.apply(scene, None) {
                            let _ = envelope.reply.send(Response::from_error(id, &e));
                            continue;
                        }
                        changed = true;
                    }
                }
                {
                    let start = Instant::now();
                    benchmark = Some(Benchmark {
                        id,
                        reply: envelope.reply,
                        start,
                        end: start + Duration::from_secs_f64(seconds),
                        frames: runtime.outputs.iter().map(Output::frames).collect(),
                        generation: runtime.generation,
                        cpu_start: wispy_platform::process_usage().ok(),
                        warmup_until: changed.then(|| start + Duration::from_secs(2)),
                        seconds,
                    });
                }
                continue;
            }
            let response = match runtime.dispatch(InternalCommand::Engine(envelope.request.command))
            {
                Ok(value) => Response::success(id, value),
                Err(e) => Response::from_error(id, &e),
            };
            let _ = envelope.reply.send(response);
        }
        if let Some(b) = benchmark.as_mut() {
            if b.warmup_until.is_some_and(|end| Instant::now() >= end) {
                b.warmup_until = None;
                b.start = Instant::now();
                b.end = b.start + Duration::from_secs_f64(b.seconds);
                b.frames = runtime.outputs.iter().map(Output::frames).collect();
                b.cpu_start = wispy_platform::process_usage().ok();
            }
        }
        if benchmark
            .as_ref()
            .is_some_and(|b| b.warmup_until.is_none() && Instant::now() >= b.end)
        {
            let b = benchmark.take().unwrap();
            let response = if b.generation != runtime.generation {
                Response::failure(
                    b.id,
                    ErrorCode::Busy,
                    "outputs changed during benchmark; retry",
                )
            } else {
                let elapsed = b.start.elapsed().as_secs_f64();
                let usage = wispy_platform::process_usage().ok();
                Response::success(
                    b.id,
                    json!({"cpu_cycles":usage.and_then(|u|b.cpu_start.and_then(|start|u.cpu_cycles.checked_sub(start.cpu_cycles))),"cpu_time_seconds":usage.and_then(|u|b.cpu_start.map(|start|u.cpu_seconds-start.cpu_seconds)),"cpu_percent_one_core":usage.and_then(|u|b.cpu_start.and_then(|start|u.cpu_percent_since(start,elapsed))),"working_set_bytes":usage.map(|u|u.working_set_bytes),"monitors":runtime.outputs.iter().zip(b.frames).map(|(o,n)|o.report(b.start,elapsed,n)).collect::<Vec<_>>()}),
                )
            };
            let _ = b.reply.send(response);
        }
        if args
            .duration
            .is_some_and(|s| runtime.started.elapsed().as_secs_f64() >= s)
        {
            runtime.quit = true;
        }
        if server.is_finished() {
            log::error!("IPC server stopped");
            runtime.quit = true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(tray);
    runtime.stop_outputs();
    drop(runtime);
    // Retain the listening pipe through resource teardown.
    stop.store(true, Ordering::Release);
    if let Some(b) = benchmark {
        let _ = b.reply.send(Response::failure(
            b.id,
            ErrorCode::Busy,
            "daemon stopped during benchmark",
        ));
    }
    if let Ok(Err(e)) = server.join() {
        log::error!("IPC server: {e:#}");
    }
    log::info!("Wispy stopped; owned windows and surfaces released");
    Ok(())
}
fn main() {
    let args = Args::parse();
    if let Err(e) = run(args) {
        log::error!("daemon failed: {e:#}");
        eprintln!("wispyd: {e:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn instance_lock_retries_and_fails_if_it_remains_held() -> Result<()> {
        let mut attempts = 0;
        let value = acquire_instance(
            || {
                attempts += 1;
                Ok((attempts == 3).then_some(7))
            },
            Duration::from_millis(200),
        )?;
        assert_eq!(value, 7);
        assert_eq!(attempts, 3);
        assert!(acquire_instance::<()>(|| Ok(None), Duration::from_millis(20)).is_err());
        Ok(())
    }
    fn mock_runtime(root: &Path) -> Result<Runtime<MockPlatform>> {
        let paths = Paths {
            config: root.join("config.toml"),
            library: root.join("library"),
            logs: root.join("logs"),
        };
        paths.ensure()?;
        Ok(Runtime {
            platform: MockPlatform::default(),
            paths,
            config: Config::default(),
            outputs: Vec::new(),
            gpu: None,
            library: BTreeMap::new(),
            paused: false,
            quit: false,
            generation: 0,
            started: Instant::now(),
        })
    }
    #[test]
    fn rebuild_preserves_unchanged_outputs_and_only_recreates_changed_displays() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut runtime = mock_runtime(temp.path())?;
        let source = temp.path().join("source");
        wispy_scene::sample(&source)?;
        runtime.command(Command::Import {
            path: source.to_string_lossy().into(),
            apply: false,
        })?;
        let mut second = runtime.platform.displays[0].clone();
        second.id = 2;
        second.key = "second-monitor".into();
        second.name = "second".into();
        second.primary = false;
        runtime.platform.displays.push(second);
        runtime.apply("sample".into(), None)?;
        assert_eq!(runtime.platform.created, 2);
        let generation = runtime.generation;
        let handles: Vec<_> = runtime.outputs.iter().map(|o| o.target.handle).collect();
        runtime.rebuild()?; // unrelated device notification / duplicate display messages
        assert_eq!(runtime.platform.created, 2);
        assert_eq!(runtime.generation, generation);
        runtime.platform.displays[0].id = 2;
        runtime.platform.displays[1].id = 1;
        runtime.platform.displays.reverse();
        runtime.rebuild()?;
        assert_eq!(runtime.platform.created, 2);
        runtime.platform.displays[0].refresh_hz = 60.;
        runtime.rebuild()?;
        assert_eq!(runtime.platform.created, 3);
        assert_eq!(runtime.platform.destroyed.len(), 1);
        assert!(runtime
            .outputs
            .iter()
            .any(|o| o.target.handle == handles[0]));
        runtime.platform.displays.remove(0);
        runtime.rebuild()?;
        assert_eq!(runtime.platform.created, 3);
        assert_eq!(runtime.outputs.len(), 1);
        runtime.apply(
            "sample".into(),
            Some(wispy_platform::MonitorSelector::Key("test-monitor".into())),
        )?;
        assert_eq!(
            runtime.config.wallpaper.for_monitor("test-monitor"),
            Some("sample")
        );
        Ok(())
    }
    #[test]
    fn import_apply_failure_keeps_successfully_imported_package() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut runtime = mock_runtime(temp.path())?;
        let source = temp.path().join("source");
        wispy_scene::sample(&source)?;
        std::fs::create_dir(runtime.paths.config.with_extension("toml.tmp"))?;
        let result = runtime.command(Command::Import {
            path: source.to_string_lossy().into(),
            apply: true,
        })?;
        assert_eq!(result["id"], "sample");
        assert_eq!(result["applied"], false);
        assert_eq!(result["apply_error"]["code"], "io_error");
        assert!(runtime.library.contains_key("sample"));
        assert!(runtime.paths.library.join("sample/manifest.json").is_file());
        Ok(())
    }
    #[test]
    fn indexing_does_not_decode_library_layers() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut runtime = mock_runtime(temp.path())?;
        let package = runtime.paths.library.join("sample");
        wispy_scene::sample(&package)?;
        let p = wispy_scene::Package::open_indexed(&package)?;
        std::fs::write(package.join(&p.scene.layers[0].file), b"broken image")?;
        runtime.index()?;
        assert!(runtime.library.contains_key("sample"));
        assert!(wispy_scene::Package::open(&package).is_err());
        Ok(())
    }
    struct MockPlatform {
        displays: Vec<wispy_platform::Display>,
        created: isize,
        destroyed: Vec<isize>,
    }
    impl Default for MockPlatform {
        fn default() -> Self {
            Self {
                displays: vec![wispy_platform::Display {
                    id: 1,
                    key: "test-monitor".into(),
                    name: "test-display".into(),
                    rect: wispy_platform::DesktopRect {
                        left: 0,
                        top: 0,
                        right: 16,
                        bottom: 9,
                    },
                    size: [16, 9],
                    refresh_hz: 144.,
                    primary: true,
                }],
                created: 0,
                destroyed: Vec::new(),
            }
        }
    }
    impl Platform for MockPlatform {
        fn displays(&self) -> Result<Vec<wispy_platform::Display>> {
            Ok(self.displays.clone())
        }
        fn create_output(&mut self, _: &wispy_platform::Display) -> Result<wispy_platform::Target> {
            self.created += 1;
            Ok(wispy_platform::Target {
                handle: self.created,
                embedded: false,
                composition: false,
            })
        }
        fn destroy_output(&mut self, target: wispy_platform::Target) {
            self.destroyed.push(target.handle);
        }
        fn poll(&mut self) -> wispy_platform::Events {
            wispy_platform::Events::default()
        }
        fn hidden_reason(
            &self,
            _: wispy_platform::Target,
            _: &wispy_platform::Display,
        ) -> Option<&'static str> {
            None
        }
    }
    #[test]
    fn library_and_config_commands() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = Paths {
            config: temp.path().join("config.toml"),
            library: temp.path().join("library"),
            logs: temp.path().join("logs"),
        };
        paths.ensure()?;
        let source = temp.path().join("source");
        wispy_scene::sample(&source)?;
        image::RgbaImage::new(1, 1).save(source.join("preview.webp"))?;
        let manifest_file = source.join("manifest.json");
        let mut manifest: Value = serde_json::from_slice(&std::fs::read(&manifest_file)?)?;
        manifest["preview"] = json!("preview.webp");
        std::fs::write(manifest_file, serde_json::to_vec(&manifest)?)?;
        let mut runtime = Runtime {
            platform: MockPlatform::default(),
            paths,
            config: Config::default(),
            outputs: Vec::new(),
            gpu: None,
            library: BTreeMap::new(),
            paused: false,
            quit: false,
            generation: 0,
            started: Instant::now(),
        };
        let import = Command::Import {
            path: source.to_string_lossy().into(),
            apply: true,
        };
        assert_eq!(runtime.command(import.clone())?["id"], "sample");
        assert!(runtime.command(import).is_err());
        let list = runtime.command(Command::List)?;
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert!(Path::new(list[0]["path"].as_str().unwrap()).is_absolute());
        assert!(Path::new(list[0]["preview_path"].as_str().unwrap()).is_absolute());
        let status = runtime.command(Command::Status)?;
        assert!(Path::new(status["library_root"].as_str().unwrap()).is_absolute());
        assert_eq!(status["outputs"][0]["recent_fps"], 0.);
        assert_eq!(
            ApiError::from_error(
                &runtime
                    .command(Command::Apply {
                        id: "missing".into(),
                        monitor: None
                    })
                    .unwrap_err()
            )
            .code,
            ErrorCode::WallpaperNotFound
        );
        assert_eq!(runtime.outputs.len(), 1);
        assert!(runtime
            .command(Command::Apply {
                id: "sample".into(),
                monitor: Some(wispy_platform::MonitorSelector::Id(2))
            })
            .is_err());
        runtime.command(Command::Pause)?;
        assert!(runtime.paused);
        runtime.command(Command::Resume)?;
        assert!(!runtime.paused);
        runtime.command(Command::Set {
            key: "fps_cap".into(),
            value: json!(60),
        })?;
        assert_eq!(Config::load(&runtime.paths)?.fps_cap, 60);
        assert!(runtime
            .command(Command::Set {
                key: "fps_cap".into(),
                value: json!(-1)
            })
            .is_err());
        assert_eq!(runtime.config.fps_cap, 60);
        assert!(runtime
            .command(Command::Remove {
                id: "sample".into()
            })
            .is_err());
        runtime.command(Command::Set {
            key: "wallpaper".into(),
            value: json!(""),
        })?;
        runtime.command(Command::Remove {
            id: "sample".into(),
        })?;
        assert!(runtime.library.is_empty());
        assert!(runtime
            .command(Command::Import {
                path: temp.path().join("missing.wisp").to_string_lossy().into(),
                apply: false
            })
            .is_err());
        Ok(())
    }
}
