//! Typing on this PC's lock screen from a paired PC on the other end of an
//! Ethernet cable.
//!
//! Windows lets no ordinary program touch the lock screen: it runs on its own
//! "secure" desktop. So `intercourse-helper.exe`, put in Program Files with an
//! administrator's OK (the installer's `admin.ps1`), runs as a service
//! ([`run_service`]) and starts an agent ([`run_agent`]) in the user's session,
//! as SYSTEM, which may use that desktop. While the PC is locked, the user's
//! Intercourse hands the controlling device's input to the agent over a named
//! pipe ([`LockScreen`]); the agent puts it in with `SendInput`.
//!
//! Kept safe:
//! - The agent only acts while the session is locked: never on an
//!   administrator prompt (UAC, also a secure desktop), or any program of the
//!   user could approve its own.
//! - Only this session's user (and SYSTEM) may open the pipe, and Intercourse
//!   only talks to a pipe served from its own session, so another user's
//!   program can't pose as the agent and read what's typed (a password).
//! - The helper lives where only administrators can change it: a service
//!   running a file the user could replace would hand out SYSTEM.

use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use ic_core::input::InputInjector;
use ic_proto::InputEvent;
use windows_sys::core::PWSTR;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, SetTokenInformation, TokenPrimary,
    TokenSessionId, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_ALL_ACCESS, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerSessionId, WaitNamedPipeW,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW,
    WTSQueryUserToken, WTSSessionInfoEx, WTSINFOEXW, WTS_CURRENT_SERVER_HANDLE, WTS_SESSIONSTATE_LOCK,
};
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW, SERVICE_ACCEPT_SHUTDOWN,
    SERVICE_ACCEPT_STOP, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_STATUS,
    SERVICE_STATUS_CURRENT_STATE, SERVICE_STOPPED, SERVICE_STOP_PENDING, SERVICE_TABLE_ENTRYW,
    SERVICE_WIN32_OWN_PROCESS,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, OpenInputDesktop, SetThreadDesktop, HDESK,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, GetCurrentProcessId, OpenProcessToken, TerminateProcess,
    WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
};

use crate::input::SendInputInjector;

/// The Windows service (installed by `admin.ps1`).
pub const SERVICE_NAME: &str = "IntercourseHelper";
/// The largest message on the pipe (an input event is a few bytes).
const MAX_MESSAGE: usize = 4096;
/// How often the agent checks which desktop takes input.
const DESKTOP_CHECK: Duration = Duration::from_millis(250);

const NOT_INSTALLED: &str =
    "Its lock screen needs Intercourse installed with the administrator OK: run Install.cmd on it again and choose Yes.";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn pipe_name(session: u32) -> String {
    format!(r"\\.\pipe\intercourse-lockscreen-{session}")
}

fn own_session() -> Result<u32> {
    let mut session = 0;
    // SAFETY: a valid out pointer.
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0 {
        bail!("no session");
    }
    Ok(session)
}

// ----- the user's side ----------------------------------------------------------

/// The user's Intercourse talking to the agent (while the PC is locked).
#[derive(Default)]
pub struct LockScreen {
    pipe: Mutex<Option<File>>,
}

impl LockScreen {
    fn connect() -> Result<File> {
        let session = own_session()?;
        Self::connect_to(&pipe_name(session), session)
    }

    /// Opens the pipe if it's served from `session` (this user's).
    fn connect_to(name: &str, session: u32) -> Result<File> {
        const ERROR_PIPE_BUSY: i32 = 231;
        let open = || std::fs::OpenOptions::new().write(true).open(name);
        let pipe = match open() {
            // Between two connections for a moment: wait for it.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                let wide_name = wide(name);
                // SAFETY: a valid name; waits at most a second.
                unsafe { WaitNamedPipeW(wide_name.as_ptr(), 1000) };
                open()
            }
            other => other,
        }
        .map_err(|_| anyhow!(NOT_INSTALLED))?;
        let mut server = u32::MAX;
        // SAFETY: a pipe handle owned by `pipe`, and a valid out pointer.
        let ok = unsafe { GetNamedPipeServerSessionId(pipe.as_raw_handle() as HANDLE, &mut server) };
        if ok == 0 || server != session {
            bail!("the lock-screen helper isn't this PC's own");
        }
        Ok(pipe)
    }

    /// Ok if the agent can be reached, else why not.
    pub fn ready(&self) -> Result<()> {
        let mut pipe = self.pipe.lock().unwrap();
        if pipe.is_none() {
            *pipe = Some(Self::connect()?);
        }
        Ok(())
    }

    /// Hands one event to the agent (reconnecting once if the pipe broke).
    pub fn send(&self, ev: &InputEvent) -> bool {
        let Ok(body) = ic_proto::encode(ev) else { return false };
        let mut frame = (body.len() as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(&body);
        let mut pipe = self.pipe.lock().unwrap();
        for _ in 0..2 {
            if pipe.is_none() {
                *pipe = Self::connect().ok();
            }
            let Some(p) = pipe.as_mut() else { return false };
            if p.write_all(&frame).is_ok() {
                return true;
            }
            *pipe = None;
        }
        false
    }

    /// Lets the agent go (the PC was unlocked).
    pub fn close(&self) {
        *self.pipe.lock().unwrap() = None;
    }
}

// ----- the agent (SYSTEM, in the user's session) --------------------------------

/// Serves the pipe and puts the input it gets on the lock screen. Runs until
/// killed (by the service).
pub fn run_agent() -> Result<()> {
    let session = own_session()?;
    let injector = SendInputInjector::direct();
    let mut desktop = InputDesktop::default();
    log(&format!("agent started in session {session}"));
    loop {
        // Only once someone is signed in: the pipe is theirs.
        let Some(user) = session_user(session) else {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        };
        let pipe = match create_pipe(&pipe_name(session), &format!("D:P(A;;GA;;;SY)(A;;GRGW;;;{user})")) {
            Ok(p) => p,
            Err(e) => {
                log(&format!("pipe: {e:#}"));
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
        };
        // SAFETY: the pipe handle; ConnectNamedPipe blocks until a client comes.
        let connected = unsafe {
            ConnectNamedPipe(pipe, std::ptr::null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED
        };
        // SAFETY: the handle is ours; the File closes it.
        let mut file = unsafe { File::from_raw_handle(pipe as _) };
        if connected {
            serve(&mut file, session, &injector, &mut desktop);
            // Let go of anything still held down.
            injector.inject(&InputEvent::Leave);
        }
        // SAFETY: the pipe handle, still open (owned by `file`).
        unsafe { DisconnectNamedPipe(file.as_raw_handle() as HANDLE) };
    }
}

/// The next event on the pipe: `None` when it ends or goes wrong; an event
/// this version doesn't know is skipped.
fn read_event(pipe: &mut File) -> Option<Option<InputEvent>> {
    let mut len = [0u8; 4];
    pipe.read_exact(&mut len).ok()?;
    let n = u32::from_le_bytes(len) as usize;
    if n > MAX_MESSAGE {
        return None;
    }
    let mut body = vec![0u8; n];
    pipe.read_exact(&mut body).ok()?;
    Some(ic_proto::decode::<InputEvent>(&body).ok())
}

fn serve(pipe: &mut File, session: u32, injector: &SendInputInjector, desktop: &mut InputDesktop) {
    while let Some(ev) = read_event(pipe) {
        let Some(ev) = ev else { continue };
        // The lock screen only: not an administrator prompt.
        if !session_locked(session) {
            continue;
        }
        desktop.follow();
        injector.inject(&ev);
    }
}

/// Keeps the agent's thread on the desktop that takes input (the lock
/// screen's), checked now and then.
#[derive(Default)]
struct InputDesktop {
    current: Option<isize>,
    checked: Option<Instant>,
}

impl InputDesktop {
    fn follow(&mut self) {
        if self.checked.is_some_and(|t| t.elapsed() < DESKTOP_CHECK) {
            return;
        }
        self.checked = Some(Instant::now());
        const GENERIC_ALL: u32 = 0x1000_0000;
        // SAFETY: desktop handles opened here; the thread has no windows or hooks.
        unsafe {
            let d: HDESK = OpenInputDesktop(0, 0, GENERIC_ALL);
            if d.is_null() {
                return;
            }
            if SetThreadDesktop(d) == 0 {
                CloseDesktop(d);
                return;
            }
            if let Some(old) = self.current.replace(d as isize) {
                CloseDesktop(old as HDESK);
            }
        }
    }
}

/// Whether the session's lock screen is up.
fn session_locked(session: u32) -> bool {
    let mut buf: PWSTR = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: Windows allocates the buffer; it's freed below.
    unsafe {
        if WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session,
            WTSSessionInfoEx,
            &mut buf,
            &mut len,
        ) == 0
            || buf.is_null()
        {
            return false;
        }
        let info = &*(buf as *const WTSINFOEXW);
        let locked =
            info.Level == 1 && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32;
        WTSFreeMemory(buf.cast());
        locked
    }
}

/// The SID ("S-1-5-21-...") of the user signed in to `session`.
fn session_user(session: u32) -> Option<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a valid out pointer; the token is closed by `token_user`.
    if unsafe { WTSQueryUserToken(session, &mut token) } == 0 {
        return None;
    }
    token_user(token)
}

/// The SID of a token's user, as text. Closes the token.
fn token_user(token: HANDLE) -> Option<String> {
    // SAFETY: the token is open; buffers are made and freed here.
    unsafe {
        let mut buf = vec![0u64; 64];
        let mut len = 0u32;
        let ok =
            GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut len);
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text: PWSTR = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return None;
        }
        let n = (0..).take_while(|&i| *text.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
        LocalFree(text.cast());
        Some(sid)
    }
}

/// A one-instance, inbound, local-only pipe with the given access rules.
fn create_pipe(name: &str, sddl: &str) -> Result<HANDLE> {
    // SAFETY: the security descriptor is made here and freed after use.
    unsafe {
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let rules = wide(sddl);
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rules.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            bail!("bad access rules ({})", GetLastError());
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let name = wide(name);
        // First instance: if anything else already serves this name, fail.
        let pipe = CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            64 * 1024,
            0,
            &sa,
        );
        LocalFree(sd);
        if pipe == INVALID_HANDLE_VALUE {
            bail!("the pipe is taken or can't be made ({})", GetLastError());
        }
        Ok(pipe)
    }
}

// ----- the service --------------------------------------------------------------

static STATUS: AtomicIsize = AtomicIsize::new(0);
static STOP: AtomicBool = AtomicBool::new(false);

/// Runs as the Windows service: keeps an agent running in the session at the
/// console. Returns when the service stops.
pub fn run_service() -> Result<()> {
    let mut name = wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: name.as_mut_ptr(), lpServiceProc: Some(service_main) },
        SERVICE_TABLE_ENTRYW { lpServiceName: std::ptr::null_mut(), lpServiceProc: None },
    ];
    // SAFETY: the table outlives the call, which returns when the service stops.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        bail!("not started by Windows as a service");
    }
    Ok(())
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let name = wide(SERVICE_NAME);
    let handle = RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(on_control), std::ptr::null_mut());
    if handle.is_null() {
        return;
    }
    STATUS.store(handle as isize, Ordering::Relaxed);
    set_status(SERVICE_RUNNING);
    log("service started");
    supervise();
    log("service stopped");
    set_status(SERVICE_STOPPED);
}

unsafe extern "system" fn on_control(
    code: u32,
    _: u32,
    _: *mut core::ffi::c_void,
    _: *mut core::ffi::c_void,
) -> u32 {
    if code == SERVICE_CONTROL_STOP || code == SERVICE_CONTROL_SHUTDOWN {
        STOP.store(true, Ordering::Relaxed);
        set_status(SERVICE_STOP_PENDING);
    }
    0
}

fn set_status(state: SERVICE_STATUS_CURRENT_STATE) {
    let accepted = if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 5000,
    };
    // SAFETY: the handle Windows gave the service, and a valid status.
    unsafe { SetServiceStatus(STATUS.load(Ordering::Relaxed) as _, &status) };
}

/// Keeps one agent running in the console session (a new one when the
/// session changes or it exits) until the service stops.
fn supervise() {
    let mut agent: Option<(u32, HANDLE)> = None;
    while !STOP.load(Ordering::Relaxed) {
        // SAFETY: plain queries; process handles owned here.
        unsafe {
            let session = WTSGetActiveConsoleSessionId();
            let running =
                agent.is_some_and(|(s, p)| s == session && WaitForSingleObject(p, 0) == WAIT_TIMEOUT);
            if !running {
                if let Some((_, p)) = agent.take() {
                    TerminateProcess(p, 0);
                    CloseHandle(p);
                }
                if session != u32::MAX {
                    match spawn_agent(session) {
                        Ok(p) => agent = Some((session, p)),
                        Err(e) => log(&format!("agent for session {session}: {e:#}")),
                    }
                }
            }
        }
        for _ in 0..20 {
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if let Some((_, p)) = agent {
        // SAFETY: the agent's process handle.
        unsafe {
            TerminateProcess(p, 0);
            CloseHandle(p);
        }
    }
}

/// Starts `intercourse-helper.exe agent` in `session`, as SYSTEM, on the
/// secure desktop.
fn spawn_agent(session: u32) -> Result<HANDLE> {
    let exe = std::env::current_exe()?;
    let mut command = wide(&format!("\"{}\" agent", exe.display()));
    let mut desktop = wide(r"winsta0\winlogon");
    // SAFETY: tokens and process handles made here; strings outlive the call.
    unsafe {
        let mut own: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own) == 0 {
            bail!("no token ({})", GetLastError());
        }
        let mut token: HANDLE = std::ptr::null_mut();
        let ok = DuplicateTokenEx(
            own,
            TOKEN_ALL_ACCESS,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut token,
        );
        CloseHandle(own);
        if ok == 0 {
            bail!("can't copy the token ({})", GetLastError());
        }
        let ok = SetTokenInformation(
            token,
            TokenSessionId,
            (&session as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        if ok == 0 {
            CloseHandle(token);
            bail!("can't move the token to session {session} ({})", GetLastError());
        }
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = desktop.as_mut_ptr();
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessAsUserW(
            token,
            std::ptr::null(),
            command.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        );
        CloseHandle(token);
        if ok == 0 {
            bail!("can't start the agent ({})", GetLastError());
        }
        CloseHandle(pi.hThread);
        Ok(pi.hProcess)
    }
}

/// A few lines about the helper in %ProgramData%\Intercourse\helper.log
/// (it has no window; kept small).
fn log(line: &str) {
    let Some(dir) = std::env::var_os("ProgramData").map(|d| std::path::PathBuf::from(d).join("Intercourse"))
    else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("helper.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let secs =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = writeln!(f, "{secs} {line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::TOKEN_QUERY;

    /// The pipe the agent serves, as this user can test it: made with the
    /// same rules (this user and SYSTEM only), opened the way Intercourse
    /// opens it (checking it's served from this session), carrying events.
    #[test]
    fn the_pipe_carries_input_from_this_session_only() {
        let session = own_session().unwrap();
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: a valid out pointer; `token_user` closes the token.
        assert_ne!(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }, 0);
        let me = token_user(token).expect("this user's SID");
        assert!(me.starts_with("S-1-"), "{me}");

        let name = format!(r"\\.\pipe\intercourse-lockscreen-test-{}", std::process::id());
        let pipe = create_pipe(&name, &format!("D:P(A;;GA;;;SY)(A;;GRGW;;;{me})")).unwrap() as isize;
        // Only one: a second instance of the name is refused (no posing as the agent).
        assert!(create_pipe(&name, "D:P(A;;GA;;;SY)").is_err());

        let server = std::thread::spawn(move || {
            let pipe = pipe as HANDLE;
            // SAFETY: the pipe handle made above; the File owns it from here.
            unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) };
            let mut file = unsafe { File::from_raw_handle(pipe as _) };
            (read_event(&mut file), read_event(&mut file), read_event(&mut file))
        });

        // A pipe served from another session than expected: refused.
        let other = format!("{name}-other");
        let squatter = create_pipe(&other, &format!("D:P(A;;GA;;;SY)(A;;GRGW;;;{me})")).unwrap();
        assert!(LockScreen::connect_to(&other, session + 1).is_err());
        // SAFETY: the handle made above.
        unsafe { CloseHandle(squatter) };

        let link = LockScreen::default();
        *link.pipe.lock().unwrap() = Some(LockScreen::connect_to(&name, session).unwrap());
        let key = InputEvent::Key { key: 0x04, down: true, text: Some("a".into()) };
        assert!(link.send(&key));
        assert!(link.send(&InputEvent::Leave));
        link.close();
        let (a, b, end) = server.join().unwrap();
        assert_eq!(a, Some(Some(key)));
        assert_eq!(b, Some(Some(InputEvent::Leave)));
        assert_eq!(end, None, "closed");
    }

    #[test]
    fn nothing_to_reach_without_the_helper() {
        let err = LockScreen::connect_to(r"\\.\pipe\intercourse-lockscreen-nobody", 0).unwrap_err();
        assert!(err.to_string().contains("Install.cmd"), "{err}");
    }
}
