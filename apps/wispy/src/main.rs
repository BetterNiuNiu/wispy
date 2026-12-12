mod install;
mod launch;
use anyhow::{ensure, Context, Result};
use clap::{Parser, Subcommand};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use wispy_ipc::{ApiError, Command, ErrorCode, Request};
#[derive(Parser)]
#[command(version, about = "Layered desktop wallpapers")]
struct Args {
    /// Never start the daemon implicitly or explicitly.
    #[arg(long, global = true)]
    no_start: bool,
    #[command(subcommand)]
    command: Cli,
}
#[derive(Subcommand)]
enum Cli {
    #[command(hide = true)]
    FinishRemoval {
        #[arg(long)]
        prefix: PathBuf,
        #[arg(long)]
        data: PathBuf,
        #[arg(long)]
        parent: u32,
    },
    /// Install the adjacent executables for the current user.
    Install {
        #[arg(long)]
        prefix: Option<PathBuf>,
    },
    /// Remove the per-user installation; keep data unless --purge.
    Uninstall {
        #[arg(long)]
        prefix: Option<PathBuf>,
        #[arg(long)]
        purge: bool,
    },
    /// Generate layers via the public API, or validate an existing manual folder.
    Layer {
        #[arg(long, value_parser=["api","manual"])]
        backend: String,
        #[arg(long)]
        plan: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// Image model id (also WISPY_IMAGE_MODEL).
        #[arg(long)]
        model: Option<String>,
    },
    /// Assemble full-canvas layers into an offline wallpaper package.
    Assemble {
        plan: PathBuf,
        layers_dir: PathBuf,
        #[arg(short = 'o')]
        out: PathBuf,
    },
    /// Bake cover-crop offsets, or extend only the background after compliance.
    Fit {
        pkg: PathBuf,
        #[arg(long, required_unless_present="all_monitors",conflicts_with="all_monitors",value_parser=parse_size)]
        screen: Option<[u32; 2]>,
        #[arg(long)]
        all_monitors: bool,
        #[arg(long,value_parser=["crop","redraw"])]
        mode: String,
        #[arg(long,value_parser=["api","manual"])]
        backend: Option<String>,
        #[arg(long = "in")]
        input: Option<PathBuf>,
        #[arg(long)]
        model: Option<String>,
    },
    /// Record compliance declarations; the agent/user performs the assessment.
    Comply {
        pkg: PathBuf,
        #[arg(long="set",num_args=1..,required=true)]
        settings: Vec<String>,
    },
    Status,
    Displays,
    List,
    Import {
        path: PathBuf,
        #[arg(long)]
        apply: bool,
    },
    Apply {
        id: String,
        #[arg(long)]
        monitor: Option<String>,
    },
    Remove {
        id: String,
    },
    Pause,
    Resume,
    Get {
        key: String,
    },
    Set {
        key: String,
        value: String,
    },
    Autostart {
        #[arg(value_parser=["on","off","status"])]
        state: String,
    },
    Validate {
        path: PathBuf,
    },
    Pack {
        path: PathBuf,
        #[arg(short)]
        o: PathBuf,
    },
    Preview {
        path: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long,value_parser=parse_size)]
        size: Option<[u32; 2]>,
        #[arg(long, conflicts_with_all=["frames","duration"])]
        time: Option<f32>,
        #[arg(long, value_delimiter=',', num_args=1.., conflicts_with="duration")]
        frames: Vec<f32>,
        #[arg(long)]
        duration: Option<f32>,
        #[arg(long, default_value_t = 20)]
        fps: u32,
    },
    Daemon {
        #[arg(value_parser=["start","stop"])]
        action: String,
    },
    Bench {
        #[arg(long, default_value_t = 5.)]
        seconds: f64,
        #[arg(long)]
        scene: Option<String>,
    },
    Dev {
        #[command(subcommand)]
        command: Dev,
    },
}
#[derive(Subcommand)]
enum Dev {
    Sample { out_dir: PathBuf },
}
fn parse_size(s: &str) -> std::result::Result<[u32; 2], String> {
    let (w, h) = s.split_once('x').ok_or("expected WxH")?;
    let w = w.parse::<u32>().map_err(|_| "invalid width")?;
    let h = h.parse::<u32>().map_err(|_| "invalid height")?;
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return Err("dimensions must be 1..8192".into());
    }
    Ok([w, h])
}
fn start() -> Result<()> {
    start_exe(&std::env::current_exe()?.with_file_name("wispyd.exe"))
}
fn start_exe(exe: &std::path::Path) -> Result<()> {
    ensure!(exe.is_file(), "wispyd.exe must be next to wispy.exe");
    launch::detached(exe, &["--background"], None)?;
    Ok(())
}
fn remote(command: Command, autostart: bool) -> Result<serde_json::Value> {
    let req = Request { id: 1, command };
    req.validate()
        .map_err(|e| ApiError::new(ErrorCode::InvalidRequest, e))?;
    let first = wispy_ipc::call(&req);
    let response = match first {
        Ok(r) => r,
        Err(e) => {
            if !autostart
                || e.downcast_ref::<ApiError>()
                    .is_none_or(|e| e.code != ErrorCode::DaemonNotRunning)
            {
                return Err(e);
            }
            start().map_err(|e| ApiError::new(ErrorCode::DaemonStartFailed, e))?;
            let end = Instant::now() + Duration::from_secs(5);
            let probe = Request {
                id: req.id,
                command: Command::Status,
            };
            loop {
                if Instant::now() >= end {
                    return Err(ApiError::new(
                        ErrorCode::DaemonStartFailed,
                        "daemon did not become ready within 5 seconds",
                    )
                    .into());
                }
                match wispy_ipc::call_with_timeout(&probe, Some(Duration::from_millis(250))) {
                    Ok(r) if r.ok => break,
                    Ok(_) => std::thread::sleep(Duration::from_millis(50)),
                    Err(e) if Instant::now() >= end => {
                        return Err(ApiError::new(
                            ErrorCode::DaemonStartFailed,
                            format!("daemon did not become ready within 5 seconds: {e:#}"),
                        )
                        .into())
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
            // Send a mutation only once, after the read-only readiness probe.
            wispy_ipc::call(&req)?
        }
    };
    if !response.ok {
        return Err(response
            .error
            .unwrap_or_else(|| ApiError::new(ErrorCode::IpcError, "daemon omitted error"))
            .into());
    }
    Ok(response.result.unwrap_or(serde_json::Value::Null))
}
fn run() -> Result<()> {
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(e)
            if matches!(
                e.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) =>
        {
            e.print()?;
            return Ok(());
        }
        Err(e) => return Err(ApiError::new(ErrorCode::InvalidRequest, e).into()),
    };
    let may_start = !args.no_start
        && matches!(
            &args.command,
            Cli::Apply { .. } | Cli::Import { apply: true, .. }
        );
    let command = match args.command {
        Cli::FinishRemoval {
            prefix,
            data,
            parent,
        } => {
            install::finish_removal(prefix, data, parent)?;
            return Ok(());
        }
        Cli::Install { prefix } => {
            let value = install::execute(true, prefix, false, args.no_start)?;
            println!("{}", serde_json::to_string_pretty(&value)?);
            return Ok(());
        }
        Cli::Uninstall { prefix, purge } => {
            let value = install::execute(false, prefix, purge, args.no_start)?;
            println!("{}", serde_json::to_string_pretty(&value)?);
            return Ok(());
        }
        Cli::Layer {
            backend,
            plan,
            out,
            model,
        } => {
            let (plan, source) = wispy_pipeline::Plan::open(&plan)?;
            if backend == "manual" {
                wispy_pipeline::validate_layers(&plan, &source, &out)?;
            } else {
                ensure!(!out.exists(), "layer destination already exists");
                let source_image = wispy_pipeline::load_png(&source, false)?;
                let body =
                    wispy_pipeline::api::layer_request(&image_model(model), &plan, &source_image)?;
                let response = wispy_pipeline::api::call(&body)?;
                wispy_pipeline::api::save_layers(&plan, &source, &response, &out)?;
            }
            println!("validated layers in {}", out.display());
            return Ok(());
        }
        Cli::Assemble {
            plan,
            layers_dir,
            out,
        } => {
            ensure!(!out.exists(), "assemble destination already exists");
            let parent = out
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            std::fs::create_dir_all(parent)?;
            let staging = tempfile::tempdir_in(parent)?;
            let pkg = staging.path().join("package");
            let report = wispy_pipeline::assemble(&plan, &layers_dir, &pkg)?;
            let p = open_package(&pkg)?;
            let w = p.scene.canvas.width.min(640);
            let size = [
                w,
                (w as f64 * p.scene.canvas.height as f64 / p.scene.canvas.width as f64)
                    .round()
                    .max(1.) as u32,
            ];
            wispy_render::Offscreen::new(&p, size)?
                .frame(0.)?
                .save(pkg.join("preview.webp"))?;
            let mut manifest = p.manifest;
            manifest.preview = Some("preview.webp".into());
            wispy_pipeline::write_json(&pkg.join("manifest.json"), &manifest)?;
            open_package(&pkg)?;
            std::fs::rename(&pkg, &out)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(());
        }
        Cli::Comply { pkg, settings } => {
            wispy_pipeline::comply(&pkg, &settings)?;
            println!("compliance declarations recorded");
            return Ok(());
        }
        Cli::Fit {
            pkg,
            screen,
            all_monitors,
            mode,
            backend,
            input,
            model,
        } => {
            let screens = if all_monitors {
                use wispy_platform::Platform;
                wispy_platform::WindowsPlatform::new(false)?
                    .displays()?
                    .into_iter()
                    .map(|d| wispy_scene::Size {
                        width: d.size[0],
                        height: d.size[1],
                    })
                    .collect::<Vec<_>>()
            } else {
                let [width, height] = screen.context("provide --screen or --all-monitors")?;
                vec![wispy_scene::Size { width, height }]
            };
            let screens = wispy_pipeline::distinct_aspects(screens);
            ensure!(!screens.is_empty(), "no monitors found");
            if mode == "redraw" {
                wispy_pipeline::require_compliance(&open_package(&pkg)?.manifest)?;
            }
            for screen in screens {
                if mode == "crop" {
                    ensure!(
                        backend.is_none() && input.is_none() && model.is_none(),
                        "crop does not take --backend, --in or --model"
                    );
                    wispy_pipeline::fit_crop(&pkg, screen)?;
                } else {
                    let manual_input = input.as_ref().map(|dir| {
                        let aspect_dir = dir.join(format!("{}x{}", screen.width, screen.height));
                        if aspect_dir.is_dir() {
                            aspect_dir
                        } else {
                            dir.clone()
                        }
                    });
                    wispy_pipeline::fit_redraw(
                        &pkg,
                        screen,
                        backend.as_deref().unwrap_or("api"),
                        manual_input.as_deref(),
                        &image_model(model.clone()),
                    )?;
                }
                println!("created fits/{}x{} ({mode})", screen.width, screen.height);
            }
            return Ok(());
        }
        Cli::Validate { path } => {
            let p = open_package(&path)?;
            println!("{}", serde_json::to_string_pretty(&p.validation)?);
            return Ok(());
        }
        Cli::Pack { path, o } => {
            wispy_scene::pack(&path, &o)?;
            println!("packed {}", o.display());
            return Ok(());
        }
        Cli::Preview {
            path,
            out,
            size,
            time,
            frames,
            duration,
            fps,
        } => {
            let p = open_package(&path)?;
            let mut size = size.unwrap_or_else(|| {
                let w = p.scene.canvas.width.min(960);
                [
                    w,
                    (w as f64 * p.scene.canvas.height as f64 / p.scene.canvas.width as f64)
                        .round()
                        .max(1.) as u32,
                ]
            });
            let gif = out
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("gif"));
            ensure!(
                gif || out.extension().is_some_and(
                    |s| s.eq_ignore_ascii_case("png") || s.eq_ignore_ascii_case("webp")
                ),
                "preview output must be .png, .webp or .gif"
            );
            ensure!(
                gif || duration.is_none(),
                "--duration requires a GIF output"
            );
            ensure!(
                !gif || (frames.is_empty() && time.is_none()),
                "GIF uses --duration, not --time/--frames"
            );
            if gif && size[0] > 960 {
                size = [
                    960,
                    (size[1] as f64 * 960. / size[0] as f64).round().max(1.) as u32,
                ];
            }
            ensure!(frames.len() <= 64, "at most 64 contact-sheet frames");
            ensure!(
                size[0] as u64 * size[1] as u64 * 4 * frames.len().max(1) as u64 <= 256 << 20,
                "preview exceeds 256 MiB"
            );
            let mut renderer = wispy_render::Offscreen::new(&p, size)?;
            if gif {
                let duration = duration.unwrap_or(3.);
                ensure!(
                    duration.is_finite()
                        && duration > 0.
                        && duration <= 60.
                        && (1..=100).contains(&fps),
                    "duration must be (0,60], fps 1..100"
                );
                let n = (duration * fps as f32).ceil() as u32;
                ensure!(n <= 2000, "at most 2000 GIF frames");
                let mut writer = std::io::BufWriter::new(std::fs::File::create(out)?);
                wispy_render::encode_gif(
                    &mut writer,
                    (0..n).map(|i| renderer.frame(i as f32 / fps as f32)),
                    fps,
                )?;
                std::io::Write::flush(&mut writer)?;
            } else if !frames.is_empty() {
                let frames = frames
                    .into_iter()
                    .map(|t| renderer.frame(t))
                    .collect::<Result<Vec<_>>>()?;
                wispy_render::contact_sheet(&frames)?.save(out)?;
            } else {
                renderer.frame(time.unwrap_or(0.))?.save(out)?;
            }
            return Ok(());
        }
        Cli::Dev {
            command: Dev::Sample { out_dir },
        } => {
            wispy_scene::sample(&out_dir)?;
            println!("created {}", out_dir.display());
            return Ok(());
        }
        Cli::Daemon { action } => {
            let value = remote(
                if action == "stop" {
                    Command::Quit
                } else {
                    Command::Status
                },
                action == "start" && !args.no_start,
            )?;
            println!("{}", serde_json::to_string_pretty(&value)?);
            return Ok(());
        }
        Cli::Status => Command::Status,
        Cli::Displays => Command::Displays,
        Cli::List => Command::List,
        Cli::Import { path, apply } => Command::Import {
            path: std::fs::canonicalize(path)?.to_string_lossy().into(),
            apply,
        },
        Cli::Apply { id, monitor } => Command::Apply {
            id,
            monitor: monitor.map(|m| {
                m.parse::<u32>()
                    .map(wispy_platform::MonitorSelector::Id)
                    .unwrap_or_else(|_| wispy_platform::MonitorSelector::Key(m))
            }),
        },
        Cli::Remove { id } => Command::Remove { id },
        Cli::Pause => Command::Pause,
        Cli::Resume => Command::Resume,
        Cli::Get { key } => Command::Get { key },
        Cli::Set { key, value } => Command::Set {
            key,
            value: serde_json::from_str(&value).unwrap_or(serde_json::Value::String(value)),
        },
        Cli::Autostart { state } => Command::Autostart {
            enabled: match state.as_str() {
                "on" => Some(true),
                "off" => Some(false),
                _ => None,
            },
        },
        Cli::Bench { seconds, scene } => Command::Bench { seconds, scene },
    };
    let value = remote(command, may_start)?;
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        let error = if e
            .downcast_ref::<wispy_pipeline::ComplianceRefusal>()
            .is_some()
        {
            ApiError::new(ErrorCode::ComplianceRequired, &e)
        } else {
            ApiError::from_error(&e)
        };
        println!("{}", serde_json::json!({"error":error}));
        std::process::exit(match error.code {
            ErrorCode::DaemonNotRunning | ErrorCode::InvalidRequest => 2,
            ErrorCode::ComplianceRequired => 3,
            _ => 1,
        });
    }
}
fn image_model(model: Option<String>) -> String {
    model
        .or_else(|| std::env::var("WISPY_IMAGE_MODEL").ok())
        .unwrap_or_else(|| wispy_pipeline::api::DEFAULT_MODEL.into())
}

fn open_package(path: &std::path::Path) -> Result<wispy_scene::Package> {
    wispy_scene::Package::open(path).map_err(|e| {
        ApiError::new(
            if e.downcast_ref::<wispy_scene::UnsupportedVersion>()
                .is_some()
            {
                ErrorCode::UnsupportedVersion
            } else {
                ErrorCode::InvalidPackage
            },
            format!("{e:#}"),
        )
        .into()
    })
}
