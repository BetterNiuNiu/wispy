use super::*;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{Pipes::*, Threading::*, IO::*},
    },
};
struct Handle(HANDLE);
// An owned kernel handle may be transferred between threads; it is closed once.
unsafe impl Send for Handle {}
impl Handle {
    fn raw(&self) -> HANDLE {
        self.0
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
fn pipe_name(home: Option<&std::path::Path>) -> Result<Vec<u16>> {
    named_pipe(&match home {
        Some(home) => wispy_platform::instance_suffix_for_home(home)?,
        None => wispy_platform::instance_suffix()?,
    })
}
fn named_pipe(suffix: &str) -> Result<Vec<u16>> {
    Ok(format!(
        "\\\\.\\pipe\\wispy-{}{}\0",
        wispy_platform::user_sid()?,
        suffix,
    )
    .encode_utf16()
    .collect())
}
struct Pending {
    handle: HANDLE,
    event: Handle,
    over: Box<OVERLAPPED>,
}
impl Pending {
    fn new(handle: HANDLE) -> Result<Self> {
        unsafe {
            let event = Handle(CreateEventW(None, true, false, None)?);
            let mut over = Box::<OVERLAPPED>::default();
            over.hEvent = event.0;
            Ok(Self {
                handle,
                event,
                over,
            })
        }
    }
    fn finish(
        &mut self,
        start: windows::core::Result<()>,
        stop: &AtomicBool,
        timeout: Duration,
    ) -> Result<u32> {
        unsafe {
            if let Err(e) = start {
                if e.code() != ERROR_IO_PENDING.to_hresult() {
                    return Err(e.into());
                }
            }
            let end = Instant::now() + timeout;
            loop {
                let w = WaitForSingleObject(self.event.0, 25);
                if w == WAIT_OBJECT_0 {
                    let mut n = 0;
                    GetOverlappedResult(self.handle, &*self.over, &mut n, false)?;
                    return Ok(n);
                }
                if w != WAIT_TIMEOUT {
                    let _ = CancelIoEx(self.handle, Some(&*self.over));
                    let mut n = 0;
                    let _ = GetOverlappedResult(self.handle, &*self.over, &mut n, true);
                    anyhow::bail!("pipe wait failed");
                }
                if stop.load(Ordering::Acquire) || Instant::now() >= end {
                    let _ = CancelIoEx(self.handle, Some(&*self.over));
                    let mut n = 0;
                    let _ = GetOverlappedResult(self.handle, &*self.over, &mut n, true);
                    anyhow::bail!("pipe operation timed out or stopped");
                }
            }
        }
    }
}
// Every pending operation is drained before its buffer/OVERLAPPED can be dropped.
fn read_line(h: HANDLE, stop: &AtomicBool, timeout: Duration) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let end = Instant::now() + timeout;
    loop {
        let mut chunk = [0u8; 4096];
        let mut pending = Pending::new(h)?;
        let start = unsafe { ReadFile(h, Some(&mut chunk), None, Some(&mut *pending.over)) };
        let n =
            pending.finish(start, stop, end.saturating_duration_since(Instant::now()))? as usize;
        ensure!(n > 0, "pipe closed before newline");
        out.extend_from_slice(&chunk[..n]);
        ensure!(out.len() <= MAX_MESSAGE, "message too large");
        if out.contains(&b'\n') {
            ensure!(
                out.last() == Some(&b'\n') && out[..out.len() - 1].iter().all(|c| *c != b'\n'),
                "one message per connection required"
            );
            return Ok(out);
        }
    }
}
fn write_line(h: HANDLE, bytes: &[u8], stop: &AtomicBool) -> Result<()> {
    let mut at = 0;
    while at < bytes.len() {
        let mut pending = Pending::new(h)?;
        let start = unsafe { WriteFile(h, Some(&bytes[at..]), None, Some(&mut *pending.over)) };
        let n = pending.finish(start, stop, Duration::from_secs(5))? as usize;
        ensure!(n > 0, "pipe closed during write");
        at += n;
    }
    Ok(())
}
pub fn call(request: &Request) -> Result<Response> {
    call_with_timeout(request, None)
}
pub fn call_with_timeout(request: &Request, timeout: Option<Duration>) -> Result<Response> {
    call_at(request, timeout, None)
}
pub fn call_at_home(request: &Request, home: &std::path::Path) -> Result<Response> {
    call_at(request, None, Some(home))
}
pub fn call_at_home_with_timeout(
    request: &Request,
    home: &std::path::Path,
    timeout: Duration,
) -> Result<Response> {
    call_at(request, Some(timeout), Some(home))
}
fn call_at(
    request: &Request,
    timeout: Option<Duration>,
    home: Option<&std::path::Path>,
) -> Result<Response> {
    call_inner(request, timeout, &pipe_name(home)?, None).map_err(|e| {
        if e.downcast_ref::<ApiError>().is_some() {
            e
        } else {
            ApiError::new(ErrorCode::IpcError, format!("{e:#}")).into()
        }
    })
}
fn call_inner(
    request: &Request,
    timeout: Option<Duration>,
    name: &[u16],
    allowed: Option<&[u32]>,
) -> Result<Response> {
    request.validate()?;
    let h = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            None,
        )
    }
    .map_err(|e| {
        let code = if e.code() == ERROR_FILE_NOT_FOUND.to_hresult()
            || e.code() == ERROR_PATH_NOT_FOUND.to_hresult()
        {
            ErrorCode::DaemonNotRunning
        } else if e.code() == ERROR_PIPE_BUSY.to_hresult() {
            ErrorCode::Busy
        } else {
            ErrorCode::IpcError
        };
        anyhow::Error::new(ApiError::new(code, format!("daemon pipe unavailable: {e}")))
    })?;
    let h = Handle(h);
    let mut pid = 0;
    unsafe {
        GetNamedPipeServerProcessId(h.0, &mut pid)?;
    }
    let process = Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)? });
    validate_server(
        pid,
        allowed,
        &wispy_platform::process_user_sid(process.0)?,
        &wispy_platform::user_sid()?,
    )?;
    let stop = AtomicBool::new(false);
    write_line(h.0, &encode(request)?, &stop)?;
    let seconds = match request.command {
        Command::Bench { seconds, .. } => seconds + 15.,
        Command::Status
        | Command::List
        | Command::Displays
        | Command::Get { .. }
        | Command::Quit => 2.,
        _ => 120.,
    };
    let reply: Response = decode(&read_line(
        h.0,
        &stop,
        timeout.unwrap_or_else(|| Duration::from_secs_f64(seconds)),
    )?)?;
    ensure!(reply.id == request.id, "response id mismatch");
    Ok(reply)
}
fn serve_client(h: Handle, stop: Arc<AtomicBool>, handler: Arc<impl Fn(Request) -> Response>) {
    let response = (|| -> Result<Response> {
        let value: Value = decode(&read_line(h.0, &stop, Duration::from_secs(2))?)?;
        let id = value.get("id").and_then(Value::as_u64).unwrap_or(0);
        let request: Request = match serde_json::from_value(value) {
            Ok(r) => r,
            Err(e) => return Ok(Response::failure(id, ErrorCode::InvalidRequest, e)),
        };
        if let Err(e) = request.validate() {
            return Ok(Response::failure(id, ErrorCode::InvalidRequest, e));
        }
        Ok(handler(request))
    })()
    .unwrap_or_else(|e| Response::failure(0, ErrorCode::IpcError, e));
    let bytes = encode(&response).unwrap_or_else(|_| {
        encode(&Response::failure(
            response.id,
            ErrorCode::IpcError,
            "response exceeds message limit",
        ))
        .unwrap()
    });
    // Shutdown must not cancel a reply already produced (especially Quit).
    let _ = write_line(h.0, &bytes, &AtomicBool::new(false));
    flush_reply(h.0);
    unsafe {
        let _ = DisconnectNamedPipe(h.0);
    }
}
fn validate_server(pid: u32, allowed: Option<&[u32]>, owner: &str, current: &str) -> Result<()> {
    ensure!(
        allowed.is_none_or(|pids| pids.contains(&pid)),
        "pipe server is outside installation"
    );
    ensure!(owner == current, "pipe server belongs to a different user");
    Ok(())
}
// FlushFileBuffers is synchronous even for overlapped pipe handles. Bound a peer
// that stops reading using cancellation from a watchdog on this worker thread.
fn flush_reply(pipe: HANDLE) {
    let Ok(thread) = (unsafe { OpenThread(THREAD_TERMINATE, false, GetCurrentThreadId()) }) else {
        return;
    };
    let thread = Handle(thread);
    let (done, rx) = std::sync::mpsc::channel();
    let watchdog = std::thread::spawn(move || {
        if matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            loop {
                unsafe {
                    let _ = CancelSynchronousIo(thread.raw());
                }
                if !matches!(
                    rx.recv_timeout(Duration::from_millis(25)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    break;
                }
            }
        }
    });
    unsafe {
        let _ = FlushFileBuffers(pipe);
    }
    let _ = done.send(());
    let _ = watchdog.join();
}
/// Quit an explicitly scoped or default endpoint only if its server PID was
/// found under the install prefix. Never send Quit to another installation.
pub fn quit_processes(home: Option<&std::path::Path>, pids: &[u32]) {
    if pids.is_empty() {
        return;
    }
    let suffix = home
        .map(wispy_platform::instance_suffix_for_home)
        .transpose();
    if let Ok(suffix) = suffix {
        if let Ok(name) = named_pipe(suffix.as_deref().unwrap_or("")) {
            let _ = call_inner(
                &Request {
                    id: 1,
                    command: Command::Quit,
                },
                Some(Duration::from_secs(2)),
                &name,
                Some(pids),
            );
        }
    }
}
fn listener(name: &[u16], security: &wispy_platform::Security, first: bool) -> Result<Handle> {
    let flags = PIPE_ACCESS_DUPLEX
        | FILE_FLAG_OVERLAPPED
        | if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            FILE_FLAGS_AND_ATTRIBUTES(0)
        };
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            flags,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            18,
            65536,
            65536,
            0,
            Some(&security.attributes()),
        )
    };
    ensure!(
        h != INVALID_HANDLE_VALUE,
        "CreateNamedPipeW failed: {}",
        windows::core::Error::from_thread()
    );
    Ok(Handle(h))
}

/// Independent bounded clients keep status/quit responsive during a benchmark.
pub fn serve(
    stop: Arc<AtomicBool>,
    handler: impl Fn(Request) -> Response + Send + Sync + 'static,
) -> Result<()> {
    let name = pipe_name(None)?;
    serve_named(name, stop, handler)
}
fn serve_named(
    name: Vec<u16>,
    stop: Arc<AtomicBool>,
    handler: impl Fn(Request) -> Response + Send + Sync + 'static,
) -> Result<()> {
    let security = wispy_platform::Security::current_user()?;
    let handler = Arc::new(handler);
    let mut clients: Vec<std::thread::JoinHandle<()>> = Vec::new();
    let mut listening = listener(&name, &security, true)?;
    let result = (|| -> Result<()> {
        while !stop.load(Ordering::Acquire) {
            let mut i = 0;
            while i < clients.len() {
                if clients[i].is_finished() {
                    let _ = clients.swap_remove(i).join();
                } else {
                    i += 1;
                }
            }
            if clients.len() >= 16 {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            let mut pending = Pending::new(listening.0)?;
            let connect = unsafe { ConnectNamedPipe(listening.0, Some(&mut *pending.over)) };
            let connected = if connect
                .as_ref()
                .is_err_and(|e| e.code() == ERROR_PIPE_CONNECTED.to_hresult())
            {
                true
            } else {
                pending
                    .finish(connect, &stop, Duration::from_secs(86400))
                    .is_ok()
            };
            if !connected {
                unsafe {
                    let _ = DisconnectNamedPipe(listening.0);
                }
                continue;
            }
            // Create the replacement before handing off/closing the connected
            // instance, retaining ownership of the name through every gap.
            let next = listener(&name, &security, false)?;
            let h = std::mem::replace(&mut listening, next);
            let handler = handler.clone();
            let stop = stop.clone();
            clients.push(
                std::thread::Builder::new()
                    .name("ipc-client".into())
                    .spawn(move || serve_client(h, stop, handler))?,
            );
        }
        Ok(())
    })();
    stop.store(true, Ordering::Release);
    for client in clients {
        let _ = client.join();
    }
    result
}

#[cfg(test)]
mod security_tests {
    use super::*;
    use windows::Win32::Security::*;
    fn test_name(home: &std::path::Path) -> Result<Vec<u16>> {
        named_pipe(&wispy_platform::instance_suffix_for_home(home)?)
    }
    fn connect(h: HANDLE) -> Result<()> {
        let mut pending = Pending::new(h)?;
        let result = unsafe { ConnectNamedPipe(h, Some(&mut *pending.over)) };
        if result
            .as_ref()
            .is_err_and(|e| e.code() == ERROR_PIPE_CONNECTED.to_hresult())
        {
            return Ok(());
        }
        pending.finish(result, &AtomicBool::new(false), Duration::from_secs(3))?;
        Ok(())
    }
    #[test]
    fn owner_and_install_pid_checks_reject_foreign_servers() {
        assert!(validate_server(7, Some(&[7]), "owner", "owner").is_ok());
        assert!(validate_server(7, None, "foreign", "owner").is_err());
        assert!(validate_server(8, Some(&[7]), "owner", "owner").is_err());
    }
    #[test]
    fn client_token_has_identification_level_only() -> Result<()> {
        let home = tempfile::tempdir()?;
        let name = test_name(home.path())?;
        let pipe = listener(&name, &wispy_platform::Security::current_user()?, true)?;
        let server = std::thread::spawn(move || -> Result<()> {
            connect(pipe.raw())?;
            let bytes = read_line(pipe.raw(), &AtomicBool::new(false), Duration::from_secs(3))?;
            let request: Request = decode(&bytes)?;
            let level = unsafe {
                ImpersonateNamedPipeClient(pipe.raw())?;
                let result = (|| -> Result<SECURITY_IMPERSONATION_LEVEL> {
                    let mut token = HANDLE::default();
                    OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut token)?;
                    let token = Handle(token);
                    let mut level = SECURITY_IMPERSONATION_LEVEL::default();
                    let mut bytes = 0;
                    GetTokenInformation(
                        token.raw(),
                        TokenImpersonationLevel,
                        Some((&mut level as *mut SECURITY_IMPERSONATION_LEVEL).cast()),
                        std::mem::size_of_val(&level) as u32,
                        &mut bytes,
                    )?;
                    Ok(level)
                })();
                RevertToSelf()?;
                result?
            };
            assert_eq!(level, SecurityIdentification);
            write_line(
                pipe.raw(),
                &encode(&Response::success(request.id, serde_json::json!(true)))?,
                &AtomicBool::new(false),
            )?;
            flush_reply(pipe.raw());
            unsafe {
                let _ = DisconnectNamedPipe(pipe.raw());
            }
            Ok(())
        });
        let reply = call_inner(
            &Request {
                id: 1,
                command: Command::Status,
            },
            None,
            &name,
            None,
        )?;
        assert!(reply.ok);
        server.join().unwrap()?;
        Ok(())
    }
    #[test]
    fn pipe_name_is_continuously_owned_and_quit_reply_is_flushed() -> Result<()> {
        let home = tempfile::tempdir()?;
        let name = test_name(home.path())?;
        let server_name = name.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = stop.clone();
        let handler_stop = stop.clone();
        let server = std::thread::spawn(move || {
            serve_named(server_name, server_stop, move |request| {
                if matches!(request.command, Command::Quit) {
                    handler_stop.store(true, Ordering::Release);
                }
                Response::success(request.id, serde_json::json!(true))
            })
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if call_inner(
                &Request {
                    id: 1,
                    command: Command::Status,
                },
                Some(Duration::from_millis(250)),
                &name,
                None,
            )
            .is_ok()
            {
                break;
            }
            ensure!(Instant::now() < deadline, "server did not become ready");
            std::thread::sleep(Duration::from_millis(10));
        }
        let security = wispy_platform::Security::current_user()?;
        for id in 2..52 {
            assert!(
                listener(&name, &security, true).is_err(),
                "name became available to a squatter"
            );
            assert!(
                call_inner(
                    &Request {
                        id,
                        command: Command::Status
                    },
                    None,
                    &name,
                    None
                )?
                .ok
            );
        }
        // Delay reading until after shutdown. The server must flush, not discard.
        let client = Handle(unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                None,
            )?
        });
        write_line(
            client.raw(),
            &encode(&Request {
                id: 99,
                command: Command::Quit,
            })?,
            &AtomicBool::new(false),
        )?;
        std::thread::sleep(Duration::from_millis(150));
        let reply: Response = decode(&read_line(
            client.raw(),
            &AtomicBool::new(false),
            Duration::from_secs(3),
        )?)?;
        assert_eq!(reply.id, 99);
        assert!(reply.ok);
        drop(client);
        server.join().unwrap()?;
        Ok(())
    }
}
