//! The Windows service that runs the helper as SYSTEM.
//!
//! A service rather than a scheduled task because Windows itself then limits
//! it, before any of the helper's code runs:
//! - **Required privileges:** the service gets only the two it names, not
//!   the twenty or so a SYSTEM process normally has.
//! - **Restricted service SID:** the process can only write to things that
//!   grant this service's own identity (`SERVICE_SID`) access: its log
//!   folder and its status key. Being SYSTEM isn't enough, so it can't
//!   change its own exe, its rules or the rest of the PC's files.

use std::path::Path;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS, HLOCAL, LocalFree, WIN32_ERROR,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_ACTION, SC_ACTION_RESTART, SC_HANDLE, SC_MANAGER_CONNECT,
    SC_MANAGER_CREATE_SERVICE, SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_CONFIG, SERVICE_CONFIG_DESCRIPTION,
    SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO, SERVICE_CONFIG_SERVICE_SID_INFO,
    SERVICE_CONTROL_STOP, SERVICE_DEMAND_START, SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW,
    SERVICE_QUERY_STATUS, SERVICE_REQUIRED_PRIVILEGES_INFOW, SERVICE_SID_INFO, SERVICE_START, SERVICE_STATUS,
    SERVICE_STOP, SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS, StartServiceW,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

use crate::Mode;

pub const SERVICE_NAME: &str = "AffinityToolHelper";
const DISPLAY_NAME: &str = "AffinityTool system helper";
const DESCRIPTION: &str = "Affinity's optional system helper. Applies the system rules approved in Affinity (CPU cores \
    and priority) to services and other processes Affinity can't change itself. Turn off \"System helper\" in \
    Affinity to remove it.";
/// The identity Windows derives from `SERVICE_NAME` (`sc showsid`), known as
/// `NT SERVICE\AffinityToolHelper`. Changes if the name does.
pub const SERVICE_SID: &str = "S-1-5-80-3401041292-3722202358-849124579-1722534787-3438577789";
/// The only privileges the service is ever given.
const PRIVILEGES: [&str; 2] = ["SeDebugPrivilege", "SeChangeNotifyPrivilege"];
/// `SERVICE_SID_TYPE_RESTRICTED`, which the bindings leave out.
const SID_TYPE_RESTRICTED: u32 = 3;

/// A service or service manager handle, closed on drop.
struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn is(e: &windows::core::Error, code: WIN32_ERROR) -> bool {
    e.code() == code.to_hresult()
}

fn text(e: windows::core::Error) -> String {
    e.message().trim().to_string()
}

fn manager(access: u32) -> windows::core::Result<Handle> {
    unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), access) }.map(Handle)
}

fn open(access: u32) -> windows::core::Result<Handle> {
    let scm = manager(SC_MANAGER_CONNECT)?;
    unsafe { OpenServiceW(scm.0, &HSTRING::from(SERVICE_NAME), access) }.map(Handle)
}

/// Who may do what with the service. Administrators and SYSTEM: everything.
/// People logged on at this PC (INTERACTIVE, not services, scheduled tasks
/// or network logons) may see its state and, with `Mode::WithApp`, start
/// it, so a standard Affinity can do that without a UAC prompt. Starting it
/// only ever runs the fixed exe in Program Files with the rules
/// administrators approved. Nobody else can stop, change or delete it.
///
/// In a service's descriptor, LC is "query status", RP "start" and RC "read
/// these permissions".
fn sddl(mode: Mode) -> &'static str {
    match mode {
        Mode::WithApp => "D:P(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;SY)(A;;LCRPRC;;;IU)",
        Mode::Always => "D:P(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;SY)(A;;LCRC;;;IU)",
    }
}

/// Create the service, or bring an existing one in line. Doesn't start it.
/// Needs administrator.
pub fn register(exe: &Path, mode: Mode) -> Result<(), String> {
    // Quoted: an unquoted path with spaces could run C:\Program.exe.
    let command = HSTRING::from(format!("\"{}\" run", exe.display()));
    let start = if mode == Mode::Always { SERVICE_AUTO_START } else { SERVICE_DEMAND_START };
    let (name, display, account) =
        (HSTRING::from(SERVICE_NAME), HSTRING::from(DISPLAY_NAME), HSTRING::from("LocalSystem"));
    let none = PCWSTR::null();
    let scm = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE).map_err(text)?;
    let created = unsafe {
        CreateServiceW(
            scm.0,
            &name,
            &display,
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            start,
            SERVICE_ERROR_NORMAL,
            &command,
            none,
            None,
            none,
            &account,
            none,
        )
    };
    let service = match created {
        Ok(h) => Handle(h),
        Err(e) if is(&e, ERROR_SERVICE_EXISTS) => {
            let service = open(SERVICE_ALL_ACCESS).map_err(text)?;
            unsafe {
                ChangeServiceConfigW(
                    service.0,
                    SERVICE_WIN32_OWN_PROCESS,
                    start,
                    SERVICE_ERROR_NORMAL,
                    &command,
                    none,
                    None,
                    none,
                    &account,
                    none,
                    &display,
                )
            }
            .map_err(text)?;
            service
        }
        Err(e) => return Err(text(e)),
    };
    let set = |what: &str, level: SERVICE_CONFIG, info: *const core::ffi::c_void| {
        unsafe { ChangeServiceConfig2W(service.0, level, Some(info)) }.map_err(|e| format!("{what}: {}", text(e)))
    };

    let sid = SERVICE_SID_INFO { dwServiceSidType: SID_TYPE_RESTRICTED };
    set("restricting what it can write to", SERVICE_CONFIG_SERVICE_SID_INFO, (&raw const sid).cast())?;

    // A list of strings, each ending in a zero, with one more at the end.
    let mut privileges: Vec<u16> = PRIVILEGES.iter().flat_map(|p| wide(p)).chain([0]).collect();
    let required = SERVICE_REQUIRED_PRIVILEGES_INFOW { pmszRequiredPrivileges: PWSTR(privileges.as_mut_ptr()) };
    set("limiting its privileges", SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO, (&raw const required).cast())?;

    // Start again after a crash, at most three times a day.
    let mut actions = [SC_ACTION { Type: SC_ACTION_RESTART, Delay: 60_000 }; 3];
    let failure = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 24 * 60 * 60,
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
        ..Default::default()
    };
    set("setting its restarts", SERVICE_CONFIG_FAILURE_ACTIONS, (&raw const failure).cast())?;

    let mut about = wide(DESCRIPTION);
    let description = SERVICE_DESCRIPTIONW { lpDescription: PWSTR(about.as_mut_ptr()) };
    set("describing it", SERVICE_CONFIG_DESCRIPTION, (&raw const description).cast())?;

    with_descriptor(sddl(mode), |sd| unsafe {
        windows::Win32::System::Services::SetServiceObjectSecurity(service.0, DACL_SECURITY_INFORMATION, sd)
            .map_err(|e| format!("setting its permissions: {}", text(e)))
    })
}

/// Call `f` with the security descriptor `sddl` describes.
pub(crate) fn with_descriptor<T>(
    sddl: &str,
    f: impl FnOnce(PSECURITY_DESCRIPTOR) -> Result<T, String>,
) -> Result<T, String> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut sd, None)
            .map_err(text)?;
        let result = f(sd);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        result
    }
}

/// Start it. Needs administrator or, with `Mode::WithApp`, someone logged on
/// at this PC (see `sddl`). Already running is fine.
pub fn start() -> Result<(), String> {
    let service = open(SERVICE_START).map_err(text)?;
    match unsafe { StartServiceW(service.0, None) } {
        Ok(()) => Ok(()),
        Err(e) if is(&e, ERROR_SERVICE_ALREADY_RUNNING) => Ok(()),
        Err(e) => Err(text(e)),
    }
}

/// Stop it and wait until it has. Not running, or not existing, is fine.
pub fn stop() {
    let Ok(service) = open(SERVICE_STOP | SERVICE_QUERY_STATUS) else { return };
    let mut status = SERVICE_STATUS::default();
    let since = Instant::now();
    unsafe {
        let _ = ControlService(service.0, SERVICE_CONTROL_STOP, &mut status);
        while QueryServiceStatus(service.0, &mut status).is_ok()
            && status.dwCurrentState != SERVICE_STOPPED
            && since.elapsed() < Duration::from_secs(15)
        {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Stop and remove it. Not having one counts as success.
pub fn delete() -> Result<(), String> {
    stop();
    // DELETE, the standard right.
    let service = match open(0x1_0000) {
        Ok(s) => s,
        Err(e) if is(&e, ERROR_SERVICE_DOES_NOT_EXIST) => return Ok(()),
        Err(e) => return Err(text(e)),
    };
    unsafe { DeleteService(service.0) }.map_err(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_with_app_lets_logged_on_users_start_it() {
        // RP is "start", WP "stop", DC "change", WD/WO "take over".
        let users = |m| sddl(m).split("(A;;").find_map(|a| a.strip_suffix(";;;IU)")).unwrap().to_string();
        assert_eq!(users(Mode::WithApp), "LCRPRC");
        assert_eq!(users(Mode::Always), "LCRC");
        for m in [Mode::WithApp, Mode::Always] {
            with_descriptor(sddl(m), |_| Ok(())).unwrap();
            assert!(!sddl(m).contains(";;;AU)") && !sddl(m).contains(";;;WD)"));
        }
    }

    /// Windows makes the SID from the name in capitals: the five parts of
    /// its SHA-1. Ours must be the same, or the service couldn't write to
    /// its own log and status.
    #[test]
    fn service_sid_matches_the_name() {
        use windows::Win32::Security::Cryptography::{BCRYPT_SHA1_ALG_HANDLE, BCryptHash};
        let name: Vec<u8> = SERVICE_NAME.to_uppercase().encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut hash = [0u8; 20];
        assert!(unsafe { BCryptHash(BCRYPT_SHA1_ALG_HANDLE, None, &name, &mut hash) }.is_ok());
        let parts: Vec<String> =
            hash.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()).to_string()).collect();
        assert_eq!(SERVICE_SID, format!("S-1-5-80-{}", parts.join("-")));
    }
}
