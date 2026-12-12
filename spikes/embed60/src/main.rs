mod bench;
mod layout;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(windows, test))]
mod pacing;
mod render;
#[cfg(windows)]
mod windows;

use clap::Parser;

#[derive(Clone, Debug, Parser)]
#[command(about = "Desktop embedding and native-resolution alpha-layer pacing spike")]
pub struct Args {
    #[arg(long, conflicts_with = "embed")]
    windowed: bool,
    #[arg(long)]
    embed: bool,
    #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u32).range(1..=256))]
    layers: u32,
    #[arg(long, value_parser = positive_seconds)]
    bench: Option<f64>,
    #[arg(long, value_parser = positive_seconds)]
    duration: Option<f64>,
    #[arg(long)]
    no_pause: bool,
    #[arg(long, default_value = "info")]
    log_level: log::LevelFilter,
    /// Override automatic DX12 path selection for visual comparison on the live desktop.
    #[arg(long, value_enum, default_value_t = PresentPath::Auto)]
    present_path: PresentPath,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum PresentPath {
    Auto,
    Hwnd,
    DirectComposition,
}

fn positive_seconds(s: &str) -> Result<f64, String> {
    let n: f64 = s.parse().map_err(|_| "expected seconds".to_owned())?;
    if n.is_finite() && n > 0.0 && n <= 86400.0 {
        Ok(n)
    } else {
        Err("seconds must be finite and in (0, 86400]".into())
    }
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    env_logger::Builder::new()
        .filter_level(args.log_level)
        .filter_module("wgpu_hal", log::LevelFilter::Warn)
        .filter_module("wgpu_core", log::LevelFilter::Warn)
        .init();
    #[cfg(windows)]
    return windows::run(args);
    #[cfg(target_os = "macos")]
    return macos::run(args);
    #[cfg(not(any(windows, target_os = "macos")))]
    anyhow::bail!("Windows and macOS only");
}
