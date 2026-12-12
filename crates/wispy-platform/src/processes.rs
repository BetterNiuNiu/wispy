//! Stop only processes whose queried executable resolves inside the installation.
use anyhow::{ensure, Result};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows::{
    core::{BOOL, PWSTR},
    Win32::{
        Foundation::*,
        System::{ProcessStatus::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
struct Process {
    handle: Handle,
    pid: u32,
    settings: bool,
}
fn image(handle: HANDLE) -> Result<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let mut len = buffer.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )?;
    }
    Ok(std::fs::canonicalize(PathBuf::from(
        String::from_utf16_lossy(&buffer[..len as usize]),
    ))?)
}
fn inside(path: &Path, prefix: &Path) -> bool {
    let normalize = |p: &Path| p.to_string_lossy().to_lowercase();
    let path = normalize(path);
    let prefix = normalize(prefix);
    path.strip_prefix(&prefix)
        .is_some_and(|tail| tail.starts_with('\\') || tail.starts_with('/'))
}
fn enumerate(prefix: &Path) -> Result<Vec<Process>> {
    let mut pids = vec![0; 1024];
    loop {
        let mut bytes = 0;
        unsafe {
            EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut bytes)?;
        }
        if (bytes as usize) < pids.len() * 4 {
            pids.truncate(bytes as usize / 4);
            break;
        }
        ensure!(pids.len() < 1 << 20, "process enumeration limit");
        pids.resize(pids.len() * 2, 0);
    }
    let mut found = Vec::new();
    for pid in pids {
        let Ok(handle) = (unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_ACCESS_RIGHTS(0x00100000),
                false,
                pid,
            )
        }) else {
            continue;
        };
        let handle = Handle(handle);
        let Ok(path) = image(handle.0) else {
            continue;
        };
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        if inside(&path, prefix) && matches!(name.as_str(), "wispyd.exe" | "wispy-settings.exe") {
            found.push(Process {
                handle,
                pid,
                settings: name == "wispy-settings.exe",
            });
        }
    }
    Ok(found)
}
unsafe extern "system" fn close_window(window: HWND, data: LPARAM) -> BOOL {
    let pid = data.0 as u32;
    let mut owner = 0;
    GetWindowThreadProcessId(window, Some(&mut owner));
    if owner == pid {
        let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    true.into()
}
fn exited(process: &Process) -> Result<bool> {
    let wait = unsafe { WaitForSingleObject(process.handle.0, 0) };
    ensure!(
        wait == WAIT_OBJECT_0 || wait == WAIT_TIMEOUT,
        "process wait failed"
    );
    Ok(wait == WAIT_OBJECT_0)
}
pub fn wait_for_cli(pid: u32, prefix: &Path, timeout: Duration) -> Result<()> {
    let handle = match unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_ACCESS_RIGHTS(0x00100000),
            false,
            pid,
        )
    } {
        Ok(handle) => Handle(handle),
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if unsafe { WaitForSingleObject(handle.0, 0) } == WAIT_OBJECT_0 {
        return Ok(());
    }
    let path = image(handle.0)?;
    ensure!(
        inside(&path, prefix)
            && path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("wispy.exe")),
        "parent is not the installed CLI"
    );
    ensure!(
        unsafe { WaitForSingleObject(handle.0, timeout.as_millis() as u32) } == WAIT_OBJECT_0,
        "CLI did not exit within timeout"
    );
    Ok(())
}
pub fn stop(prefix: &Path, quit: impl Fn(&[u32]) -> Result<()>, timeout: Duration) -> Result<()> {
    let prefix = std::fs::canonicalize(prefix)?;
    let mut processes = enumerate(&prefix)?;
    let pids: Vec<_> = processes
        .iter()
        .filter(|p| !p.settings)
        .map(|p| p.pid)
        .collect();
    // Missing/closing pipes do not prove exit. Retained kernel handles do.
    quit(&pids)?;
    for process in &processes {
        unsafe {
            EnumWindows(Some(close_window), LPARAM(process.pid as isize))?;
        }
    }
    let deadline = Instant::now() + timeout;
    loop {
        // Also catch a concurrently launched process; never rely on a stale PID alone.
        for process in enumerate(&prefix)? {
            if !processes
                .iter()
                .any(|p| p.pid == process.pid && !exited(p).unwrap_or(false))
            {
                unsafe {
                    EnumWindows(Some(close_window), LPARAM(process.pid as isize))?;
                }
                processes.push(process);
            }
        }
        let mut running = false;
        for process in &processes {
            running |= !exited(process)?;
        }
        if !running {
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    for process in &processes {
        if exited(process)? {
            continue;
        }
        ensure!(
            process.settings,
            "daemon {} did not exit within timeout",
            process.pid
        );
        // Open a termination-capable handle only after the graceful timeout;
        // re-query its image to protect against PID reuse and foreign installs.
        let handle = Handle(unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION
                    | PROCESS_ACCESS_RIGHTS(0x00100000)
                    | PROCESS_TERMINATE,
                false,
                process.pid,
            )?
        });
        ensure!(
            inside(&image(handle.0)?, &prefix),
            "process image left install prefix"
        );
        unsafe {
            TerminateProcess(handle.0, 1)?;
            ensure!(
                WaitForSingleObject(handle.0, 2000) == WAIT_OBJECT_0,
                "settings process did not exit"
            );
        }
    }
    Ok(())
}
