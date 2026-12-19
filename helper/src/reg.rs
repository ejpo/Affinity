//! `HKLM\SOFTWARE\AffinityTool`: system rules (written by the elevated
//! `set-rules` command) and the helper's status (written by the helper).
//! Anyone can read it; only administrators and SYSTEM can write it.

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, REG_MULTI_SZ, REG_QWORD, REG_SZ, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_QWORD, RRF_RT_REG_SZ,
    RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::core::HSTRING;

pub const KEY: &str = r"SOFTWARE\AffinityTool";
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

/// Raw bytes of a value, or `None` if it (or the key) doesn't exist.
fn read_raw(name: &str, flags: windows::Win32::System::Registry::REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let (key, value) = (HSTRING::from(KEY), HSTRING::from(name));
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

fn write_raw(name: &str, kind: u32, data: &[u8]) -> Result<(), String> {
    let rc = unsafe {
        RegSetKeyValueW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(KEY),
            &HSTRING::from(name),
            kind,
            Some(data.as_ptr().cast()),
            data.len() as u32,
        )
    };
    if rc == ERROR_SUCCESS { Ok(()) } else { Err(rc.to_hresult().message()) }
}

fn to_bytes(w: &[u16]) -> Vec<u8> {
    w.iter().flat_map(|c| c.to_le_bytes()).collect()
}

/// Creates the key if it doesn't exist. Needs administrator or SYSTEM.
pub fn write_string(name: &str, value: &str) -> Result<(), String> {
    let w: Vec<u16> = value.encode_utf16().chain([0]).collect();
    write_raw(name, REG_SZ.0, &to_bytes(&w))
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
    write_raw(name, REG_MULTI_SZ.0, &to_bytes(&w))
}

pub fn write_qword(name: &str, value: u64) -> Result<(), String> {
    write_raw(name, REG_QWORD.0, &value.to_le_bytes())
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
