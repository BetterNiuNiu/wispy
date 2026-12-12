# Command-line interface

`wispy --help` lists all commands. The CLI and adjacent `wispyd.exe` must have
the same version. Settings calls the CLI directly and reads JSON from stdout.

## Daemon lifecycle

Only `daemon start`, `apply ID`, and `import PATH --apply` start a missing daemon.
`install` also starts the installed daemon as its explicit lifecycle action.
The global `--no-start` flag prevents every start, including `daemon start` and
`install`; it can appear before or after a subcommand. Other commands require
an existing daemon. Offline authoring commands do not need a daemon.

`status`, `get`, `list`, `displays`, and `bench` never start a daemon. A missing
daemon returns exit 2 and `{"error":{"code":"daemon_not_running","message":"..."}}`.
`bench --scene ID` can change the selected wallpaper on an already running daemon.
Daemon launch detaches from the CLI and inherits no standard streams.

## JSON results

`status` includes `version`, `library_root` (absolute), `working_set_bytes`,
`paused`, `config`, and `outputs`. Each output includes `monitor`, `key`, `wallpaper`,
`paused`, `error`, `average_fps`, `recent_fps`, `frames_presented`, and `target_hz`.
The average covers daemon uptime; `recent_fps` counts presented frame intervals
in the last two seconds (or the shorter startup interval). Paused outputs report
zero recent fps. It is refreshed independently of settings polling.

`list` returns an array of manifest fields plus `fits`, `path` (absolute package
directory) and `preview_path` (absolute image path or null). The manifest's
`preview` field remains relative to the package. `library_root` and `path` avoid
requiring clients to reconstruct platform-specific storage locations.

`displays` returns numeric `id` labels and stable `key` identities, along with
name, desktop rectangle, size, refresh rate and primary status. The key is the
Windows monitor device interface path, falling back to its GDI name when that
path is unavailable. `apply ID --monitor SELECTOR` accepts either an `id` or a
`key` (quote device paths in the shell). Config wallpaper maps use stable keys;
legacy numeric map keys are migrated against the connected displays on load.
An absent legacy monitor's selection is preserved under `legacy-index:ID` so a
newly connected monitor cannot inherit that index accidentally.
Numeric labels may change after hot-plug or a primary-display change.

`import PATH --apply` returns `{id, warnings, applied, apply_error}`. If import
succeeds but apply fails, the command succeeds with `applied:false` and a
structured `apply_error:{code,message}`. The package is already in the library;
retry `apply ID` after resolving that error.

`bench` includes `cpu_percent_one_core`, `working_set_bytes`, and `monitors`.
CPU percentage is the change in daemon kernel + user CPU seconds divided by
monotonic elapsed seconds, multiplied by 100; parallel CPU work can exceed 100.
Unavailable measurements are null. If CPU cycles advance while the coarser CPU
accounting timer stays unchanged, percentage is null rather than a false zero.
`cpu_cycles` and `cpu_time_seconds` report raw deltas for diagnosis. Cycles are
not converted to seconds because their frequency is processor-dependent.
Rendering fps alone does not determine CPU use.

All failures print `{"error":{"code":"...","message":"..."}}` on stdout.
Clients must branch on `code`; messages can change or be localized. Help and
version requests print ordinary text and exit 0. Other successes retain each
command's existing JSON or offline authoring output.

| Code | Meaning |
| --- | --- |
| `daemon_not_running` | No daemon pipe exists for this instance; exit 2. |
| `daemon_start_failed` | Launch failed or readiness timed out. |
| `invalid_request` | Invalid command, arguments or IPC parameters; CLI exit 2. |
| `invalid_config` | Invalid setting type or value. |
| `invalid_package` | Package failed validation. |
| `unsupported_version` | Package requires a newer engine. |
| `wallpaper_not_found` | Library ID is missing. |
| `monitor_not_found` | Requested monitor is absent. |
| `wallpaper_exists` | Import would duplicate an ID. |
| `wallpaper_active` | Active wallpaper cannot be removed. |
| `busy` | Pipe/queue/benchmark busy, stopping, or outputs changed. |
| `ipc_error` | Transport, framing or protocol failure. |
| `io_error` | Filesystem or other I/O failure. |
| `compliance_required` | Required compliance declarations are missing; exit 3. |
| `install_error` | Installation/uninstallation could not complete. |
| `render_error` | Per-output render failure in status/benchmark results. |
| `internal_error` | An otherwise unclassified failure. |

Errors other than the exceptions above exit 1. IPC replies echo the request ID:
`{"id":42,"ok":false,"error":{"code":"wallpaper_not_found","message":"..."}}`.
Successful IPC replies use `{"id":42,"ok":true,"result":...}`. Requests are
newline-delimited JSON, e.g. `{"id":42,"command":"apply","params":{"id":"sample"}}`.

## Per-user installation

Extract the release ZIP, then run `wispy install`. It copies `wispy.exe`,
`wispyd.exe` and `wispy-settings.exe` from beside the CLI to
`%LOCALAPPDATA%\Programs\Wispy`, enables the current user's Run entry and starts
the daemon. No administrator rights are required. `wispy uninstall` stops the
daemon, disables autostart and removes that program folder. The wallpaper library
is retained; `--purge` deletes the library. Running from the installed folder
defers program-folder removal until the CLI exits. Shutdown waits for daemon and
settings processes whose executable is under the resolved prefix. Executables
are removed with bounded retries, then the install marker, then the empty
directory. Unknown files are preserved and listed in `remaining_files`.
An interrupted removal with only known executables remaining can be retried.
Without `--prefix`, uninstall first uses the CLI's own directory if it has a valid
Wispy install marker, then falls back to the default prefix. A discovered custom
prefix uses its isolated data/autostart backend. A missing installation returns
`install_error` with `no Wispy installation found at ...` before any process stop
or autostart change. Install/uninstall JSON paths use ordinary short Windows
paths; long paths and namespaces that need the verbatim prefix retain it.
Deferred removal reports `pending_removal:true` and `result_file` under the data
root; it omits `installed` until removal finishes. The helper records success or
`install_error` in that file after waiting for the CLI and daemon to exit.

`WISPY_HOME` overrides the data root and defaults the program prefix to
`WISPY_HOME/Programs/Wispy`. `--prefix DIR` overrides the program directory; with
no `WISPY_HOME`, its isolated data root is the sibling `DIR.data`. Data roots must
be outside the program directory. Either override selects an isolated file
autostart backend (`DATA/autostart.json`) instead of changing the real Run key.
An overridden home also isolates the daemon pipe and single-instance lock.
This mode is intended for portable use and tests; the file does not register an
OS login task. `--no-start install --prefix DIR` also suppresses daemon launch.
Tests use temporary prefixes and an injected fake lifecycle/autostart backend.

## Release archive

On Windows with the Rust MSVC toolchain and Windows SDK installed, run
`powershell -ExecutionPolicy Bypass -File scripts/package.ps1`. It builds all
three executables and creates `dist/wispy-VERSION-windows-x64.zip`, including the
license, public skill instructions, CLI/backend docs and `examples/sample.wisp`.
Backend implementation directories are excluded from the archive.
Run `python scripts/audit-release.py dist/wispy-VERSION-windows-x64.zip` to reject
source checkout paths in every PE payload, including nested archives. The check
derives the repository root and folder name from the script's location.
