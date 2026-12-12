# embed60

A standalone, disposable Rust/wgpu spike for Windows desktop embedding and native-resolution alpha-layer rendering. It is not part of the future engine workspace. Licensed GPL-3.0-or-later; see the repository's root `LICENSE`.

On Windows it uses plain Win32 windows and the DX12 backend. The scene has eight procedural, full-resolution RGBA8 textures by default. Every layer uses a 64×64-vertex grid with smooth vertex-shader wind, pinned at the top. Layers blend back to front with straight alpha. Textures, meshes, pipeline and render bundle are prepared at startup. Each frame updates one time uniform and submits the recorded layer draws. FIFO presentation, frame latency 1 and a high-resolution waitable timer follow the detected display refresh rather than imposing a 60 Hz cap. The timer uses absolute QPC deadlines, without spinning, as a guard against early DXGI returns; it does not establish scanout phase synchronization.

## Build and run

From the repository root:

```powershell
cargo build --release --manifest-path spikes/embed60/Cargo.toml
cargo clippy --manifest-path spikes/embed60/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path spikes/embed60/Cargo.toml

spikes/embed60/target/release/embed60.exe --windowed --bench 30
spikes/embed60/target/release/embed60.exe --windowed --layers 16 --bench 30
```

The window is borderless at the primary monitor's actual pixel size, does not activate, and ignores input. Another process's foreground application covering the monitor, or a Windows notification-busy state, can pause even a windowed benchmark. When the foreground window belongs to this process, notification-busy and foreground coverage are ignored. Session lock, minimization, D3D fullscreen and presentation pauses still apply. For a deliberate workload measurement with all visibility pauses disabled, add `--no-pause`; this choice is recorded in the JSON. It does not establish that pixels were visible on the display.

After reviewing the embedding code, run an embedded test with a bounded lifetime:

```powershell
spikes/embed60/target/release/embed60.exe --embed --duration 20
spikes/embed60/target/release/embed60.exe --embed --bench 30
```

Embedding is the default if `--windowed` is absent. Test Explorer restart, icon interaction, Show Desktop, lock/unlock, and wallpaper restoration on exit on the actual desktop. These behaviors require live validation; compiling this spike does not prove them.

## Options

| Flag | Meaning |
| --- | --- |
| `--windowed` | Normal borderless comparison window; conflicts with `--embed`. |
| `--embed` | Explicitly select desktop embedding (also the default). |
| `--layers N` | Layer count, 1–256; default 8. Native-resolution textures can consume considerable GPU memory. |
| `--bench S` | Warm up for 3 seconds after graphics initialization, then measure S wall-clock seconds, print/save JSON and exit. |
| `--duration S` | Exit after S seconds from worker startup, including scene initialization and pauses. An earlier exit marks a started benchmark incomplete. |
| `--no-pause` | Disable all visibility pauses. |
| `--log-level LEVEL` | `off`, `error`, `warn`, `info` (default), `debug`, or `trace`. Logs go to stderr. |
| `--present-path PATH` | `auto` (default), `hwnd`, or `direct-composition`; Windows DX12 comparison override. |

Ctrl+C and `WM_CLOSE` request orderly shutdown. The UI thread keeps dispatching while the render worker shuts down, then destroys the spike's windows. It never explicitly invalidates or redraws Progman.

## Windows embedding

Raised desktop detection requires both Progman's `WS_EX_NOREDIRECTIONBITMAP` style and a direct `SHELLDLL_DefView` child. The render window starts as a layered child of an invisible listener, then reparents to Progman with `WS_EX_LAYERED` already set and moves directly below DefView in child z-order. Auto presentation uses DirectComposition on this layout.

The Windows MSVC build embeds `app.manifest` to enable Windows 8+ layered child windows. Without that compatibility declaration, `CreateWindowExW` can reject the initial layered child even on Windows 11, with no last-error code. Debug logging includes window creation, shell handles and style bits, layout detection, parent selection, z-order and presentation path. Win32 failures include the API name and relevant handles; orderly cleanup logs each destroyed window.

The legacy path first looks for an existing Progman or top-level WorkerW containing DefView and the empty WorkerW behind it. If needed, it requests WorkerW creation with a bounded `SendMessageTimeout` (`0x052C`, wParam `0xD`, lParam `1`); it never sends this message with lParam `0`. It clears the layered style and parents to the empty WorkerW. Auto presentation uses the HWND swapchain. If HWND surface/device creation returns an error while embedded, it retries DirectComposition. Unsupported layouts are retried without modifying the shell's styles or destroying its windows.

In wgpu **27.0.1**, select the path using `BackendOptions.dx12.presentation_system`, with `wgpu_types::Dx12SwapchainKind::{DxgiFromHwnd,DxgiFromVisual}`. The visual variant makes a DirectComposition visual from the supplied HWND. These enums are in the explicit `wgpu-types` dependency in this version. The frame-latency option is `wgpu_types::Dx12UseFrameLatencyWaitableObject::Wait`. See the [versioned backend source](https://docs.rs/wgpu-types/27.0.1/src/wgpu_types/instance.rs.html).

A successful present cannot detect a layered-child window that remains visually blank. If the HWND override is blank, rerun the same test with `--present-path direct-composition` and compare visually. The JSON reports the selected path, not a claim of visible output.

An independent hidden **top-level** listener receives `TaskbarCreated` even while the renderer is an Explorer child. The worker rediscovers/reparents and recreates the surface; if Explorer destroyed the child, its owner thread creates a replacement. WndProcs and WinEvent callbacks only signal state and return. Shell discovery, notification queries, GPU waits and benchmark I/O run outside those callbacks on the worker. No embedding/restart/exit restoration claim is made until tested on Explorer.

Visibility uses `SHQueryUserNotificationState`, WTS lock/unlock notifications (plus an initial session snapshot), foreground/location WinEvent hooks, DWM frame bounds and a 250 ms fallback. Paused windows do not acquire, submit or present frames. The primary desktop's own Progman/WorkerW and taskbar windows are excluded from foreground coverage checks.

## Benchmark interpretation

One JSON object goes to stdout and the identical object is saved in `spike-data/m0/bench-<mode>-<unix-milliseconds>.json`, relative to the source package. Logs are separate on stderr. `measurement_seconds` is actual QPC wall time, including pauses; CPU is process kernel+user time as a percentage of **one core**, without dividing by logical CPU count. Peak working set includes initialization and staging, not just steady-state rendering; the MB field uses 1024² bytes.

Frame intervals use QPC immediately after consecutive present calls; they are CPU present cadence, not optical scanout measurements. The first measured present has no in-window predecessor. Pauses between measured presents remain in the intervals. `dropped_frames` counts intervals strictly greater than 1.5× the detected refresh period, not an estimate of individual missing vblanks. Percentiles use linear interpolation between sorted samples. Refresh uses DWM's primary composition timing, with the display mode frequency as fallback.

GPU p50/p99 cover sampled render passes, excluding present/vsync. Timestamp queries are used only when supported, with at most 2048 sample pairs and a stride chosen before measurement. They are resolved/read back once after measurement. `gpu_samples` reports coverage. GPU metrics are null without samples/support or if a renderer recreation discarded earlier queries. Frame and pause storage is reserved up front and bounded; overflow makes `complete` false. `renderer_recreations` records recovery. `complete` describes measurement completion, not a performance pass.

`pause_events` includes transitions during initialization/warm-up and measurement. Times are relative to measurement start, so warm-up events have negative times. `paused_at_measurement_start` and `visibility_pause_disabled` make paused or bypassed runs explicit.

## macOS code

The `cfg(target_os = "macos")` module uses objc2/AppKit: one borderless NSWindow per screen, `kCGDesktopWindowLevel`, `CanJoinAllSpaces | Stationary | IgnoresCycle`, ignored mouse events, backing-scale pixel dimensions, a Metal surface and `NSWindow.occlusionState` pauses. It is code-only and has not been compiled or run on macOS. The Windows benchmark metrics are not implemented there. Independent per-display pacing, Ctrl+C cleanup, display hotplug and native close handling still need a Mac implementation/validation pass.

```powershell
rustup target add aarch64-apple-darwin
cargo check --manifest-path spikes/embed60/Cargo.toml --target aarch64-apple-darwin
```
