//! Token and permission checks: privilege removal, the short SeDebugPrivilege
//! window, integrity levels and "only administrators can change this file".

use std::path::Path;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_NOT_ALL_ASSIGNED, ERROR_SUCCESS, GetLastError, HANDLE, HLOCAL, LUID, LocalFree,
};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, GetAce,
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DEBUG_NAME, SE_PRIVILEGE_ENABLED, SE_PRIVILEGE_REMOVED,
    TOKEN_ACCESS_MASK, TOKEN_ADJUST_PRIVILEGES, TOKEN_MANDATORY_LABEL, TOKEN_PRIVILEGES, TOKEN_PRIVILEGES_ATTRIBUTES,
    TOKEN_QUERY, TokenIntegrityLevel, TokenPrivileges,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PCWSTR, PWSTR};

/// An access token, closed on drop.
struct Token(HANDLE);

impl Token {
    fn of_process(process: HANDLE, access: TOKEN_ACCESS_MASK) -> Option<Self> {
        let mut token = HANDLE::default();
        unsafe { OpenProcessToken(process, access, &mut token) }.ok()?;
        Some(Self(token))
    }

    fn own(access: TOKEN_ACCESS_MASK) -> Option<Self> {
        Self::of_process(unsafe { GetCurrentProcess() }, access)
    }

    /// Fixed-size query into a u64 buffer (keeps pointers in it aligned).
    fn info(&self, class: windows::Win32::Security::TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
        let mut buf = vec![0u64; 512];
        let mut len = 0;
        unsafe { GetTokenInformation(self.0, class, Some(buf.as_mut_ptr().cast()), (buf.len() * 8) as u32, &mut len) }
            .ok()?;
        Some(buf)
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn sid_string(sid: PSID) -> Option<String> {
    let mut text = PWSTR::null();
    unsafe {
        ConvertSidToStringSidW(sid, &mut text).ok()?;
        let s = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        s
    }
}

/// True when running elevated. A failed check is logged and counts as not
/// elevated, so a command that needs administrator rights refuses to run.
pub fn is_elevated() -> bool {
    match affinity_helper::elevation() {
        Ok(elevated) => elevated,
        Err(e) => {
            affinity_helper::log::write(&format!("couldn't check for administrator rights: {}", e.message()));
            false
        }
    }
}

fn lookup(name: PCWSTR) -> Option<LUID> {
    let mut luid = LUID::default();
    unsafe { LookupPrivilegeValueW(None, name, &mut luid) }.ok().map(|_| luid)
}

/// Permanently remove every privilege except `keep`. Removed privileges
/// can't be turned back on by anything running in this process.
pub fn keep_only_privileges(keep: &[PCWSTR]) -> Result<(), String> {
    let token = Token::own(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY).ok_or("couldn't open the process token")?;
    let keep: Vec<LUID> = keep.iter().filter_map(|n| lookup(*n)).collect();
    let mut buf = token.info(TokenPrivileges).ok_or("couldn't read privileges")?;
    unsafe {
        let privs = &mut *buf.as_mut_ptr().cast::<TOKEN_PRIVILEGES>();
        let entries = std::slice::from_raw_parts_mut(privs.Privileges.as_mut_ptr(), privs.PrivilegeCount as usize);
        for e in entries.iter_mut() {
            let kept = keep.iter().any(|k| k.LowPart == e.Luid.LowPart && k.HighPart == e.Luid.HighPart);
            if !kept {
                e.Attributes = SE_PRIVILEGE_REMOVED;
            } else {
                // Kept, but switched off until it's needed.
                e.Attributes = TOKEN_PRIVILEGES_ATTRIBUTES(0);
            }
        }
        AdjustTokenPrivileges(token.0, false, Some(privs), 0, None, None).map_err(|e| e.message())?;
        if GetLastError() == ERROR_NOT_ALL_ASSIGNED {
            return Err("some privileges couldn't be removed".into());
        }
    }
    Ok(())
}

/// Names of the privileges this token still holds, and whether each is on.
pub fn privileges() -> Vec<(String, bool)> {
    use windows::Win32::Security::LookupPrivilegeNameW;
    let Some(token) = Token::own(TOKEN_QUERY) else { return Vec::new() };
    let Some(buf) = token.info(TokenPrivileges) else { return Vec::new() };
    unsafe {
        let privs = &*buf.as_ptr().cast::<TOKEN_PRIVILEGES>();
        std::slice::from_raw_parts(privs.Privileges.as_ptr(), privs.PrivilegeCount as usize)
            .iter()
            .filter_map(|e| {
                let mut name = [0u16; 128];
                let mut n = name.len() as u32;
                LookupPrivilegeNameW(None, &e.Luid, Some(PWSTR(name.as_mut_ptr())), &mut n).ok()?;
                Some((String::from_utf16_lossy(&name[..n as usize]), e.Attributes.0 & SE_PRIVILEGE_ENABLED.0 != 0))
            })
            .collect()
    }
}

fn set_debug(enable: bool) -> bool {
    let Some(token) = Token::own(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY) else { return false };
    let Some(luid) = lookup(SE_DEBUG_NAME) else { return false };
    let tp = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: if enable { SE_PRIVILEGE_ENABLED } else { TOKEN_PRIVILEGES_ATTRIBUTES(0) },
        }],
    };
    unsafe { AdjustTokenPrivileges(token.0, false, Some(&tp), 0, None, None).is_ok() && GetLastError() != ERROR_NOT_ALL_ASSIGNED }
}

/// Run `f` with SeDebugPrivilege switched on, then switch it off again.
/// `None` if this process doesn't hold the privilege. If it can't be switched
/// off again the process exits rather than carry on with it on.
pub fn with_debug<T>(f: impl FnOnce() -> T) -> Option<T> {
    if !set_debug(true) {
        return None;
    }
    let result = f();
    if !set_debug(false) {
        std::process::exit(affinity_helper::Exit::Privileges as i32);
    }
    Some(result)
}

/// Integrity level RID of a process's token: 0x2000 medium, 0x3000 high,
/// 0x4000 system. Needs a handle with PROCESS_QUERY_LIMITED_INFORMATION.
pub fn integrity_rid(process: HANDLE) -> Option<u32> {
    let token = Token::of_process(process, TOKEN_QUERY)?;
    let buf = token.info(TokenIntegrityLevel)?;
    unsafe {
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        (count > 0).then(|| *GetSidSubAuthority(sid, u32::from(count) - 1))
    }
}

const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";
const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

fn trusted(sid: &str) -> bool {
    [SYSTEM, ADMINISTRATORS, TRUSTED_INSTALLER].contains(&sid)
}

/// Rights that let someone change, replace, rename or re-permission a file
/// or folder (or add files to a folder).
const WRITE_RIGHTS: u32 = 0x2 // FILE_WRITE_DATA / FILE_ADD_FILE
    | 0x4 // FILE_APPEND_DATA / FILE_ADD_SUBDIRECTORY
    | 0x10 // FILE_WRITE_EA
    | 0x40 // FILE_DELETE_CHILD
    | 0x100 // FILE_WRITE_ATTRIBUTES
    | 0x1_0000 // DELETE
    | 0x4_0000 // WRITE_DAC
    | 0x8_0000 // WRITE_OWNER
    | 0x200_0000 // MAXIMUM_ALLOWED
    | 0x1000_0000 // GENERIC_ALL
    | 0x4000_0000; // GENERIC_WRITE

const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const INHERIT_ONLY_ACE: u8 = 0x08;

/// Fails unless the owner is SYSTEM, Administrators or TrustedInstaller and
/// nobody else is granted a right that could change or replace `path`.
pub fn check_admin_only(path: &Path) -> Result<(), String> {
    let shown = path.display();
    let mut owner = PSID::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        let rc = GetNamedSecurityInfoW(
            &HSTRING::from(path.as_os_str()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            &mut sd,
        );
        if rc != ERROR_SUCCESS {
            return Err(format!("couldn't read the permissions of {shown}: {}", rc.to_hresult().message()));
        }
        let result = (|| {
            let owner = sid_string(owner).unwrap_or_default();
            if !trusted(&owner) {
                return Err(format!("{shown} is owned by {owner}, not by administrators"));
            }
            if dacl.is_null() {
                return Err(format!("{shown} has no permissions set, so anyone can change it"));
            }
            for i in 0..u32::from((*dacl).AceCount) {
                let mut ace = std::ptr::null_mut();
                GetAce(dacl, i, &mut ace).map_err(|e| e.message())?;
                let header = *ace.cast::<ACE_HEADER>();
                if header.AceFlags & INHERIT_ONLY_ACE != 0 {
                    continue; // applies to files created inside, not to this one
                }
                match header.AceType {
                    ACCESS_ALLOWED_ACE_TYPE => {
                        let allowed = &*ace.cast::<ACCESS_ALLOWED_ACE>();
                        let sid = sid_string(PSID((&raw const allowed.SidStart).cast_mut().cast())).unwrap_or_default();
                        if allowed.Mask & WRITE_RIGHTS != 0 && !trusted(&sid) {
                            return Err(format!("{sid} can change {shown}"));
                        }
                    }
                    // Deny entries only take rights away.
                    1 | 6 | 10 | 12 => {}
                    // Object and callback allow entries: unusual on files, so
                    // refuse rather than guess what they grant.
                    5 | 9 | 11 => return Err(format!("{shown} has an unusual permission entry")),
                    _ => {}
                }
            }
            Ok(())
        })();
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_folder_is_admin_only() {
        let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        check_admin_only(&Path::new(&windir).join("System32").join("kernel32.dll")).unwrap();
    }

    /// A folder (and a file in it) that the built-in Users group may modify
    /// must be rejected. The folder is made here rather than relying on the
    /// build folder being user-writable: CI runs the tests elevated, where
    /// the checkout can be admin-only, and the check rightly accepts it.
    #[test]
    fn folders_users_can_change_are_not_admin_only() {
        let dir = std::env::temp_dir().join(format!("affinity-acl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // S-1-5-32-545 is BUILTIN\Users; (OI)(CI) passes it on to files created inside.
        let granted = std::process::Command::new(
            Path::new(&std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
                .join("System32")
                .join("icacls.exe"),
        )
        .arg(&dir)
        .args(["/grant", "*S-1-5-32-545:(OI)(CI)M"])
        .output()
        .unwrap();
        assert!(granted.status.success(), "icacls: {}", String::from_utf8_lossy(&granted.stdout));
        let file = dir.join("helper.exe");
        std::fs::write(&file, b"test").unwrap();

        let dir_result = check_admin_only(&dir);
        let file_result = check_admin_only(&file);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(dir_result.is_err(), "folder accepted");
        assert!(file_result.is_err(), "file accepted");
    }

    /// Runs on the test process's own token; no other test needs a privilege.
    #[test]
    fn keeps_only_the_listed_privileges_switched_off() {
        use windows::Win32::Security::SE_CHANGE_NOTIFY_NAME;
        keep_only_privileges(&[SE_DEBUG_NAME, SE_CHANGE_NOTIFY_NAME]).unwrap();
        let left = privileges();
        assert!(left.iter().all(|(n, on)| !on && (n == "SeDebugPrivilege" || n == "SeChangeNotifyPrivilege")), "{left:?}");
        assert!(left.iter().any(|(n, _)| n == "SeChangeNotifyPrivilege"));
        // A standard token has no SeDebugPrivilege to switch on.
        if !is_elevated() {
            assert!(with_debug(|| ()).is_none());
        }
    }

    #[test]
    fn reads_own_integrity_level() {
        let rid = integrity_rid(unsafe { GetCurrentProcess() }).unwrap();
        assert!(rid >= 0x2000, "rid {rid:#x}");
    }

    /// The elevation query itself must succeed: a failure used to be read
    /// as "not elevated", which made every elevated command refuse to run.
    /// Its answer must also match the token's integrity level, an
    /// independent signal (high or above only when elevated).
    #[test]
    fn elevation_check_works_and_matches_integrity_level() {
        let elevated = affinity_helper::elevation().expect("TokenElevation query failed");
        let rid = integrity_rid(unsafe { GetCurrentProcess() }).unwrap();
        assert_eq!(elevated, rid >= 0x3000, "elevated {elevated}, integrity {rid:#x}");
        assert_eq!(is_elevated(), elevated);
    }
}
