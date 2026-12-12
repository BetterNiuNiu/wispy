//! Detached startup with an explicit handle allow-list. Redirecting stdio alone
//! still lets CreateProcess inherit unrelated pipe handles on Windows.
use anyhow::Result;
use std::{
    ffi::OsStr,
    os::windows::{
        ffi::OsStrExt,
        io::{FromRawHandle, OwnedHandle},
    },
    path::Path,
};
use windows::{
    core::{w, PCWSTR, PWSTR},
    Win32::{
        Foundation::*, Security::SECURITY_ATTRIBUTES, Storage::FileSystem::*, System::Threading::*,
    },
};

fn quoted(value: &OsStr) -> Vec<u16> {
    let mut out = vec![34];
    let mut slashes = 0;
    for c in value.encode_wide() {
        if c == 92 {
            slashes += 1;
            continue;
        }
        out.extend(std::iter::repeat_n(
            92,
            slashes * if c == 34 { 2 } else { 1 },
        ));
        slashes = 0;
        if c == 34 {
            out.push(92);
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n(92, slashes * 2));
    out.push(34);
    out
}
struct Attributes(Vec<usize>);
impl Attributes {
    fn pointer(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.0.as_ptr().cast_mut().cast())
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.pointer());
        }
    }
}

pub fn detached(exe: &Path, args: &[&str], home: Option<&Path>) -> Result<OwnedHandle> {
    use std::os::windows::io::AsRawHandle;
    let application: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut command = quoted(exe.as_os_str());
    for arg in args {
        command.push(32);
        command.extend(quoted(OsStr::new(arg)));
    }
    command.push(0);
    let mut environment: Vec<_> = std::env::vars_os()
        .filter(|(key, _)| home.is_none() || !key.eq_ignore_ascii_case("WISPY_HOME"))
        .collect();
    if let Some(home) = home {
        environment.push(("WISPY_HOME".into(), home.as_os_str().to_owned()));
    }
    environment.sort_by_key(|(key, _)| key.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (key, value) in environment {
        block.extend(key.encode_wide());
        block.push(61);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    // Only NUL is inheritable by this child. All buffers and attributes remain
    // alive through CreateProcessW; every acquired handle has one owner.
    unsafe {
        let security = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            bInheritHandle: true.into(),
            ..Default::default()
        };
        let null = CreateFileW(
            w!("NUL"),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            Some(&security),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )?;
        let null = OwnedHandle::from_raw_handle(null.0);
        let handles = [HANDLE(null.as_raw_handle())];
        let mut bytes = 0;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut bytes);
        let mut storage = vec![0_usize; bytes.div_ceil(std::mem::size_of::<usize>())];
        InitializeProcThreadAttributeList(
            Some(LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast())),
            1,
            None,
            &mut bytes,
        )?;
        let attributes = Attributes(storage);
        UpdateProcThreadAttribute(
            attributes.pointer(),
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            Some(handles.as_ptr().cast()),
            std::mem::size_of_val(&handles),
            None,
            None,
        )?;
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: handles[0],
                hStdOutput: handles[0],
                hStdError: handles[0],
                ..Default::default()
            },
            lpAttributeList: attributes.pointer(),
        };
        let mut info = PROCESS_INFORMATION::default();
        CreateProcessW(
            PCWSTR(application.as_ptr()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            true,
            DETACHED_PROCESS
                | CREATE_NO_WINDOW
                | CREATE_NEW_PROCESS_GROUP
                | EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT,
            Some(block.as_ptr().cast()),
            PCWSTR::null(),
            &startup.StartupInfo,
            &mut info,
        )?;
        let _thread = OwnedHandle::from_raw_handle(info.hThread.0);
        Ok(OwnedHandle::from_raw_handle(info.hProcess.0))
    }
}

#[cfg(test)]
pub(crate) static PROCESS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::Pipes::{CreatePipe, PeekNamedPipe};
    #[test]
    #[ignore = "helper process for detached_handle_allow_list"]
    fn child() {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    #[test]
    fn detached_handle_allow_list() -> Result<()> {
        let _guard = super::PROCESS_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let security = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                bInheritHandle: true.into(),
                ..Default::default()
            };
            let mut read = HANDLE::default();
            let mut write = HANDLE::default();
            CreatePipe(&mut read, &mut write, Some(&security), 0)?;
            let read = OwnedHandle::from_raw_handle(read.0);
            let write = OwnedHandle::from_raw_handle(write.0);
            SetHandleInformation(
                HANDLE(read.as_raw_handle()),
                HANDLE_FLAG_INHERIT.0,
                HANDLE_FLAGS(0),
            )?;
            let child = detached(
                &std::env::current_exe()?,
                &["--ignored", "--exact", "launch::tests::child"],
                None,
            )?;
            drop(write);
            let result = PeekNamedPipe(HANDLE(read.as_raw_handle()), None, 0, None, None, None);
            assert!(
                result.is_err_and(|e| e.code() == ERROR_BROKEN_PIPE.to_hresult()),
                "child inherited an unrelated pipe"
            );
            assert_eq!(
                WaitForSingleObject(HANDLE(child.as_raw_handle()), 5000),
                WAIT_OBJECT_0
            );
        }
        Ok(())
    }
}
