//! Thin wrapper over the Win32 process APIs: enumerate processes, read and
//! change their CPU affinity mask and priority class.

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess,
    GetPriorityClass, GetProcessAffinityMask, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS,
    NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_CREATION_FLAGS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, QueryFullProcessImageNameW,
    REALTIME_PRIORITY_CLASS, SetPriorityClass, SetProcessAffinityMask,
};
use windows::core::PWSTR;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Priority {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    Realtime,
}

impl Priority {
    pub const ALL: [Priority; 6] = [
        Priority::Idle,
        Priority::BelowNormal,
        Priority::Normal,
        Priority::AboveNormal,
        Priority::High,
        Priority::Realtime,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Priority::Idle => "Idle",
            Priority::BelowNormal => "Below normal",
            Priority::Normal => "Normal",
            Priority::AboveNormal => "Above normal",
            Priority::High => "High",
            Priority::Realtime => "Realtime",
        }
    }

    fn class(self) -> PROCESS_CREATION_FLAGS {
        match self {
            Priority::Idle => IDLE_PRIORITY_CLASS,
            Priority::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
            Priority::Normal => NORMAL_PRIORITY_CLASS,
            Priority::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
            Priority::High => HIGH_PRIORITY_CLASS,
            Priority::Realtime => REALTIME_PRIORITY_CLASS,
        }
    }

    fn from_class(raw: u32) -> Option<Self> {
        Priority::ALL.into_iter().find(|p| p.class().0 == raw)
    }
}

#[derive(Clone, Debug)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    /// `None` when the process can't be opened (protected / other user).
    pub priority: Option<Priority>,
    pub affinity: Option<usize>,
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> windows::core::Result<OwnedHandle> {
    unsafe { OpenProcess(access, false, pid).map(OwnedHandle) }
}

fn query(handle: HANDLE) -> (Option<Priority>, Option<usize>) {
    unsafe {
        let priority = Priority::from_class(GetPriorityClass(handle));
        let mut proc_mask = 0usize;
        let mut sys_mask = 0usize;
        let affinity = GetProcessAffinityMask(handle, &mut proc_mask, &mut sys_mask)
            .ok()
            .map(|_| proc_mask);
        (priority, affinity)
    }
}

/// Mask of every logical processor this machine exposes to us (max 64).
pub fn system_mask() -> usize {
    let mut proc_mask = 0usize;
    let mut sys_mask = 0usize;
    unsafe {
        let _ = GetProcessAffinityMask(GetCurrentProcess(), &mut proc_mask, &mut sys_mask);
    }
    if sys_mask == 0 { 1 } else { sys_mask }
}

pub fn list_processes() -> Vec<ProcInfo> {
    let mut out = Vec::with_capacity(256);
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let snapshot = OwnedHandle(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snapshot.0, &mut entry).is_ok();
        while ok {
            let pid = entry.th32ProcessID;
            if pid != 0 {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                let (priority, affinity) = match open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
                    Ok(h) => query(h.0),
                    Err(_) => (None, None),
                };
                out.push(ProcInfo { pid, name, priority, affinity });
            }
            ok = Process32NextW(snapshot.0, &mut entry).is_ok();
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.pid.cmp(&b.pid))
    });
    out
}

#[derive(Clone, Debug)]
pub struct ApplyError {
    pub message: String,
    /// Windows refused access: usually fixed by running as administrator.
    pub access_denied: bool,
}

impl ApplyError {
    fn new(prefix: &str, e: windows::core::Error) -> Self {
        Self {
            message: format!("{prefix}{}", e.message().trim()),
            access_denied: e.code() == E_ACCESSDENIED,
        }
    }
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Apply an affinity mask and/or priority class to a process.
pub fn apply(pid: u32, affinity: Option<usize>, priority: Option<Priority>) -> Result<(), ApplyError> {
    if affinity == Some(0) {
        return Err(ApplyError { message: "Select at least one core".into(), access_denied: false });
    }
    let handle = open(pid, PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION)
        .map_err(|e| ApplyError::new("", e))?;
    unsafe {
        if let Some(mask) = affinity {
            SetProcessAffinityMask(handle.0, mask).map_err(|e| ApplyError::new("Affinity: ", e))?;
        }
        if let Some(p) = priority {
            SetPriorityClass(handle.0, p.class()).map_err(|e| ApplyError::new("Priority: ", e))?;
        }
    }
    Ok(())
}

/// Full path of a process's exe, if Windows will say (needs only query access).
pub fn image_path(pid: u32) -> Option<String> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Whether this process may change that process's affinity and priority.
pub fn can_change(pid: u32) -> bool {
    open(pid, PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION).is_ok()
}

/// Compact human form of a mask, e.g. "0-3, 8, 10-11".
pub fn format_mask(mask: usize, system: usize) -> String {
    if mask == system {
        return "All".into();
    }
    let mut parts = Vec::new();
    let mut i = 0;
    while i < usize::BITS as usize {
        if mask & (1 << i) != 0 {
            let start = i;
            while i + 1 < usize::BITS as usize && mask & (1 << (i + 1)) != 0 {
                i += 1;
            }
            parts.push(if start == i { format!("{start}") } else { format!("{start}-{i}") });
        }
        i += 1;
    }
    if parts.is_empty() { "None".into() } else { parts.join(", ") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_masks() {
        assert_eq!(format_mask(0b1111, 0b1111), "All");
        assert_eq!(format_mask(0b1011_0111, 0xffff), "0-2, 4-5, 7");
        assert_eq!(format_mask(0, 0xff), "None");
    }

    #[test]
    fn sets_affinity_and_priority_on_self() {
        let pid = std::process::id();
        let sys = system_mask();
        let me = || list_processes().into_iter().find(|p| p.pid == pid).unwrap();
        assert_eq!(me().affinity, Some(sys));

        apply(pid, Some(0b1), Some(Priority::BelowNormal)).unwrap();
        let p = me();
        assert_eq!(p.affinity, Some(0b1));
        assert_eq!(p.priority, Some(Priority::BelowNormal));

        apply(pid, Some(sys), Some(Priority::Normal)).unwrap();
        assert_eq!(me().affinity, Some(sys));
        assert!(apply(pid, Some(0), None).is_err());
        assert!(can_change(pid));
        assert!(image_path(pid).is_some_and(|p| p.to_lowercase().ends_with(".exe")));
    }
}
