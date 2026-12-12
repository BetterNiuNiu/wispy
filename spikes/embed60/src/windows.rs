//! The HWND owner only dispatches messages. GPU waits, shell discovery, notification
//! queries, serialization, and reparenting run on the worker, never in a WndProc.
use crate::{
    bench::{self, GpuStats, PauseEvent, Report},
    layout::{self, Layout},
    render::Renderer,
    Args, PresentPath,
};
use ::windows::{
    core::{w, BOOL, PCWSTR, PWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{
            Console::*, LibraryLoader::*, Performance::*, ProcessStatus::*, RemoteDesktop::*,
            Threading::*,
        },
        UI::{Accessibility::*, HiDpi::*, Shell::*, WindowsAndMessaging::*},
    },
};
use anyhow::{Context, Result};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use std::{
    num::NonZeroIsize,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*},
        Condvar, Mutex,
    },
    time::{Duration, Instant},
};

static STOP: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);
static TARGET: AtomicUsize = AtomicUsize::new(0);
static SHELL_CHANGED: AtomicBool = AtomicBool::new(false);
static CHECK_VISIBILITY: AtomicBool = AtomicBool::new(true);
static LOCKED: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static WAKE: Condvar = Condvar::new();
static WAIT_LOCK: Mutex<()> = Mutex::new(());
const CLASS: PCWSTR = w!("WispyEmbed60Spike");

// Some Win32 failures do not set last-error. Never turn those into an
// HRESULT_FROM_WIN32(0) error saying "operation completed successfully".
fn win32_failure(error: WIN32_ERROR) -> anyhow::Error {
    if error == ERROR_SUCCESS {
        anyhow::anyhow!("returned failure without setting GetLastError")
    } else {
        ::windows::core::Error::from_hresult(error.to_hresult()).into()
    }
}

fn log_optional<T>(result: Result<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            log::debug!("optional Win32 operation failed: {error:#}");
            None
        }
    }
}

fn log_cleanup<T>(result: Result<T>) {
    if let Err(error) = result {
        log::warn!("Win32 operation failed: {error:#}");
    }
}

// Zero is a valid previous style/user value or coordinate displacement.
unsafe fn check_ambiguous_zero(value: isize) -> Result<isize> {
    let error = GetLastError();
    if value == 0 && error != ERROR_SUCCESS {
        Err(win32_failure(error))
    } else {
        Ok(value)
    }
}

unsafe fn window_long(window: HWND, index: WINDOW_LONG_PTR_INDEX) -> Result<isize> {
    SetLastError(ERROR_SUCCESS);
    let value = GetWindowLongPtrW(window, index);
    check_ambiguous_zero(value)
        .with_context(|| format!("GetWindowLongPtrW(hwnd={window:?}, index={index:?})"))
}

unsafe fn set_window_long(
    window: HWND,
    index: WINDOW_LONG_PTR_INDEX,
    value: isize,
) -> Result<isize> {
    SetLastError(ERROR_SUCCESS);
    let previous = SetWindowLongPtrW(window, index, value);
    check_ambiguous_zero(previous).with_context(|| {
        format!("SetWindowLongPtrW(hwnd={window:?}, index={index:?}, value={value:#x})")
    })
}

unsafe fn set_parent(window: HWND, parent: HWND) -> Result<HWND> {
    SetLastError(ERROR_SUCCESS);
    let result = SetParent(window, Some(parent));
    let error = GetLastError();
    match result {
        Ok(previous) => Ok(previous),
        Err(_) if error == ERROR_SUCCESS => Ok(HWND::default()),
        Err(_) => Err(win32_failure(error)),
    }
    .with_context(|| format!("SetParent(child={window:?}, new_parent={parent:?})"))
}

unsafe fn map_point(parent: HWND, point: &mut [POINT; 1]) -> Result<()> {
    SetLastError(ERROR_SUCCESS);
    let displacement = MapWindowPoints(None, Some(parent), point);
    check_ambiguous_zero(displacement as isize)
        .with_context(|| format!("MapWindowPoints(from=NULL/screen, to={parent:?})"))?;
    Ok(())
}

unsafe fn find_child(
    parent: Option<HWND>,
    after: Option<HWND>,
    name: PCWSTR,
) -> Result<Option<HWND>> {
    SetLastError(ERROR_SUCCESS);
    let result = FindWindowExW(parent, after, name, None);
    let error = GetLastError();
    match result {
        Ok(window) => Ok(Some(window)),
        Err(_) if error == ERROR_SUCCESS => Ok(None),
        Err(_) => Err(win32_failure(error)),
    }
    .with_context(|| {
        format!(
            "FindWindowExW(parent={parent:?}, after={after:?}, class={})",
            name.to_string().unwrap_or_default()
        )
    })
}

unsafe fn class_is(window: HWND, name: PCWSTR) -> Result<bool> {
    let mut buffer = [0_u16; 64];
    SetLastError(ERROR_SUCCESS);
    let len = GetClassNameW(window, &mut buffer) as usize;
    if len == 0 {
        return Err(win32_failure(GetLastError()))
            .with_context(|| format!("GetClassNameW(hwnd={window:?})"));
    }
    Ok(&buffer[..len] == name.as_wide())
}

unsafe fn initial_session_locked() -> bool {
    let mut buffer = PWSTR::null();
    let mut bytes = 0;
    if log_optional(
        WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        )
        .context("WTSQuerySessionInformationW(session=CURRENT, WTSSessionInfoEx, hwnd=N/A)"),
    )
    .is_none()
    {
        return false;
    }
    let locked = if bytes as usize >= std::mem::size_of::<WTSINFOEXW>() {
        let info = &*buffer.0.cast::<WTSINFOEXW>();
        info.Level == 1 && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32
    } else {
        false
    };
    WTSFreeMemory(buffer.0.cast());
    locked
}

fn hwnd(value: usize) -> HWND {
    HWND(value as *mut _)
}
fn wake() {
    WAKE.notify_all();
}
fn wait(ms: u64) {
    let guard = WAIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    drop(WAKE.wait_timeout(guard, Duration::from_millis(ms)));
}

unsafe extern "system" fn wndproc(window: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == TASKBAR_CREATED.load(Relaxed) && msg != 0 {
        SHELL_CHANGED.store(true, Release);
        wake();
        return LRESULT(0);
    }
    match msg {
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => {
            STOP.store(true, Release);
            wake();
            return LRESULT(0);
        }
        WM_DESTROY => {
            let _ = TARGET.compare_exchange(window.0 as usize, 0, AcqRel, Acquire);
            wake();
            return LRESULT(0);
        }
        WM_WTSSESSION_CHANGE => {
            match wp.0 as u32 {
                WTS_SESSION_LOCK => LOCKED.store(true, Release),
                WTS_SESSION_UNLOCK => LOCKED.store(false, Release),
                _ => {}
            }
            CHECK_VISIBILITY.store(true, Release);
            wake();
            return LRESULT(0);
        }
        WM_TIMER | WM_DISPLAYCHANGE | WM_DPICHANGED => {
            CHECK_VISIBILITY.store(true, Release);
            wake();
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        _ => {}
    }
    DefWindowProcW(window, msg, wp, lp)
}

unsafe extern "system" fn console(code: u32) -> BOOL {
    if matches!(
        code,
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_SHUTDOWN_EVENT
    ) {
        STOP.store(true, Release);
        wake();
        true.into()
    } else {
        false.into()
    }
}

unsafe extern "system" fn win_event(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND
        || (event == EVENT_OBJECT_LOCATIONCHANGE
            && object == OBJID_WINDOW.0
            && window == GetForegroundWindow())
    {
        CHECK_VISIBILITY.store(true, Release);
        wake();
    }
}

#[derive(Clone, Copy)]
struct Monitor {
    rect: RECT,
    size: [u32; 2],
    refresh: f64,
}

unsafe fn primary_monitor() -> Result<Monitor> {
    let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
    anyhow::ensure!(
        !monitor.0.is_null(),
        "MonitorFromPoint(point=(0,0), DEFAULTTOPRIMARY, hwnd=N/A) returned NULL"
    );
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    SetLastError(ERROR_SUCCESS);
    if !GetMonitorInfoW(monitor, &mut info as *mut _ as *mut MONITORINFO).as_bool() {
        return Err(win32_failure(GetLastError()))
            .with_context(|| format!("GetMonitorInfoW(monitor={monitor:?}, hwnd=N/A)"));
    }
    let rect = info.monitorInfo.rcMonitor;
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    anyhow::ensure!(
        EnumDisplaySettingsW(
            PCWSTR(info.szDevice.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut mode
        )
        .as_bool(),
        "EnumDisplaySettingsW(device={}, ENUM_CURRENT_SETTINGS, hwnd=N/A) returned FALSE",
        String::from_utf16_lossy(&info.szDevice).trim_end_matches('\0')
    );
    let mut timing = DWM_TIMING_INFO {
        cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    let refresh = if log_optional(
        DwmGetCompositionTimingInfo(HWND::default(), &mut timing)
            .context("DwmGetCompositionTimingInfo(hwnd=NULL)"),
    )
    .is_some()
        && timing.rateRefresh.uiDenominator > 0
    {
        timing.rateRefresh.uiNumerator as f64 / timing.rateRefresh.uiDenominator as f64
    } else {
        mode.dmDisplayFrequency.max(1) as f64
    };
    log::info!(
        "primary monitor virtual rect=({}, {})..({}, {}) refresh={:.4}Hz mode={}Hz",
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        refresh,
        mode.dmDisplayFrequency
    );
    Ok(Monitor {
        rect,
        size: [
            (rect.right - rect.left) as u32,
            (rect.bottom - rect.top) as u32,
        ],
        refresh,
    })
}

#[derive(Clone, Copy)]
struct Host {
    parent: HWND,
    defview: HWND,
    layout: Layout,
}

#[derive(Default)]
struct HostSearch {
    host: Option<Host>,
    error: Option<anyhow::Error>,
}

unsafe fn legacy_at(window: HWND) -> Result<Option<Host>> {
    let Some(defview) = find_child(Some(window), None, w!("SHELLDLL_DefView"))? else {
        return Ok(None);
    };
    // Older shells can put DefView directly under Progman; both are valid icon hosts.
    if !class_is(window, w!("WorkerW"))? && !class_is(window, w!("Progman"))? {
        return Ok(None);
    }
    log::debug!("legacy icon host={window:?} DefView={defview:?}");
    if let Some(behind) = find_child(None, Some(window), w!("WorkerW"))? {
        log::debug!("legacy WorkerW behind icon host={behind:?}");
        if find_child(Some(behind), None, w!("SHELLDLL_DefView"))?.is_none() {
            return Ok(Some(Host {
                parent: behind,
                defview,
                layout: Layout::Legacy,
            }));
        }
    }
    Ok(None)
}

unsafe extern "system" fn find_legacy(window: HWND, data: LPARAM) -> BOOL {
    let search = &mut *(data.0 as *mut HostSearch);
    match legacy_at(window) {
        Ok(Some(host)) => search.host = Some(host),
        Ok(None) => return true.into(),
        Err(error) => search.error = Some(error),
    }
    // A deliberate stop is NOT an EnumWindows failure. Avoid stale callback errors.
    SetLastError(ERROR_SUCCESS);
    false.into()
}

fn enumeration_result(result: Result<()>, search: &mut HostSearch) -> Result<()> {
    if let Some(error) = search.error.take() {
        return Err(error);
    }
    if search.host.is_some() {
        Ok(())
    } else {
        result
    }
}

unsafe fn legacy_host(progman: HWND) -> Result<Option<Host>> {
    let mut search = HostSearch::default();
    SetLastError(ERROR_SUCCESS);
    let result = EnumWindows(
        Some(find_legacy),
        LPARAM(&mut search as *mut HostSearch as isize),
    );
    let error = GetLastError();
    enumeration_result(result.map_err(|_| win32_failure(error)), &mut search)
        .with_context(|| format!("EnumWindows(legacy host search, Progman={progman:?})"))?;
    Ok(search.host)
}

unsafe fn discover_host() -> Result<Host> {
    // FindWindowW does not set last-error when no matching window exists.
    let progman = FindWindowW(w!("Progman"), None).map_err(|_| {
        anyhow::anyhow!(
            "FindWindowW(class=Progman, parent=NULL) found no window on this desktop/session"
        )
    })?;
    log::debug!("shell Progman={progman:?}");
    let defview = find_child(Some(progman), None, w!("SHELLDLL_DefView"))?.unwrap_or_default();
    let progman_style = window_long(progman, GWL_EXSTYLE)? as u32;
    let style = window_long(progman, GWL_STYLE)? as u32;
    let detected = layout::detect(progman_style, !defview.0.is_null(), false);
    log::debug!("shell layout probe={detected:?} Progman={progman:?} DefView={defview:?} style={style:#010x} ex_style={progman_style:#010x}");
    if detected == Layout::Raised {
        log::debug!(
            "detected layout=Raised parent=Progman {progman:?}; WorkerW search unnecessary"
        );
        return Ok(Host {
            parent: progman,
            defview,
            layout: Layout::Raised,
        });
    }
    if let Some(host) = legacy_host(progman)? {
        log::debug!(
            "detected layout=Legacy parent=WorkerW {:?} DefView={:?}",
            host.parent,
            host.defview
        );
        return Ok(host);
    }
    // Undocumented shell request, bounded even if Explorer is hung. Never in WndProc.
    // Only use the authorized creation request (0xD/1); never send lParam=0.
    let mut reply = 0;
    log::debug!(
        "SendMessageTimeoutW(Progman={progman:?}, msg=0x052c, wParam=0xD, lParam=1, timeout=500ms)"
    );
    SetLastError(ERROR_SUCCESS);
    let sent = SendMessageTimeoutW(
        progman,
        0x052C,
        WPARAM(0xD),
        LPARAM(1),
        SMTO_ABORTIFHUNG | SMTO_NORMAL,
        500,
        Some(&mut reply),
    );
    // Unlike SetParent, a zero result really is failure/timeout even with error=0.
    if sent.0 == 0 {
        return Err(win32_failure(GetLastError()))
            .with_context(|| format!("SendMessageTimeoutW(Progman={progman:?}, msg=0x052c, wParam=0xD, lParam=1, timeout=500ms)"));
    }
    log::debug!("WorkerW creation message delivered; reply={reply:#x}");
    let found = legacy_host(progman)?.with_context(|| format!("no supported legacy WorkerW pair after discovery (Progman={progman:?}, DefView={defview:?}); desktop left untouched"))?;
    debug_assert_eq!(
        layout::detect(progman_style, !defview.0.is_null(), true),
        Layout::Legacy
    );
    log::debug!(
        "detected layout=Legacy parent=WorkerW {:?} DefView={:?}",
        found.parent,
        found.defview
    );
    Ok(found)
}

unsafe fn embed(window: HWND, host: Host, monitor: Monitor) -> Result<()> {
    // Layered is set BEFORE SetParent; legacy HWND flip presentation must not be layered.
    let ex = WS_EX_NOACTIVATE
        | WS_EX_TRANSPARENT
        | WS_EX_TOOLWINDOW
        | if host.layout == Layout::Raised {
            WS_EX_LAYERED
        } else {
            WINDOW_EX_STYLE(0)
        };
    log::debug!("embedding hwnd={window:?} layout={:?} parent={:?} DefView={:?} target_style={:#010x} target_ex_style={:#010x}", host.layout, host.parent, host.defview, (WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN).0, ex.0);
    set_window_long(window, GWL_EXSTYLE, ex.0 as isize)?;
    set_window_long(
        window,
        GWL_STYLE,
        (WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN).0 as isize,
    )?;
    let old = set_parent(window, host.parent)?;
    log::debug!(
        "SetParent child={window:?} previous_parent={old:?} chosen_parent={:?}",
        host.parent
    );
    if host.layout == Layout::Raised {
        SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA).with_context(|| {
            format!(
                "SetLayeredWindowAttributes(hwnd={window:?}, parent={:?}, alpha=255)",
                host.parent
            )
        })?;
    }
    let mut point = [POINT {
        x: monitor.rect.left,
        y: monitor.rect.top,
    }];
    map_point(host.parent, &mut point)?;
    let after = if host.layout == Layout::Raised {
        host.defview
    } else {
        HWND_BOTTOM
    };
    log::debug!("z-order placement hwnd={window:?} parent={:?} insert_after={after:?} ({}) client=({}, {}) size={}x{}", host.parent, if host.layout == Layout::Raised { "below DefView" } else { "HWND_BOTTOM" }, point[0].x, point[0].y, monitor.size[0], monitor.size[1]);
    SetWindowPos(
        window,
        Some(after),
        point[0].x,
        point[0].y,
        monitor.size[0] as i32,
        monitor.size[1] as i32,
        SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
    )
    .with_context(|| {
        format!(
            "SetWindowPos(hwnd={window:?}, parent={:?}, insert_after={after:?})",
            host.parent
        )
    })?;
    log::info!("embedded layout={:?}; no shell invalidation", host.layout);
    Ok(())
}

unsafe fn window_process(window: HWND) -> Result<u32> {
    let mut process = 0;
    SetLastError(ERROR_SUCCESS);
    if GetWindowThreadProcessId(window, Some(&mut process)) == 0 {
        return Err(win32_failure(GetLastError()))
            .with_context(|| format!("GetWindowThreadProcessId(hwnd={window:?})"));
    }
    Ok(process)
}

fn notification_pause(
    state: QUERY_USER_NOTIFICATION_STATE,
    own_foreground: bool,
) -> Option<&'static str> {
    if state == QUNS_BUSY && !own_foreground {
        Some("notification_busy")
    } else if state == QUNS_RUNNING_D3D_FULL_SCREEN {
        Some("d3d_fullscreen")
    } else if state == QUNS_PRESENTATION_MODE {
        Some("presentation_mode")
    } else {
        None
    }
}

fn coverage_pause(own_foreground: bool, rect: RECT, monitor: RECT) -> Option<&'static str> {
    if !own_foreground
        && rect.left <= monitor.left
        && rect.top <= monitor.top
        && rect.right >= monitor.right
        && rect.bottom >= monitor.bottom
    {
        Some("foreground_covers_primary")
    } else {
        None
    }
}

unsafe fn pause_reason(window: HWND, monitor: Monitor) -> Option<&'static str> {
    if LOCKED.load(Acquire) {
        return Some("session_locked");
    }
    if IsIconic(window).as_bool() {
        return Some("window_minimized");
    }
    // Notification busy can be caused by our own borderless comparison window.
    // Resolve ownership before querying that state, and exempt all our HWNDs.
    let fg = GetForegroundWindow(); // NULL means no foreground window, not an error.
    let own_foreground = !fg.0.is_null()
        && log_optional(window_process(fg)).is_some_and(|pid| pid == GetCurrentProcessId());
    if let Some(state) = log_optional(SHQueryUserNotificationState().with_context(|| {
        format!("SHQueryUserNotificationState(foreground={fg:?}, target={window:?})")
    })) {
        if let Some(reason) = notification_pause(state, own_foreground) {
            return Some(reason);
        }
    }
    if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
        return None;
    }
    if log_optional(class_is(fg, w!("Progman"))) == Some(true)
        || log_optional(class_is(fg, w!("WorkerW"))) == Some(true)
        || log_optional(class_is(fg, w!("Shell_TrayWnd"))) == Some(true)
    {
        return None;
    }
    let mut cloaked: u32 = 0;
    log_optional(
        DwmGetWindowAttribute(fg, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4)
            .with_context(|| format!("DwmGetWindowAttribute(hwnd={fg:?}, DWMWA_CLOAKED)")),
    );
    if cloaked != 0 {
        return None;
    }
    let mut rect = RECT::default();
    if log_optional(
        DwmGetWindowAttribute(
            fg,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .with_context(|| {
            format!("DwmGetWindowAttribute(hwnd={fg:?}, DWMWA_EXTENDED_FRAME_BOUNDS)")
        }),
    )
    .is_none()
        && log_optional(
            GetWindowRect(fg, &mut rect).with_context(|| format!("GetWindowRect(hwnd={fg:?})")),
        )
        .is_none()
    {
        return None;
    }
    coverage_pause(own_foreground, rect, monitor.rect)
}

fn qpc() -> i64 {
    let mut t = 0;
    unsafe {
        // Guaranteed to succeed on supported Windows versions (XP and later).
        QueryPerformanceCounter(&mut t).expect("QueryPerformanceCounter(hwnd=N/A)");
    }
    t
}
fn frequency() -> Result<f64> {
    let mut f = 0;
    unsafe {
        QueryPerformanceFrequency(&mut f).context("QueryPerformanceFrequency(hwnd=N/A)")?;
    }
    Ok(f as f64)
}
fn process_cpu() -> Result<u64> {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
        .context("GetProcessTimes(process=CURRENT, hwnd=N/A)")?;
    }
    let ticks = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    Ok(ticks(kernel) + ticks(user))
}
fn peak_memory() -> Result<f64> {
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
        .context("GetProcessMemoryInfo(process=CURRENT, hwnd=N/A)")?;
    }
    Ok(counters.PeakWorkingSetSize as f64 / (1024. * 1024.))
}

struct Pacer {
    timer: HANDLE,
    schedule: crate::pacing::Schedule,
    frequency: f64,
}

impl Pacer {
    unsafe fn new(refresh: f64, frequency: f64) -> Result<Self> {
        let timer = CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
        .context("CreateWaitableTimerExW(HIGH_RESOLUTION, hwnd=N/A)")?;
        Ok(Self {
            timer,
            schedule: crate::pacing::Schedule::new(refresh, frequency),
            frequency,
        })
    }

    unsafe fn wait(&mut self) -> Result<()> {
        let now = qpc() as f64;
        let deadline = self.schedule.deadline(now);
        if deadline > now {
            let relative_100ns =
                -(((deadline - now) * 10_000_000. / self.frequency).ceil() as i64).max(1);
            SetWaitableTimerEx(self.timer, &relative_100ns, 0, None, None, None, 0)
                .with_context(|| format!("SetWaitableTimerEx(timer={:?}, hwnd=N/A)", self.timer))?;
            let status = WaitForSingleObject(self.timer, 1500);
            if status == WAIT_FAILED {
                return Err(win32_failure(GetLastError())).with_context(|| {
                    format!(
                        "WaitForSingleObject(timer={:?}, timeout=1500ms, hwnd=N/A)",
                        self.timer
                    )
                });
            }
            anyhow::ensure!(
                status == WAIT_OBJECT_0,
                "WaitForSingleObject(timer={:?}, timeout=1500ms, hwnd=N/A) returned {status:?}",
                self.timer
            );
        }
        Ok(())
    }
}

impl Drop for Pacer {
    fn drop(&mut self) {
        unsafe {
            log_cleanup(
                CancelWaitableTimer(self.timer).with_context(|| {
                    format!("CancelWaitableTimer(timer={:?}, hwnd=N/A)", self.timer)
                }),
            );
            log_cleanup(
                CloseHandle(self.timer)
                    .with_context(|| format!("CloseHandle(timer={:?}, hwnd=N/A)", self.timer)),
            );
        }
    }
}

unsafe fn worker(args: Args, monitor: Monitor) -> Result<()> {
    let freq = frequency()?;
    let mut pacer = Pacer::new(monitor.refresh, freq)?;
    let mut render: Option<Renderer> = None;
    let mut bound_window = HWND::default();
    let mut host: Option<Host> = None;
    let start = Instant::now();
    let start_qpc = qpc();
    LOCKED.store(initial_session_locked(), Release);
    let mut ready_at: Option<Instant> = None;
    let mut next_check = Instant::now();
    let mut last_retry = Instant::now() - Duration::from_secs(1);
    let mut paused: Option<&str> = None;
    let bench_secs = args.bench.unwrap_or(0.);
    // Fixed storage: never grow vectors in the frame loop, even for a long run.
    let capacity = ((bench_secs * monitor.refresh.max(1000.) * 2.) as usize + 16).min(2_000_000);
    let mut intervals = Vec::with_capacity(capacity);
    let mut pause_events = Vec::with_capacity(4096);
    let mut measure_start: Option<(i64, u64)> = None;
    let mut paused_at_start = false;
    let mut last_present = None;
    let mut frames = 0_u64;
    let mut surface_errors = 0_u64;
    let mut complete = false;
    let mut storage_overflow = false;
    let mut renderer_recreations = 0;
    let mut last_info = None;
    let mut last_path = String::new();
    while !STOP.load(Acquire) {
        if args
            .duration
            .is_some_and(|d| start.elapsed().as_secs_f64() >= d)
        {
            break;
        }
        if let Some((t, _)) = measure_start {
            if (qpc() - t) as f64 / freq >= bench_secs {
                complete = true;
                break;
            }
        }
        let window = hwnd(TARGET.load(Acquire));
        if window.0.is_null() || !IsWindow(Some(window)).as_bool() {
            render.take();
            bound_window = HWND::default();
            host = None;
            wait(25);
            continue;
        }
        let shell_changed = SHELL_CHANGED.swap(false, AcqRel);
        let host_lost = host.is_some_and(|h| !IsWindow(Some(h.parent)).as_bool());
        if window != bound_window || shell_changed || host_lost {
            render.take();
            host = None;
            bound_window = HWND::default();
        }
        if render.is_none() {
            if last_retry.elapsed() < Duration::from_millis(250) {
                wait(25);
                continue;
            }
            last_retry = Instant::now();
            if !args.windowed {
                match discover_host().and_then(|h| {
                    embed(window, h, monitor)?;
                    Ok(h)
                }) {
                    Ok(h) => host = Some(h),
                    Err(e) => {
                        log::warn!("embedding deferred: {e:#}");
                        wait(250);
                        continue;
                    }
                }
            }
            let composition = match args.present_path {
                PresentPath::Auto => host.is_some_and(|h| h.layout == Layout::Raised),
                PresentPath::Hwnd => false,
                PresentPath::DirectComposition => true,
            };
            log::debug!(
                "present path selected={} hwnd={window:?} requested={:?} layout={:?}",
                if composition {
                    "DirectComposition"
                } else {
                    "HWND"
                },
                args.present_path,
                host.map(|h| h.layout)
            );
            let display = RawDisplayHandle::Windows(WindowsDisplayHandle::new());
            let raw = RawWindowHandle::Win32(Win32WindowHandle::new(
                NonZeroIsize::new(window.0 as isize).context("null HWND")?,
            ));
            render = Some(
                match Renderer::new(
                    display,
                    raw,
                    monitor.size,
                    args.layers,
                    composition,
                    args.bench,
                    monitor.refresh,
                ) {
                    Ok(r) => r,
                    Err(e) if !composition && !args.windowed => {
                        log::warn!(
                            "HWND presentation creation failed ({e:#}); retrying DirectComposition"
                        );
                        Renderer::new(
                            display,
                            raw,
                            monitor.size,
                            args.layers,
                            true,
                            args.bench,
                            monitor.refresh,
                        )
                        .with_context(|| {
                            format!("Renderer::new(DirectComposition fallback, hwnd={window:?})")
                        })?
                    }
                    Err(e) => return Err(e),
                },
            );
            bound_window = window;
            if ready_at.is_some() {
                renderer_recreations += 1;
            }
            ready_at.get_or_insert_with(Instant::now);
            let r = render.as_ref().unwrap();
            log::debug!("present path initialized={} hwnd={window:?}", r.path);
            last_info = Some(r.info.clone());
            last_path.clone_from(&r.path);
        }
        let warm = ready_at.unwrap().elapsed().as_secs_f64() >= 3.;
        if args.bench.is_some() && warm && measure_start.is_none() {
            measure_start = Some((qpc(), process_cpu()?));
            paused_at_start = paused.is_some();
            log::info!(
                "benchmark measuring {} seconds after 3 second warm-up",
                bench_secs
            );
        }
        if let Some((t, _)) = measure_start {
            if (qpc() - t) as f64 / freq >= bench_secs {
                complete = true;
                break;
            }
        }
        if CHECK_VISIBILITY.swap(false, AcqRel) || Instant::now() >= next_check {
            next_check = Instant::now() + Duration::from_millis(250);
            let reason = if args.no_pause {
                None
            } else {
                pause_reason(window, monitor)
            };
            if reason != paused {
                log::info!(
                    "{}: {}",
                    if reason.is_some() { "pause" } else { "resume" },
                    reason.or(paused).unwrap_or("visible")
                );
                if pause_events.len() < pause_events.capacity() {
                    pause_events.push(PauseEvent {
                        seconds: (qpc() - start_qpc) as f64 / freq,
                        paused: reason.is_some(),
                        reason: reason.or(paused).unwrap_or("visible"),
                    });
                } else {
                    storage_overflow = true;
                }
                paused = reason;
            }
        }
        if paused.is_some() {
            pacer.schedule.reset();
            wait(250);
            continue;
        }
        pacer.wait()?;
        if STOP.load(Acquire) {
            break;
        }
        if let Some((t, _)) = measure_start {
            if (qpc() - t) as f64 / freq >= bench_secs {
                complete = true;
                break;
            }
        }
        let measuring = measure_start.is_some();
        let frame_result = render
            .as_mut()
            .unwrap()
            .frame(start.elapsed().as_secs_f32(), measuring);
        let presented = match frame_result {
            Ok(presented) => presented,
            Err(_)
                if TARGET.load(Acquire) != bound_window.0 as usize
                    || SHELL_CHANGED.load(Acquire)
                    || !IsWindow(Some(bound_window)).as_bool() =>
            {
                continue
            }
            Err(error) => return Err(error),
        };
        if presented {
            let now = qpc();
            if let Some((t, _)) = measure_start {
                frames += 1;
                // First present has no present-to-present predecessor in the measurement.
                if let Some(previous) = last_present {
                    if previous >= t {
                        if intervals.len() < intervals.capacity() {
                            intervals.push((now - previous) as f64 * 1000. / freq);
                        } else {
                            storage_overflow = true;
                        }
                    }
                }
            }
            last_present = Some(now);
        } else {
            surface_errors += 1;
            wait(10);
        }
    }
    let end_qpc = qpc();
    let end_cpu = process_cpu()?;
    if let Some((t, cpu)) = measure_start {
        let elapsed = (end_qpc - t) as f64 / freq;
        let info = last_info.context("no adapter during benchmark")?;
        // A shell restart discards that device's query set. Do not misrepresent
        // a surviving subset as the GPU distribution for the complete run.
        let gpu = if renderer_recreations == 0 {
            if let Some(r) = render.as_ref() {
                r.gpu_times()?
            } else {
                vec![]
            }
        } else {
            vec![]
        };
        for event in &mut pause_events {
            event.seconds -= (t - start_qpc) as f64 / freq;
        }
        let gpu_stats = bench::stats(&gpu).map(|s| GpuStats {
            p50: s.p50,
            p99: s.p99,
        });
        let report = Report {
            refresh_hz: monitor.refresh,
            frames_presented: frames,
            measurement_seconds: elapsed,
            average_fps: frames as f64 / elapsed,
            frame_interval_ms: bench::stats(&intervals),
            dropped_frames: bench::dropped(&intervals, monitor.refresh),
            gpu_time_ms: gpu_stats,
            gpu_samples: gpu.len(),
            process_cpu_percent_one_core: end_cpu.saturating_sub(cpu) as f64
                / 10_000_000.
                / elapsed
                * 100.,
            peak_working_set_mb: peak_memory()?,
            adapter: info.name,
            backend: format!("{:?}", info.backend),
            present_path: last_path,
            mode: if args.windowed {
                "windowed"
            } else {
                "embedded"
            }
            .into(),
            layers: args.layers,
            resolution: monitor.size,
            pause_events,
            paused_at_measurement_start: paused_at_start,
            visibility_pause_disabled: args.no_pause,
            renderer_recreations,
            pacing: "FIFO + DXGI latency wait + QPC high-resolution timer",
            surface_errors,
            complete: complete && !storage_overflow,
        };
        let path = bench::save(&report)?;
        log::info!("benchmark saved to {}", path.display());
    } else if args.bench.is_some() {
        anyhow::bail!("stopped before benchmark warm-up completed");
    }
    // Drop surface/device before the UI thread destroys the final window.
    drop(render);
    Ok(())
}

unsafe fn create_target(listener: HWND, monitor: Monitor, windowed: bool) -> Result<HWND> {
    let ex = WS_EX_NOACTIVATE
        | WS_EX_TRANSPARENT
        | WS_EX_TOOLWINDOW
        | if windowed {
            WINDOW_EX_STYLE(0)
        } else {
            WS_EX_LAYERED
        };
    let style = if windowed { WS_POPUP } else { WS_CHILD } | WS_CLIPSIBLINGS | WS_CLIPCHILDREN;
    let parent = if windowed { None } else { Some(listener) };
    let instance = GetModuleHandleW(None)
        .with_context(|| format!("GetModuleHandleW(target, parent={parent:?})"))?;
    log::debug!(
        "creating target parent={parent:?} style={:#010x} ex_style={:#010x} windowed={windowed}",
        style.0,
        ex.0
    );
    SetLastError(ERROR_SUCCESS);
    let window = CreateWindowExW(
        ex,
        CLASS,
        w!("embed60"),
        style,
        monitor.rect.left,
        monitor.rect.top,
        monitor.size[0] as i32,
        monitor.size[1] as i32,
        parent,
        None,
        Some(instance.into()),
        None,
    )
    .map_err(|_| win32_failure(GetLastError()))
    .with_context(|| {
        format!("CreateWindowExW(target, parent={parent:?}, style={:#010x}, ex_style={:#010x}, windowed={windowed})", style.0, ex.0)
    })?;
    log::debug!("created target hwnd={window:?} parent={parent:?}");
    if windowed {
        // ShowWindow reports PREVIOUS visibility; zero is normal on first show.
        let was_visible = ShowWindow(window, SW_SHOWNOACTIVATE).as_bool();
        log::debug!(
            "ShowWindow(hwnd={window:?}, SW_SHOWNOACTIVATE) previously_visible={was_visible}"
        );
    }
    TARGET.store(window.0 as usize, Release);
    Ok(window)
}

#[derive(Default)]
struct UiResources {
    instance: HINSTANCE,
    listener: HWND,
    target: HWND,
    hooks: [HWINEVENTHOOK; 2],
    timer: bool,
    session_notifications: bool,
    console_handler: bool,
}

unsafe fn destroy_owned_window(window: HWND, role: &str) -> Result<()> {
    if window.0.is_null() {
        return Ok(());
    }
    if IsWindow(Some(window)).as_bool() {
        anyhow::ensure!(
            window_process(window)? == GetCurrentProcessId(),
            "DestroyWindow({role}={window:?}) refused: HWND now belongs to another process"
        );
        DestroyWindow(window).with_context(|| format!("DestroyWindow({role}={window:?})"))?;
    }
    anyhow::ensure!(
        !IsWindow(Some(window)).as_bool(),
        "DestroyWindow({role}={window:?}) left window alive"
    );
    log::info!("window destroyed role={role} hwnd={window:?}");
    Ok(())
}

impl Drop for UiResources {
    fn drop(&mut self) {
        unsafe {
            if self.timer {
                log_cleanup(
                    KillTimer(Some(self.listener), 1)
                        .with_context(|| format!("KillTimer(listener={:?}, id=1)", self.listener)),
                );
            }
            for hook in self.hooks {
                if !hook.0.is_null() {
                    SetLastError(ERROR_SUCCESS);
                    log_cleanup(
                        UnhookWinEvent(hook)
                            .ok()
                            .map_err(|_| win32_failure(GetLastError()))
                            .with_context(|| {
                                format!(
                                    "UnhookWinEvent(hook={hook:?}, listener={:?})",
                                    self.listener
                                )
                            }),
                    );
                }
            }
            if self.session_notifications {
                log_cleanup(
                    WTSUnRegisterSessionNotification(self.listener).with_context(|| {
                        format!(
                            "WTSUnRegisterSessionNotification(listener={:?})",
                            self.listener
                        )
                    }),
                );
            }
            if self.console_handler {
                log_cleanup(
                    SetConsoleCtrlHandler(Some(console), false)
                        .context("SetConsoleCtrlHandler(remove, hwnd=N/A)"),
                );
            }
            log_cleanup(destroy_owned_window(self.target, "target"));
            log_cleanup(destroy_owned_window(self.listener, "listener"));
            if !self.instance.0.is_null() {
                log_cleanup(
                    UnregisterClassW(CLASS, Some(self.instance)).with_context(|| {
                        format!(
                            "UnregisterClassW(WispyEmbed60Spike, instance={:?}, hwnd=N/A)",
                            self.instance
                        )
                    }),
                );
            }
        }
    }
}

unsafe fn install_hook(event: u32, listener: HWND) -> HWINEVENTHOOK {
    SetLastError(ERROR_SUCCESS);
    let hook = SetWinEventHook(
        event,
        event,
        None,
        Some(win_event),
        0,
        0,
        WINEVENT_OUTOFCONTEXT,
    );
    if hook.0.is_null() {
        log_cleanup(Err::<(), _>(win32_failure(GetLastError()))
            .with_context(|| format!("SetWinEventHook(event={event:#x}, listener={listener:?}); using 250ms fallback")));
    }
    hook
}

pub fn run(args: Args) -> Result<()> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .context("SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2, hwnd=N/A)")?;
        let monitor = primary_monitor()?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(None)
                .context("GetModuleHandleW(window class, hwnd=N/A)")?
                .into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        SetLastError(ERROR_SUCCESS);
        if RegisterClassW(&class) == 0 {
            return Err(win32_failure(GetLastError()))
                .context("RegisterClassW(WispyEmbed60Spike, hwnd=N/A)");
        }
        let mut ui = UiResources {
            instance: class.hInstance,
            ..Default::default()
        };
        SetLastError(ERROR_SUCCESS);
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        if taskbar_created == 0 {
            return Err(win32_failure(GetLastError()))
                .context("RegisterWindowMessageW(TaskbarCreated, hwnd=N/A)");
        }
        TASKBAR_CREATED.store(taskbar_created, Release);
        // A message-only window would NOT receive the shell's broadcast.
        SetLastError(ERROR_SUCCESS);
        let listener = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            w!("embed60 shell listener"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(class.hInstance),
            None,
        ).map_err(|_| win32_failure(GetLastError()))
            .context("CreateWindowExW(shell listener, parent=NULL, style=WS_POPUP, ex_style=TOOLWINDOW|NOACTIVATE)")?;
        ui.listener = listener;
        log::debug!("created top-level shell listener={listener:?}");
        WTSRegisterSessionNotification(listener, NOTIFY_FOR_THIS_SESSION)
            .with_context(|| format!("WTSRegisterSessionNotification(listener={listener:?})"))?;
        ui.session_notifications = true;
        SetConsoleCtrlHandler(Some(console), true)
            .context("SetConsoleCtrlHandler(add, hwnd=N/A)")?;
        ui.console_handler = true;
        ui.hooks = [
            install_hook(EVENT_SYSTEM_FOREGROUND, listener),
            install_hook(EVENT_OBJECT_LOCATIONCHANGE, listener),
        ];
        SetLastError(ERROR_SUCCESS);
        if SetTimer(Some(listener), 1, 250, None) == 0 {
            return Err(win32_failure(GetLastError()))
                .with_context(|| format!("SetTimer(listener={listener:?}, id=1, interval=250ms)"));
        }
        ui.timer = true;
        ui.target = create_target(listener, monitor, args.windowed)?;
        let windowed = args.windowed;
        let worker = std::thread::Builder::new()
            .name("render-and-shell".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(|| worker(args, monitor));
                DONE.store(true, Release);
                wake();
                outcome.unwrap_or_else(|_| Err(anyhow::anyhow!("render worker panicked")))
            })
            .context("spawn render-and-shell worker")?;
        let mut message = MSG::default();
        let mut ui_error = None;
        while !DONE.load(Acquire) {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    STOP.store(true, Release);
                    wake();
                }
                // FALSE only means no character message was generated.
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            if TARGET.load(Acquire) == 0 && !STOP.load(Acquire) {
                // Explorer may destroy its cross-process children during restart.
                match create_target(listener, monitor, windowed) {
                    Ok(target) => {
                        ui.target = target;
                        SHELL_CHANGED.store(true, Release);
                        wake();
                    }
                    Err(error) => {
                        ui_error = Some(error);
                        STOP.store(true, Release);
                        wake();
                    }
                }
            }
            if ui_error.is_none() {
                if MsgWaitForMultipleObjects(None, false, 25, QS_ALLINPUT) == WAIT_FAILED {
                    ui_error = Some(win32_failure(GetLastError()).context(format!(
                        "MsgWaitForMultipleObjects(listener={listener:?}, timeout=25ms)"
                    )));
                    STOP.store(true, Release);
                    wake();
                }
            } else {
                // Keep dispatching until the worker drops the GPU surface.
                wait(25);
            }
        }
        let result = worker
            .join()
            .map_err(|_| anyhow::anyhow!("worker join failed"))?;
        drop(ui); // Surface/device are already gone; logs each destroyed HWND.
        if let Some(error) = ui_error {
            Err(error)
        } else {
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_exempts_own_process_and_keeps_external_fullscreen_pause() {
        let monitor = RECT {
            left: -3840,
            top: 0,
            right: 0,
            bottom: 2160,
        };
        assert_eq!(coverage_pause(true, monitor, monitor), None);
        assert_eq!(
            coverage_pause(false, monitor, monitor),
            Some("foreground_covers_primary")
        );
        let partial = RECT {
            right: -1,
            ..monitor
        };
        assert_eq!(coverage_pause(false, partial, monitor), None);
    }

    #[test]
    fn own_foreground_only_exempts_notification_busy() {
        assert_eq!(notification_pause(QUNS_BUSY, true), None);
        assert_eq!(
            notification_pause(QUNS_BUSY, false),
            Some("notification_busy")
        );
        for own in [true, false] {
            assert_eq!(
                notification_pause(QUNS_RUNNING_D3D_FULL_SCREEN, own),
                Some("d3d_fullscreen")
            );
            assert_eq!(
                notification_pause(QUNS_PRESENTATION_MODE, own),
                Some("presentation_mode")
            );
            assert_eq!(notification_pause(QUNS_ACCEPTS_NOTIFICATIONS, own), None);
        }
    }

    #[test]
    fn enumeration_distinguishes_callback_stop_from_failure() {
        let mut found = HostSearch {
            host: Some(Host {
                parent: hwnd(1),
                defview: hwnd(2),
                layout: Layout::Legacy,
            }),
            error: None,
        };
        assert!(enumeration_result(Err(win32_failure(ERROR_SUCCESS)), &mut found).is_ok());
        let mut absent = HostSearch::default();
        assert!(enumeration_result(Err(win32_failure(ERROR_ACCESS_DENIED)), &mut absent).is_err());
        assert!(enumeration_result(Err(win32_failure(ERROR_SUCCESS)), &mut absent).is_err());
        let mut callback_failed = HostSearch {
            host: None,
            error: Some(anyhow::anyhow!("callback failure")),
        };
        assert_eq!(
            enumeration_result(Err(win32_failure(ERROR_SUCCESS)), &mut callback_failed)
                .unwrap_err()
                .to_string(),
            "callback failure"
        );
    }

    #[test]
    fn embedded_target_is_created_and_destroyed() -> Result<()> {
        unsafe {
            let instance = GetModuleHandleW(None).context("GetModuleHandleW(test, hwnd=N/A)")?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            SetLastError(ERROR_SUCCESS);
            if RegisterClassW(&class) == 0 {
                return Err(win32_failure(GetLastError()))
                    .context("RegisterClassW(test, hwnd=N/A)");
            }
            let mut ui = UiResources {
                instance: instance.into(),
                ..Default::default()
            };
            let listener = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("embed60 test listener"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .context("CreateWindowExW(test listener, parent=NULL)")?;
            ui.listener = listener;
            let monitor = Monitor {
                rect: RECT {
                    left: 0,
                    top: 0,
                    right: 64,
                    bottom: 64,
                },
                size: [64, 64],
                refresh: 60.,
            };
            let target = create_target(listener, monitor, false)?;
            ui.target = target;
            assert_eq!(window_process(listener)?, GetCurrentProcessId());
            assert_eq!(window_process(target)?, GetCurrentProcessId());
            assert_ne!(
                window_long(target, GWL_EXSTYLE)? as u32 & WS_EX_LAYERED.0,
                0
            );
            // Exercise ambiguous zero returns on actual HWNDs, including a stale
            // last-error value from an unrelated call.
            SetLastError(ERROR_ACCESS_DENIED);
            assert_eq!(set_window_long(target, GWLP_USERDATA, 123)?, 0);
            assert_eq!(set_window_long(target, GWLP_USERDATA, 0)?, 123);
            SetLastError(ERROR_ACCESS_DENIED);
            assert_eq!(window_long(target, GWLP_USERDATA)?, 0);
            SetLastError(ERROR_ACCESS_DENIED);
            assert!(find_child(Some(listener), None, w!("NoSuchEmbed60TestClass"))?.is_none());
            let invalid = hwnd(usize::MAX);
            let error = set_window_long(invalid, GWLP_USERDATA, 123).unwrap_err();
            assert!(error.to_string().contains("SetWindowLongPtrW(hwnd="));
            assert!(window_long(invalid, GWLP_USERDATA).is_err());
            // No screen/client offset is a successful MapWindowPoints result.
            let mut point = [POINT { x: 0, y: 0 }];
            SetLastError(ERROR_ACCESS_DENIED);
            map_point(listener, &mut point)?;
            assert_eq!((point[0].x, point[0].y), (0, 0));
            // Exercise detach/reparent using only this process's HWNDs.
            SetLastError(ERROR_SUCCESS);
            SetParent(target, None)
                .with_context(|| format!("SetParent(test child={target:?}, parent=NULL)"))?;
            set_window_long(target, GWL_STYLE, WS_POPUP.0 as isize)?;
            set_window_long(target, GWL_STYLE, WS_CHILD.0 as isize)?;
            SetLastError(ERROR_ACCESS_DENIED);
            set_parent(target, listener)?;
            assert_eq!(
                GetParent(target).with_context(|| format!("GetParent(test target={target:?})"))?,
                listener
            );
            let error = set_parent(target, invalid).unwrap_err();
            assert!(error.to_string().contains("SetParent(child="));
            destroy_owned_window(target, "test target")?;
            anyhow::ensure!(
                !IsWindow(Some(target)).as_bool(),
                "test target still exists"
            );
            ui.target = HWND::default();
            destroy_owned_window(listener, "test listener")?;
            ui.listener = HWND::default();
            Ok(())
        }
    }
}
