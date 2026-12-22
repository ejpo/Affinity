//! Small Win32 helpers: hide the GPUI window for tray behaviour, the
//! single-instance guard, and elevation (administrator) support.

use std::path::Path;
use std::sync::OnceLock;

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_CANCELLED, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE,
    HLOCAL, HWND, LUID, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LookupPrivilegeNameW, LookupPrivilegeValueW,
    PSECURITY_DESCRIPTOR, SE_CHANGE_NOTIFY_NAME, SE_INC_BASE_PRIORITY_NAME, SE_PRIVILEGE_REMOVED,
    SECURITY_ATTRIBUTES, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION_TYPE, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
    TokenElevationType, TokenElevationTypeFull, TokenPrivileges, TokenUser,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, EVENT_SYSTEM_FOREGROUND, FindWindowExW, GetClassNameW, GetForegroundWindow,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, MB_ICONINFORMATION, MB_OK, MessageBoxW, SW_HIDE, SW_SHOW,
    SW_SHOWNORMAL, ShowWindow, WINEVENT_OUTOFCONTEXT,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

pub const WINDOW_TITLE: &str = "Affinity";

/// Raw HWND, stored as an integer so it can live in plain app state.
#[derive(Clone, Copy, Debug)]
pub struct Hwnd(isize);

impl Hwnd {
    pub fn of(window: &Window) -> Option<Self> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(Self(h.hwnd.get())),
            _ => None,
        }
    }

    fn get(self) -> HWND {
        HWND(self.0 as *mut _)
    }

    pub fn hide(self) {
        unsafe {
            let _ = ShowWindow(self.get(), SW_HIDE);
        }
    }

    /// Un-hide only; GPUI's `activate_window` handles restore and focus.
    pub fn unhide(self) {
        unsafe {
            let _ = ShowWindow(self.get(), SW_SHOW);
        }
    }

    pub fn is_visible(self) -> bool {
        unsafe { IsWindowVisible(self.get()).as_bool() && !IsIconic(self.get()).as_bool() }
    }
}

// ---------- elevation ----------

/// This process's access token, closed on drop.
struct Token(HANDLE);

impl Token {
    fn open(access: windows::Win32::Security::TOKEN_ACCESS_MASK) -> Option<Self> {
        let mut token = HANDLE::default();
        unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) }.ok()?;
        Some(Self(token))
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// True when running with an elevated (administrator) token.
/// Shares the helper's check, so the app and the helper can't disagree.
pub fn is_elevated() -> bool {
    affinity_helper::elevation().unwrap_or(false)
}

/// True when someone chose to run Affinity as administrator, through UAC.
/// False with UAC off or in the built-in Administrator account: there every
/// program is elevated, so there's no unelevated way to run, and nothing
/// less trusted to keep out.
pub fn run_as_administrator() -> bool {
    let Some(token) = Token::open(TOKEN_QUERY) else { return false };
    let mut kind = TOKEN_ELEVATION_TYPE::default();
    let mut len = 0;
    unsafe {
        GetTokenInformation(
            token.0,
            TokenElevationType,
            Some((&raw mut kind).cast()),
            size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut len,
        )
    }
    .is_ok()
        && kind == TokenElevationTypeFull
}

/// A plain message box, for before there's a window.
pub fn show_message(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(WINDOW_TITLE), MB_OK | MB_ICONINFORMATION) };
}

/// Privileges Affinity may use. Everything else is removed from the token at
/// startup (see `drop_unneeded_privileges`).
const KEEP_PRIVILEGES: [PCWSTR; 2] = [
    // Raising a process to Realtime priority.
    SE_INC_BASE_PRIORITY_NAME,
    // Path traversal; Windows expects every token to have it.
    SE_CHANGE_NOTIFY_NAME,
];

/// Permanently remove every privilege from this process's token except
/// `KEEP_PRIVILEGES`. Matters when elevated: an admin token holds powerful
/// privileges such as SeDebugPrivilege (open any process with full access),
/// SeTakeOwnershipPrivilege and SeLoadDriverPrivilege, switched off but
/// available to any code running in the process. Removed privileges can't be
/// switched back on. Returns how many were removed.
pub fn drop_unneeded_privileges() -> Result<usize, String> {
    let token = Token::open(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY).ok_or("couldn't open process token")?;
    unsafe {
        let keep: Vec<LUID> = KEEP_PRIVILEGES
            .iter()
            .filter_map(|name| {
                let mut luid = LUID::default();
                LookupPrivilegeValueW(None, *name, &mut luid).ok().map(|_| luid)
            })
            .collect();

        // TOKEN_PRIVILEGES with a variable-length array; u64s keep it aligned.
        let mut buf = vec![0u64; 512];
        let mut len = 0;
        GetTokenInformation(
            token.0,
            TokenPrivileges,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * 8) as u32,
            &mut len,
        )
        .map_err(|e| e.message())?;
        let privs = &mut *buf.as_mut_ptr().cast::<TOKEN_PRIVILEGES>();
        let entries =
            std::slice::from_raw_parts_mut(privs.Privileges.as_mut_ptr(), privs.PrivilegeCount as usize);
        let mut removed = 0;
        for entry in entries.iter_mut() {
            let kept = keep.iter().any(|k| k.LowPart == entry.Luid.LowPart && k.HighPart == entry.Luid.HighPart);
            entry.Attributes = if kept {
                entry.Attributes // unchanged
            } else {
                removed += 1;
                SE_PRIVILEGE_REMOVED
            };
        }
        AdjustTokenPrivileges(token.0, false, Some(privs), 0, None, None).map_err(|e| e.message())?;
        if GetLastError() == ERROR_NOT_ALL_ASSIGNED {
            return Err("some privileges couldn't be removed".into());
        }
        Ok(removed)
    }
}

/// Names of the privileges this process's token still holds.
pub fn current_privileges() -> Vec<String> {
    let Some(token) = Token::open(TOKEN_QUERY) else { return Vec::new() };
    let mut buf = vec![0u64; 512];
    let mut len = 0;
    unsafe {
        if GetTokenInformation(token.0, TokenPrivileges, Some(buf.as_mut_ptr().cast()), (buf.len() * 8) as u32, &mut len)
            .is_err()
        {
            return Vec::new();
        }
        let privs = &*buf.as_ptr().cast::<TOKEN_PRIVILEGES>();
        let entries = std::slice::from_raw_parts(privs.Privileges.as_ptr(), privs.PrivilegeCount as usize);
        entries
            .iter()
            .filter_map(|e| {
                let mut name = [0u16; 128];
                let mut n = name.len() as u32;
                LookupPrivilegeNameW(None, &e.Luid, Some(PWSTR(name.as_mut_ptr())), &mut n).ok()?;
                Some(String::from_utf16_lossy(&name[..n as usize]))
            })
            .collect()
    }
}

/// The signed-in user's SID, e.g. "S-1-5-21-…". The same whether or not
/// this process is elevated.
pub fn user_sid() -> Option<String> {
    let token = Token::open(TOKEN_QUERY)?;
    // TOKEN_USER plus the SID it points into; u64s keep it pointer-aligned.
    let mut buf = [0u64; 64];
    let mut len = 0;
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            &mut len,
        )
        .ok()?;
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

/// COM for the current thread, if it isn't already set up in another mode.
pub struct Com(bool);

impl Com {
    pub fn init() -> Self {
        // S_OK and S_FALSE (already initialised) both need a matching
        // CoUninitialize; RPC_E_CHANGED_MODE means COM is usable but not ours.
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}

/// Run `exe` as administrator, showing the UAC prompt, and wait for it to
/// finish. `Ok(None)` if the user said no at the prompt, otherwise the exit
/// code. Blocks, so call it off the UI thread.
pub fn run_elevated(exe: &Path, args: &[String]) -> Result<Option<u32>, String> {
    let _com = Com::init();
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" "));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        // Only set-rules shows anything: its question (helper/src/confirm.rs).
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => {}
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
        Err(e) => return Err(e.message()),
    }
    if info.hProcess.is_invalid() {
        return Err("Windows didn't start it".into());
    }
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let read = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        read.map_err(|e| e.message())?;
        Ok(Some(code))
    }
}

/// Running on battery. A PC without one, or an unknown state, counts as mains.
pub fn on_battery() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    // ACLineStatus: 0 offline, 1 online, 255 unknown.
    unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.ACLineStatus == 0
}

/// The process whose window is in the foreground.
pub fn foreground_pid() -> Option<u32> {
    unsafe {
        let mut window = GetForegroundWindow();
        if window.is_invalid() {
            return None;
        }
        // Store apps sit in a frame owned by ApplicationFrameHost.exe; the
        // app's own window is inside it.
        let mut class = [0u16; 64];
        let len = GetClassNameW(window, &mut class) as usize;
        if String::from_utf16_lossy(&class[..len]) == "ApplicationFrameWindow" {
            if let Ok(inner) = FindWindowExW(Some(window), None, w!("Windows.UI.Core.CoreWindow"), None) {
                window = inner;
            }
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

static FOREGROUND_CHANGED: OnceLock<async_channel::Sender<()>> = OnceLock::new();

unsafe extern "system" fn on_foreground_event(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    if let Some(tx) = FOREGROUND_CHANGED.get() {
        // Full means a change is already waiting to be handled.
        let _ = tx.try_send(());
    }
}

/// Send on `tx` each time another window comes to the front, for as long as
/// Affinity runs. Call it once, on a thread with a message loop. The hook is
/// out-of-context: Windows only posts events to Affinity, and none of its
/// code is loaded into other programs.
pub fn watch_foreground(tx: async_channel::Sender<()>) -> bool {
    if FOREGROUND_CHANGED.set(tx).is_err() {
        return false;
    }
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_foreground_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    !hook.is_invalid()
}

/// Open an https link in the default browser.
pub fn open_link(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("not an https link".into());
    }
    let _com = Com::init();
    let file = HSTRING::from(url);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("open"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOW.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| e.message())
}

/// Open a folder in Explorer.
pub fn open_folder(dir: &Path) -> Result<(), String> {
    let _com = Com::init();
    let file = HSTRING::from(dir.as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("explore"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOW.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| e.message())
}

/// Quote one argument the way the C runtime (and Rust's `std::env::args`)
/// splits a command line.
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            c => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

// ---------- single instance ----------

/// Named auto-reset event: the first instance owns it and waits on it; a
/// later launch signals it ("show your window") and exits.
pub enum Instance {
    First(ShowSignal),
    AlreadyRunning,
}

pub struct ShowSignal(HANDLE);

// The handle is only waited on from one background thread.
unsafe impl Send for ShowSignal {}

impl ShowSignal {
    /// Blocks until another launch asks us to show the window.
    pub fn wait(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, INFINITE) }.0 == 0
    }
}

/// Create (or open) the show event. Its security lets the signed-in user
/// signal it from an unelevated launch even when an elevated instance
/// created it: by default that object would be owned by Administrators
/// and labelled high integrity.
/// Returns the handle and whether the event already existed.
fn create_show_event() -> windows::core::Result<(HANDLE, bool)> {
    let name = w!("Local\\AffinityTool.Show");
    let sddl = user_sid().map(|sid| HSTRING::from(format!("D:(A;;GA;;;{sid})(A;;GA;;;SY)S:(ML;;NW;;;ME)")));
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let have_sd = sddl.as_ref().is_some_and(|s| {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(s, SDDL_REVISION_1, &mut sd, None).is_ok()
        });
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let event = CreateEventW(have_sd.then_some(&raw const attrs), false, false, name);
        // Read before anything else can overwrite it.
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        if have_sd {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
        Ok((event?, existed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs on the test process's own token, which is fine: nothing else
    /// in the tests needs a privilege.
    #[test]
    fn drops_all_but_kept_privileges() {
        let before = current_privileges();
        let removed = drop_unneeded_privileges().unwrap();
        let after = current_privileges();
        let allowed = ["SeIncreaseBasePriorityPrivilege", "SeChangeNotifyPrivilege"];
        assert!(after.iter().all(|p| allowed.contains(&p.as_str())), "still held: {after:?}");
        assert_eq!(before.len() - after.len(), removed, "before: {before:?}");
        assert!(after.iter().any(|p| p == "SeChangeNotifyPrivilege"));
    }

    /// The query must work, and only ever say yes for an elevated process.
    #[test]
    fn run_as_administrator_implies_elevated() {
        assert!(!run_as_administrator() || is_elevated());
        // Elevated by choice or not, it must agree with the token's kind.
        let token = Token::open(TOKEN_QUERY).unwrap();
        let (mut kind, mut len) = (TOKEN_ELEVATION_TYPE::default(), 0);
        unsafe { GetTokenInformation(token.0, TokenElevationType, Some((&raw mut kind).cast()), 4, &mut len) }.unwrap();
        assert!((1..=3).contains(&kind.0), "elevation type {}", kind.0);
    }

    #[test]
    fn reads_user_sid() {
        assert!(user_sid().is_some_and(|s| s.starts_with("S-1-5-")));
    }

    /// Quoted arguments survive Windows' own command-line splitting.
    #[test]
    fn quoted_args_round_trip() {
        use windows::Win32::UI::Shell::CommandLineToArgvW;
        let args = [
            "set-rules",
            r"C:\Program Files\Game\game.exe|0x3|High",
            r"C:\x.exe|0x1|-",
            "",
            r"ends\",
            r#"has "quotes" and \" backslash"#,
        ];
        let line = std::iter::once("exe".to_string()).chain(args.iter().map(|a| quote_arg(a))).collect::<Vec<_>>().join(" ");
        let mut n = 0;
        let parsed = unsafe { CommandLineToArgvW(&HSTRING::from(line), &mut n) };
        let parsed: Vec<String> = (1..n as usize).map(|i| unsafe { (*parsed.add(i)).to_string().unwrap() }).collect();
        assert_eq!(parsed, args);
    }
}

pub fn claim_single_instance() -> Instance {
    // Intentionally never closed: it lives as long as the process.
    let Ok((event, existed)) = create_show_event() else {
        return Instance::AlreadyRunning;
    };
    if !existed {
        return Instance::First(ShowSignal(event));
    }
    unsafe {
        // Let the running instance take the foreground, then wake it.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = SetEvent(event);
    }
    Instance::AlreadyRunning
}
