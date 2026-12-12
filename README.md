# Wispy

Wispy is a GPL-3.0-or-later layered live-wallpaper engine. The current runtime targets Windows 10/11 using DX12. Layers animate through deterministic procedural behaviors, with the same GPU renderer used for desktop output and offline previews. macOS support is planned.

Build with Rust and the Windows MSVC toolchain:

```powershell
cargo build --workspace --release
```

Keep `wispy.exe`, `wispyd.exe` and `wispy-settings.exe` together. Build the settings app separately with `cargo build --release --manifest-path apps/settings/Cargo.toml`, or run `scripts/package.ps1` to build all three and create a release ZIP under `dist/`. The tray menu offers pause/resume, settings, autostart and exit.

Only `daemon start`, `apply` and `import --apply` start a missing daemon. Read commands return JSON with code `daemon_not_running` and exit 2. Global `--no-start` suppresses every launch. See the [CLI contract](docs/cli.md) for fields, error codes and per-user `install` / `uninstall` commands.

```powershell
wispy dev sample sample-wallpaper
wispy validate sample-wallpaper
wispy pack sample-wallpaper -o sample.wisp
wispy preview sample.wisp --out preview.png --size 1920x1080
wispy preview sample.wisp --out frames.png --size 320x180 --frames 0,0.5,1,2
wispy preview sample.wisp --out preview.gif --duration 3 --fps 20
wispy import sample.wisp --apply
wispy displays
wispy status
wispy bench --seconds 5 --scene sample
wispy pause
wispy resume
wispy set fps_cap 0
wispy apply sample --monitor 1
wispy daemon stop
```

`wispy --help` lists all commands. Validation, packing and previews work offline. Packages contain JSON, PNG, WebP and optional text files only. Each monitor uses focus-aware cover fitting and its display-mode refresh rate. Visibility pause is enabled by default and never depends on battery power.

To build a wallpaper from a still image, install the two [agent Skills](skills/README.md).
The [layer backend contract](docs/layer-backends.md) documents plans, manual exports,
the optional public image API, assembly quality reports and background-only redraw.

```powershell
wispy layer --backend manual --plan plan.json --out layers
wispy assemble plan.json layers -o package
wispy fit package --all-monitors --mode crop
wispy preview package --size 1920x1080 --out fit.png
wispy pack package -o wallpaper.wisp
```

Runtime and preview select matching `fits/<width>x<height>/scene.json` variants
within 1% aspect, otherwise cover crop. Optional background redraw requires
complete safety, rights and consent declarations recorded with `wispy comply`;
refusals exit with code 3. Manual layering, assembly and crop fitting need no API key.

See [behavior parameters](docs/behaviors.md) for animation controls and limits. `dev sample` creates the procedural evening-meadow demo with every behavior. GIFs default to three seconds at 20 fps, up to 960 pixels wide. Contact sheets use a square grid in the requested timestamp order. Preview cursor input is centered. `status` includes per-output VRAM estimates; `bench` includes GPU timestamps when supported, working set and process CPU usage as a percentage of one core. `bench --scene` applies that library scene to all outputs.

For isolated development, set `WISPY_HOME` to a test directory, then run `wispyd --foreground-log --duration 15`. It contains `config.toml`, `library/` and rotating `logs/`. Without the override, configuration uses `%APPDATA%/Wispy` and library/logs use `%LOCALAPPDATA%/Wispy`.

Checks: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --workspace --release`.
