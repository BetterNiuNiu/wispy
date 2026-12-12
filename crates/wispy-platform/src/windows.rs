//! Audited embed60 / M0b shell embedding and QPC waiting, adapted for multiple outputs.
use crate::{
    layout::{self, Layout},
    DesktopRect, Display, Events, Platform, Target,
};
use ::windows::{
    core::{w, BOOL, PCWSTR, PWSTR},
    Win32::{
        Devices::Display::*,
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        Security::{Authorization::*, *},
        System::{
            Console::*, LibraryLoader::*, Performance::*, Power::*, ProcessStatus::*,
            RemoteDesktop::*, SystemServices::*, Threading::*,
        },
        UI::{Accessibility::*, HiDpi::*, Shell::*, WindowsAndMessaging::*},
    },
};
use anyhow::{Context, Result};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
static STOP: AtomicBool = AtomicBool::new(false);
static CHANGED: AtomicBool = AtomicBool::new(false);
static SHELL_CHANGED: AtomicBool = AtomicBool::new(false);
static VISIBILITY_CHANGED: AtomicBool = AtomicBool::new(true);
static LOCKED: AtomicBool = AtomicBool::new(false);
static DISPLAY_OFF: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
const CLASS: PCWSTR = w!("WispyRuntimeWindow");
#[derive(Clone, Copy)]
struct Monitor {
    rect: RECT,
    size: [u32; 2],
}
impl From<&Display> for Monitor {
    fn from(d: &Display) -> Self {
        Self {
            rect: RECT {
                left: d.rect.left,
                top: d.rect.top,
                right: d.rect.right,
                bottom: d.rect.bottom,
            },
            size: d.size,
        }
    }
}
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
    } else if state == QUNS_RUNNING_D3D_FULL_SCREEN && !own_foreground {
        Some("d3d_fullscreen")
    } else if state == QUNS_PRESENTATION_MODE && !own_foreground {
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
        Some("foreground_covers_monitor")
    } else {
        None
    }
}

unsafe fn desktop_attached(name: &str) -> bool {
    let mut i = 0;
    loop {
        let mut device = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !EnumDisplayDevicesW(None, i, &mut device, 0).as_bool() {
            return false;
        }
        let device_name = String::from_utf16_lossy(&device.DeviceName);
        if device_name.trim_end_matches('\0') == name {
            return device
                .StateFlags
                .contains(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP);
        }
        i += 1;
    }
}
unsafe fn active_display_path(name: &str) -> Option<bool> {
    // A hotplug can race the sizing query. Retry, then conservatively use GDI.
    for _ in 0..3 {
        let (mut paths, mut modes) = (0, 0);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes)
            != ERROR_SUCCESS
        {
            return None;
        }
        let mut p = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut m = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        let result = QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            p.as_mut_ptr(),
            &mut modes,
            m.as_mut_ptr(),
            None,
        );
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if result != ERROR_SUCCESS {
            return None;
        }
        for path in &p[..paths as usize] {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: std::mem::size_of_val(&source) as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
                return None;
            }
            if String::from_utf16_lossy(&source.viewGdiDeviceName).trim_end_matches('\0') == name {
                return Some(true);
            }
        }
        return Some(false);
    }
    None
}
/// GDI labels are transient; the target interface path persists across ordering changes.
unsafe fn monitor_device_path(name: &str) -> Option<String> {
    for _ in 0..3 {
        let (mut paths, mut modes) = (0, 0);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes)
            != ERROR_SUCCESS
        {
            return None;
        }
        let mut p = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut m = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        let result = QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            p.as_mut_ptr(),
            &mut modes,
            m.as_mut_ptr(),
            None,
        );
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if result != ERROR_SUCCESS {
            return None;
        }
        for path in &p[..paths as usize] {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: std::mem::size_of_val(&source) as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
                continue;
            }
            if String::from_utf16_lossy(&source.viewGdiDeviceName).trim_end_matches('\0') != name {
                continue;
            }
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            target.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: std::mem::size_of_val(&target) as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut target.header) != 0 {
                continue;
            }
            let key = String::from_utf16_lossy(&target.monitorDevicePath)
                .trim_end_matches('\0')
                .to_lowercase();
            if !key.is_empty() {
                return Some(key);
            }
        }
    }
    None
}
/// Read only while a render worker is active; no input hook is installed.
pub fn cursor_offset(display: &Display) -> [f32; 2] {
    unsafe {
        let mut p = POINT::default();
        if GetCursorPos(&mut p).is_err() {
            return [0.; 2];
        }
        [
            ((p.x - display.rect.left) as f32 / display.size[0] as f32 * 2. - 1.).clamp(-1., 1.),
            ((p.y - display.rect.top) as f32 / display.size[1] as f32 * 2. - 1.).clamp(-1., 1.),
        ]
    }
}
/// Current process totals; CPU percentage uses two bounded snapshots.
pub fn process_usage() -> Result<crate::stats::ProcessUsage> {
    unsafe {
        let process = GetCurrentProcess();
        let (mut creation, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user)?;
        let ticks = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
        let mut memory = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        GetProcessMemoryInfo(
            process,
            &mut memory,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )?;
        let mut cycles = 0;
        windows::Win32::System::WindowsProgramming::QueryProcessCycleTime(process, &mut cycles)?;
        Ok(crate::stats::ProcessUsage {
            cpu_seconds: (ticks(kernel) + ticks(user)) as f64 / 1e7,
            cpu_cycles: cycles,
            working_set_bytes: memory.WorkingSetSize as u64,
        })
    }
}

#[cfg(test)]
mod cpu_regression {
    #[test]
    fn process_cpu_advances_for_frame_sized_bursts() {
        let before = super::process_usage().unwrap().cpu_seconds;
        let mut n = 1_u64;
        for _ in 0..150 {
            let start = std::time::Instant::now();
            while start.elapsed().as_micros() < 200 {
                n = std::hint::black_box(n.wrapping_mul(6364136223846793005).wrapping_add(1));
            }
            std::thread::sleep(std::time::Duration::from_millis(13));
        }
        let after = super::process_usage().unwrap().cpu_seconds;
        assert!(
            after > before,
            "CPU stayed at {before} during frame bursts: {n}"
        );
    }
    #[test]
    fn process_cpu_advances_under_load() {
        let before = super::process_usage().unwrap().cpu_seconds;
        let start = std::time::Instant::now();
        let mut n = 1_u64;
        while start.elapsed().as_millis() < 200 {
            n = std::hint::black_box(n.wrapping_mul(6364136223846793005).wrapping_add(1));
        }
        let after = super::process_usage().unwrap().cpu_seconds;
        assert!(after > before, "CPU stayed at {before} under load: {n}");
    }
}
unsafe fn pause_reason(window: HWND, monitor: Monitor) -> Option<&'static str> {
    if LOCKED.load(Acquire) {
        return Some("session_locked");
    }
    if GetSystemMetrics(SM_REMOTESESSION) != 0 {
        return Some("remote_session");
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
        let foreground_monitor = MonitorFromWindow(fg, MONITOR_DEFAULTTONULL);
        let target_monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
        if let Some(reason) = notification_pause(
            state,
            own_foreground || foreground_monitor != target_monitor,
        ) {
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
pub struct Pacer {
    timer: HANDLE,
    schedule: crate::pacing::Schedule,
    frequency: f64,
}

impl Pacer {
    pub fn new(refresh: f64) -> Result<Self> {
        unsafe { Self::with_frequency(refresh, frequency()?) }
    }
    pub fn reset(&mut self) {
        self.schedule.reset();
    }

    unsafe fn with_frequency(refresh: f64, frequency: f64) -> Result<Self> {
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

    /// Waits on a private high resolution timer; never spins.
    pub fn wait(&mut self) -> Result<()> {
        unsafe {
            let now = qpc() as f64;
            let deadline = self.schedule.deadline(now);
            if deadline > now {
                let relative_100ns =
                    -(((deadline - now) * 10_000_000. / self.frequency).ceil() as i64).max(1);
                SetWaitableTimerEx(self.timer, &relative_100ns, 0, None, None, None, 0)
                    .with_context(|| {
                        format!("SetWaitableTimerEx(timer={:?}, hwnd=N/A)", self.timer)
                    })?;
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
        w!("Wispy"),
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
    Ok(window)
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

unsafe extern "system" fn wndproc(window: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == TASKBAR_CREATED.load(Relaxed) && msg != 0 {
        SHELL_CHANGED.store(true, Release);
        return LRESULT(0);
    }
    match msg {
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE | WM_ENDSESSION => {
            if msg == WM_CLOSE || wp.0 != 0 {
                STOP.store(true, Release);
            }
            return LRESULT(0);
        }
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            CHANGED.store(true, Release);
            return LRESULT(0);
        }
        WM_WTSSESSION_CHANGE => {
            match wp.0 as u32 {
                WTS_SESSION_LOCK => LOCKED.store(true, Release),
                WTS_SESSION_UNLOCK => LOCKED.store(false, Release),
                _ => {}
            }
            VISIBILITY_CHANGED.store(true, Release);
            return LRESULT(0);
        }
        WM_POWERBROADCAST => {
            if wp.0 as u32 == PBT_POWERSETTINGCHANGE && lp.0 != 0 {
                let p = &*(lp.0 as *const POWERBROADCAST_SETTING);
                if p.PowerSetting == GUID_MONITOR_POWER_ON && p.DataLength >= 4 {
                    let state = std::ptr::read_unaligned(p.Data.as_ptr().cast::<u32>());
                    DISPLAY_OFF.store(state == 0, Release);
                    VISIBILITY_CHANGED.store(true, Release);
                }
            }
            return LRESULT(1);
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
        true.into()
    } else {
        false.into()
    }
}
unsafe extern "system" fn monitor_callback(
    h: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let result = &mut *(data.0 as *mut Result<Vec<Display>>);
    let next = (|| -> Result<Display> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        GetMonitorInfoW(h, &mut info as *mut _ as *mut MONITORINFO)
            .ok()
            .context("GetMonitorInfoW")?;
        let mut mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        EnumDisplaySettingsW(
            PCWSTR(info.szDevice.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut mode,
        )
        .ok()
        .context("EnumDisplaySettingsW")?;
        let r = info.monitorInfo.rcMonitor;
        Ok(Display {
            id: 0,
            key: String::new(),
            name: String::from_utf16_lossy(&info.szDevice)
                .trim_end_matches('\0')
                .into(),
            rect: DesktopRect {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            },
            size: [(r.right - r.left) as u32, (r.bottom - r.top) as u32],
            refresh_hz: if mode.dmDisplayFrequency > 1 {
                mode.dmDisplayFrequency as f64
            } else {
                60.
            },
            primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        })
    })();
    match next {
        Ok(d) => {
            if let Ok(v) = result {
                v.push(d);
            }
            true.into()
        }
        Err(e) => {
            *result = Err(e);
            false.into()
        }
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
        VISIBILITY_CHANGED.store(true, Release);
    }
}
pub struct WindowsPlatform {
    listener: HWND,
    instance: HINSTANCE,
    power: HPOWERNOTIFY,
    console: bool,
    outputs: Vec<HWND>,
    hooks: [HWINEVENTHOOK; 2],
    display_debounce: crate::DisplayDebounce,
}
impl WindowsPlatform {
    pub fn new(foreground: bool) -> Result<Self> {
        unsafe {
            // An embedding host may have already established awareness via a manifest.
            if let Err(e) =
                SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            {
                if e.code() != ERROR_ACCESS_DENIED.to_hresult() {
                    return Err(e).context("SetProcessDpiAwarenessContext");
                }
            }
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                lpszClassName: CLASS,
                ..Default::default()
            };
            anyhow::ensure!(RegisterClassW(&class) != 0, "RegisterClassW failed");
            let listener = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("Wispy listener"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )?;
            let mut p = Self {
                listener,
                instance,
                power: HPOWERNOTIFY::default(),
                console: false,
                outputs: Vec::new(),
                hooks: [HWINEVENTHOOK::default(); 2],
                display_debounce: crate::DisplayDebounce::default(),
            };
            WTSRegisterSessionNotification(listener, NOTIFY_FOR_THIS_SESSION)?;
            LOCKED.store(initial_session_locked(), Release);
            p.power = RegisterPowerSettingNotification(
                HANDLE(listener.0),
                &GUID_MONITOR_POWER_ON,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )?;
            if foreground {
                SetConsoleCtrlHandler(Some(console), true)?;
                p.console = true;
            }
            p.hooks = [
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(win_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                ),
                SetWinEventHook(
                    EVENT_OBJECT_LOCATIONCHANGE,
                    EVENT_OBJECT_LOCATIONCHANGE,
                    None,
                    Some(win_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                ),
            ];
            let taskbar_message = RegisterWindowMessageW(w!("TaskbarCreated"));
            anyhow::ensure!(
                taskbar_message != 0,
                "RegisterWindowMessageW(TaskbarCreated) failed"
            );
            TASKBAR_CREATED.store(taskbar_message, Release);
            Ok(p)
        }
    }
    pub fn attach_console() {
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}
impl Platform for WindowsPlatform {
    fn displays(&self) -> Result<Vec<Display>> {
        unsafe {
            let mut v: Result<Vec<Display>> = Ok(Vec::new());
            let ok = EnumDisplayMonitors(
                None,
                None,
                Some(monitor_callback),
                LPARAM(&mut v as *mut _ as isize),
            );
            let mut v = v?;
            ok.ok().context("EnumDisplayMonitors")?;
            v.sort_by(|a, b| b.primary.cmp(&a.primary).then(a.name.cmp(&b.name)));
            for (i, d) in v.iter_mut().enumerate() {
                d.id = i as u32 + 1;
                d.key = monitor_device_path(&d.name).unwrap_or_else(|| d.name.clone());
            }
            Ok(v)
        }
    }
    fn create_output(&mut self, d: &Display) -> Result<Target> {
        unsafe {
            let window = create_target(self.listener, Monitor::from(d), false)?;
            self.outputs.push(window);
            let host = match discover_host() {
                Ok(h) => h,
                Err(e) => {
                    log::warn!("monitor {} embedding unavailable: {e:#}", d.id);
                    return Ok(Target {
                        handle: window.0 as isize,
                        composition: false,
                        embedded: false,
                    });
                }
            };
            if let Err(error) = embed(window, host, Monitor::from(d)) {
                self.outputs.retain(|h| *h != window);
                log_cleanup(destroy_owned_window(window, "failed output"));
                return Err(error);
            }
            Ok(Target {
                handle: window.0 as isize,
                composition: host.layout == Layout::Raised,
                embedded: true,
            })
        }
    }
    fn destroy_output(&mut self, t: Target) {
        unsafe {
            let h = HWND(t.handle as *mut _);
            self.outputs.retain(|w| *w != h);
            log_cleanup(destroy_owned_window(h, "output"));
        }
    }
    fn poll(&mut self) -> Events {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    STOP.store(true, Release);
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            let dead = self.outputs.iter().any(|w| !IsWindow(Some(*w)).as_bool());
            Events {
                outputs_changed: self
                    .display_debounce
                    .poll(CHANGED.swap(false, AcqRel), std::time::Instant::now()),
                visibility_changed: VISIBILITY_CHANGED.swap(false, AcqRel),
                shell_changed: SHELL_CHANGED.swap(false, AcqRel) || dead,
                quit: STOP.load(Acquire),
            }
        }
    }
    fn hidden_reason(&self, t: Target, d: &Display) -> Option<&'static str> {
        if !t.embedded {
            return Some("embedding_unavailable");
        }
        unsafe {
            let active = active_display_path(&d.name);
            let attached = desktop_attached(&d.name);
            if crate::display_power_pause(active, attached, !DISPLAY_OFF.load(Acquire)) {
                return Some("display_off");
            }
            pause_reason(HWND(t.handle as *mut _), Monitor::from(d))
        }
    }
}
impl Drop for WindowsPlatform {
    fn drop(&mut self) {
        unsafe {
            for hook in self.hooks {
                if !hook.0.is_null() {
                    let _ = UnhookWinEvent(hook);
                }
            }
            for h in self.outputs.drain(..) {
                log_cleanup(destroy_owned_window(h, "output"));
            }
            if self.power.0 != 0 {
                log_cleanup(
                    UnregisterPowerSettingNotification(self.power)
                        .context("unregister display power notification"),
                );
            }
            log_cleanup(
                WTSUnRegisterSessionNotification(self.listener)
                    .context("unregister session notification"),
            );
            if self.console {
                let _ = SetConsoleCtrlHandler(Some(console), false);
            }
            log_cleanup(destroy_owned_window(self.listener, "listener"));
            let _ = UnregisterClassW(CLASS, Some(self.instance));
        }
    }
}
pub fn user_sid() -> Result<String> {
    process_user_sid(unsafe { GetCurrentProcess() })
}
pub fn process_user_sid(process: HANDLE) -> Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle(token);
        let mut bytes = 0;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut bytes);
        anyhow::ensure!(bytes > 0, "GetTokenInformation size");
        let mut data = vec![0usize; (bytes as usize).div_ceil(std::mem::size_of::<usize>())];
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(data.as_mut_ptr().cast()),
            bytes,
            &mut bytes,
        )?;
        let user = &*(data.as_ptr().cast::<TOKEN_USER>());
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid)?;
        let text = sid.to_string()?;
        let _ = LocalFree(Some(HLOCAL(sid.0.cast())));
        Ok(text)
    }
}
struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
pub struct SingleInstance(OwnedHandle);
impl SingleInstance {
    pub fn acquire() -> Result<Option<Self>> {
        unsafe {
            let name: Vec<u16> = format!(
                "Local\\Wispy-{}{}\0",
                user_sid()?,
                crate::instance_suffix()?
            )
            .encode_utf16()
            .collect();
            let security = Security::current_user()?;
            let h = CreateMutexW(Some(&security.attributes()), false, PCWSTR(name.as_ptr()))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h)?;
                return Ok(None);
            }
            Ok(Some(Self(OwnedHandle(h))))
        }
    }
}
impl Drop for SingleInstance {
    fn drop(&mut self) {
        let _ = &self.0;
    }
}
/// Owns the descriptor backing SECURITY_ATTRIBUTES for pipes and mutexes.
pub struct Security(PSECURITY_DESCRIPTOR);
impl Security {
    pub fn current_user() -> Result<Self> {
        unsafe {
            let s: Vec<u16> = format!("D:P(A;;GA;;;{})\0", user_sid()?)
                .encode_utf16()
                .collect();
            let mut sd = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(s.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )?;
            Ok(Self(sd))
        }
    }
    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0 .0,
            bInheritHandle: false.into(),
        }
    }
}
impl Drop for Security {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0 .0)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coverage_is_monitor_local() {
        let r = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(coverage_pause(true, r, r), None);
        assert!(coverage_pause(false, r, r).is_some());
        assert_eq!(coverage_pause(false, RECT { right: -1, ..r }, r), None);
    }
    #[test]
    fn own_window_exempt() {
        for s in [
            QUNS_BUSY,
            QUNS_PRESENTATION_MODE,
            QUNS_RUNNING_D3D_FULL_SCREEN,
        ] {
            assert_eq!(notification_pause(s, true), None);
            assert!(notification_pause(s, false).is_some());
        }
    }
}
