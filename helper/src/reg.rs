//! `HKLM\SOFTWARE\AffinityTool`: system rules and settings, written by the
//! helper's elevated commands. Its `State` subkey: what the helper reports
//! back. Anyone can read both. Only administrators can write the first; the
//! service can only write the second (see `service.rs`), so not even a
//! hijacked helper could change its own rules.

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_SET_VALUE, REG_MULTI_SZ, REG_OPTION_NON_VOLATILE, REG_QWORD, REG_SZ,
    REG_VALUE_TYPE, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_QWORD, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegOpenKeyExW, RegSetKeySecurity, RegSetValueExW,
};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::core::{HSTRING, PCWSTR};

use crate::service::{SERVICE_SID, with_descriptor};

pub const KEY: &str = r"SOFTWARE\AffinityTool";
/// What the helper writes: `VALUE_STATUS` and `VALUE_HEARTBEAT`.
pub const STATE_KEY: &str = r"SOFTWARE\AffinityTool\State";
/// REG_MULTI_SZ: one `SystemRule::to_line` per string.
pub const VALUE_RULES: &str = "Rules";
/// REG_MULTI_SZ: one `RuleStatus::to_line` per rule, written by the helper.
pub const VALUE_STATUS: &str = "Status";
/// REG_QWORD: FILETIME of the helper's last pass.
pub const VALUE_HEARTBEAT: &str = "Heartbeat";
/// REG_SZ: version of the installed helper.
pub const VALUE_VERSION: &str = "HelperVersion";
/// REG_SZ: `Mode::as_str`: run only while Affinity runs, or always.
pub const VALUE_MODE: &str = "Mode";
/// REG_SZ: full path of the installed helper exe.
pub const VALUE_EXE: &str = "HelperPath";

/// The key a value lives in.
fn key_of(name: &str) -> &'static str {
    if [VALUE_STATUS, VALUE_HEARTBEAT].contains(&name) { STATE_KEY } else { KEY }
}

/// An open key, closed on drop.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn check(rc: WIN32_ERROR) -> Result<(), String> {
    if rc == ERROR_SUCCESS { Ok(()) } else { Err(rc.to_hresult().message()) }
}

/// Raw bytes of a value, or `None` if it (or the key) doesn't exist.
fn read_raw(name: &str, flags: windows::Win32::System::Registry::REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let (key, value) = (HSTRING::from(key_of(name)), HSTRING::from(name));
    unsafe {
        let mut size = 0u32;
        if RegGetValueW(HKEY_LOCAL_MACHINE, &key, &value, flags, None, None, Some(&mut size)) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let rc = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &key,
            &value,
            flags,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        );
        (rc == ERROR_SUCCESS).then(|| {
            buf.truncate(size as usize);
            buf
        })
    }
}

fn utf16(bytes: &[u8]) -> Vec<u16> {
    bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

pub fn read_string(name: &str) -> Option<String> {
    let w = utf16(&read_raw(name, RRF_RT_REG_SZ)?);
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    let s = String::from_utf16_lossy(&w[..end]);
    (!s.is_empty()).then_some(s)
}

pub fn read_multi(name: &str) -> Option<Vec<String>> {
    let w = utf16(&read_raw(name, RRF_RT_REG_MULTI_SZ)?);
    Some(
        w.split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect(),
    )
}

pub fn read_qword(name: &str) -> Option<u64> {
    let b = read_raw(name, RRF_RT_REG_QWORD)?;
    Some(u64::from_le_bytes(b.get(..8)?.try_into().ok()?))
}

/// Asks for the right to set values and nothing more, which is all the
/// service has. The key must exist (`prepare`).
fn write_raw(name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> Result<(), String> {
    let mut key = HKEY::default();
    unsafe {
        check(RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(key_of(name)), None, KEY_SET_VALUE, &mut key))?;
        let key = Key(key);
        check(RegSetValueExW(key.0, &HSTRING::from(name), None, kind, Some(data)))
    }
}

/// Administrators and SYSTEM: everything. Everyone else, apps in containers
/// included: read. `KA` is full access, `KR` read.
fn settings_sddl() -> String {
    "D:P(A;CI;KA;;;BA)(A;CI;KA;;;SY)(A;CI;KR;;;BU)(A;CI;KR;;;AC)".into()
}

/// The same, plus reading and setting values (0x2001b) for the service.
fn state_sddl() -> String {
    format!("D:P(A;;KA;;;BA)(A;;KA;;;SY)(A;;KR;;;BU)(A;;KR;;;AC)(A;;0x2001b;;;{SERVICE_SID})")
}

/// Create both keys if needed and set their permissions, rather than rely
/// on what they inherit. Also clears the status older helpers kept next to
/// the rules. Needs administrator.
pub fn prepare() -> Result<(), String> {
    for (path, sddl) in [(KEY, settings_sddl()), (STATE_KEY, state_sddl())] {
        let mut key = HKEY::default();
        unsafe {
            check(RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                &HSTRING::from(path),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_ALL_ACCESS,
                None,
                &mut key,
                None,
            ))?;
            let key = Key(key);
            with_descriptor(&sddl, |sd| {
                check(RegSetKeySecurity(key.0, DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, sd))
            })?;
        }
    }
    for old in [VALUE_STATUS, VALUE_HEARTBEAT] {
        let _ = unsafe { RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(KEY), &HSTRING::from(old)) };
    }
    Ok(())
}

fn to_bytes(w: &[u16]) -> Vec<u8> {
    w.iter().flat_map(|c| c.to_le_bytes()).collect()
}

pub fn write_string(name: &str, value: &str) -> Result<(), String> {
    let w: Vec<u16> = value.encode_utf16().chain([0]).collect();
    write_raw(name, REG_SZ, &to_bytes(&w))
}

pub fn write_multi(name: &str, values: &[String]) -> Result<(), String> {
    let mut w: Vec<u16> = Vec::new();
    for v in values {
        w.extend(v.encode_utf16());
        w.push(0);
    }
    w.push(0);
    if values.is_empty() {
        w.push(0);
    }
    write_raw(name, REG_MULTI_SZ, &to_bytes(&w))
}

pub fn write_qword(name: &str, value: u64) -> Result<(), String> {
    write_raw(name, REG_QWORD, &value.to_le_bytes())
}

/// Whether this process could change its own rules. The service must not be
/// able to, even as SYSTEM (see `service.rs`).
pub fn can_change_settings() -> bool {
    let mut key = HKEY::default();
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(KEY), None, KEY_SET_VALUE, &mut key) };
    if rc == ERROR_SUCCESS {
        drop(Key(key));
    }
    rc == ERROR_SUCCESS
}

/// Remove the key and everything in it. Not having one counts as success.
pub fn delete_key() -> Result<(), String> {
    match unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(KEY)) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        rc => Err(rc.to_hresult().message()),
    }
}

/// Current time as a FILETIME (100 ns units since 1601).
pub fn now_filetime() -> u64 {
    let ft = unsafe { GetSystemTimeAsFileTime() };
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The service may write its status, never its rules or settings.
    #[test]
    fn only_the_state_key_grants_the_service_anything() {
        for sddl in [settings_sddl(), state_sddl()] {
            with_descriptor(&sddl, |_| Ok(())).unwrap();
            assert!(sddl.starts_with("D:P"), "inherits: {sddl}");
        }
        assert!(!settings_sddl().contains(SERVICE_SID));
        assert!(state_sddl().contains(&format!("(A;;0x2001b;;;{SERVICE_SID})")));
        for name in [VALUE_RULES, VALUE_MODE, VALUE_VERSION, VALUE_EXE] {
            assert_eq!(key_of(name), KEY);
        }
        assert_eq!(key_of(VALUE_STATUS), STATE_KEY);
        assert_eq!(key_of(VALUE_HEARTBEAT), STATE_KEY);
    }
}
