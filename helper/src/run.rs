//! `affinity-helper run`: what the SYSTEM task runs. Every couple of seconds
//! it applies the system rules to newly started matching processes and
//! records what happened, for the app to show.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, FILETIME, HANDLE};
use windows::Win32::Security::{SE_CHANGE_NOTIFY_NAME, SE_DEBUG_NAME};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetProcessAffinityMask,
    GetProcessTimes, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
    PROCESS_ACCESS_RIGHTS, PROCESS_CREATION_FLAGS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, QueryFullProcessImageNameW, SetPriorityClass, SetProcessAffinityMask,
};
use windows::core::PWSTR;

use affinity_helper::{
    Exit, HEARTBEAT_SECS, PASS_SECS, Priority, RuleStatus, State, SystemRule, reg, same_path,
};

use crate::sec;

/// Integrity level at and above which the helper acts. Below it (standard
/// and low-integrity processes) Affinity's own, unprivileged rules apply,
/// and a program a standard user can start can't borrow the helper's rights.
const HIGH_INTEGRITY: u32 = 0x3000;

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> windows::core::Result<Handle> {
    unsafe { OpenProcess(access, false, pid).map(Handle) }
}

fn class(p: Priority) -> PROCESS_CREATION_FLAGS {
    match p {
        Priority::Idle => IDLE_PRIORITY_CLASS,
        Priority::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
        Priority::Normal => NORMAL_PRIORITY_CLASS,
        Priority::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
        Priority::High => HIGH_PRIORITY_CLASS,
    }
}

fn system_mask() -> u64 {
    let (mut proc_mask, mut sys_mask) = (0usize, 0usize);
    unsafe {
        let _ = GetProcessAffinityMask(GetCurrentProcess(), &mut proc_mask, &mut sys_mask);
    }
    sys_mask as u64
}

/// (pid, exe name) of every running process.
fn processes() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let snapshot = Handle(snapshot);
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snapshot.0, &mut entry).is_ok();
        while ok {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            out.push((entry.th32ProcessID, String::from_utf16_lossy(&entry.szExeFile[..len])));
            ok = Process32NextW(snapshot.0, &mut entry).is_ok();
        }
    }
    out
}

fn image_path(h: HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn creation_time(h: HANDLE) -> u64 {
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe {
        let _ = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
    }
    (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime)
}

#[derive(Clone, Debug)]
enum Outcome {
    /// Same exe name, different path: not this rule's program.
    NotOurs,
    Applied,
    Skipped(String),
    Failed(String),
}

/// Open for changing, normally first; only if Windows says no, again with
/// SeDebugPrivilege switched on for just that call. The handle only ever has
/// the rights to set affinity and priority, whichever way it was opened.
fn open_for_change(pid: u32) -> Result<Handle, String> {
    let access = PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION;
    match open(pid, access) {
        Ok(h) => Ok(h),
        Err(e) if e.code() == E_ACCESSDENIED => match sec::with_debug(|| open(pid, access)) {
            Some(Ok(h)) => Ok(h),
            Some(Err(e)) => Err(format!("{} (it may be a protected process)", e.message().trim())),
            None => Err("the helper doesn't hold SeDebugPrivilege".into()),
        },
        Err(e) => Err(e.message().trim().to_string()),
    }
}

fn apply(pid: u32, query: &Handle, rule: &SystemRule, system_mask: u64) -> Outcome {
    match sec::integrity_rid(query.0) {
        None => return Outcome::Skipped("couldn't tell how it was started, so it was left alone".into()),
        Some(rid) if rid < HIGH_INTEGRITY => {
            return Outcome::Skipped(
                "it runs as a standard program; Affinity's own saved rules handle those".into(),
            );
        }
        Some(_) => {}
    }
    let mask = rule.affinity.map(|m| m & system_mask);
    if mask == Some(0) {
        return Outcome::Failed("none of the rule's CPU cores exist on this PC".into());
    }
    let h = match open_for_change(pid) {
        Ok(h) => h,
        Err(e) => return Outcome::Failed(e),
    };
    unsafe {
        if let Some(mask) = mask {
            if let Err(e) = SetProcessAffinityMask(h.0, mask as usize) {
                return Outcome::Failed(format!("CPU cores: {}", e.message().trim()));
            }
        }
        if let Some(p) = rule.priority {
            if let Err(e) = SetPriorityClass(h.0, class(p)) {
                return Outcome::Failed(format!("priority: {}", e.message().trim()));
            }
        }
    }
    Outcome::Applied
}

/// One status line per rule, summarising its live processes.
fn summarise(rules: &[SystemRule], outcomes: &HashMap<(u32, u64), (String, Outcome)>) -> Vec<String> {
    rules
        .iter()
        .map(|rule| {
            let mine: Vec<&Outcome> = outcomes
                .values()
                .filter(|(path, o)| same_path(path, &rule.path) && !matches!(o, Outcome::NotOurs))
                .map(|(_, o)| o)
                .collect();
            let applied = mine.iter().filter(|o| matches!(o, Outcome::Applied)).count();
            let failed = mine.iter().find_map(|o| if let Outcome::Failed(e) = o { Some(e) } else { None });
            let skipped = mine.iter().find_map(|o| if let Outcome::Skipped(e) = o { Some(e) } else { None });
            let (state, detail) = match (failed, applied, skipped) {
                (Some(e), _, _) => (State::Failed, e.clone()),
                (None, n, _) if n > 0 => (State::Applied, n.to_string()),
                (None, _, Some(e)) => (State::Skipped, e.clone()),
                _ => (State::Waiting, String::new()),
            };
            RuleStatus { path: rule.path.clone(), state, detail }.to_line()
        })
        .collect()
}

pub fn run() -> Exit {
    // First, before reading anything: keep only SeDebugPrivilege (off until
    // needed) and SeChangeNotifyPrivilege. Refuse to run if that fails.
    if sec::keep_only_privileges(&[SE_DEBUG_NAME, SE_CHANGE_NOTIFY_NAME]).is_err() {
        return Exit::Privileges;
    }
    let system_mask = system_mask();
    let mut last_rules: Option<Vec<String>> = None;
    let mut last_status: Vec<String> = Vec::new();
    let mut last_beat = 0u64;
    // Keyed by (pid, creation time) so a reused PID counts as a new process.
    let mut outcomes: HashMap<(u32, u64), (String, Outcome)> = HashMap::new();

    loop {
        // Turned off from Affinity: the key is gone.
        if reg::read_string(reg::VALUE_EXE).is_none() {
            return Exit::Ok;
        }
        let lines = reg::read_multi(reg::VALUE_RULES).unwrap_or_default();
        if last_rules.as_ref() != Some(&lines) {
            // Rules changed: apply everything again.
            outcomes.clear();
            last_rules = Some(lines.clone());
        }
        let rules: Vec<SystemRule> = lines.iter().filter_map(|l| SystemRule::parse(l).ok()).collect();

        let mut live = HashSet::new();
        for (pid, name) in processes() {
            if !rules.iter().any(|r| r.exe_name().eq_ignore_ascii_case(&name)) {
                continue;
            }
            let Ok(query) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { continue };
            let key = (pid, creation_time(query.0));
            live.insert(key);
            if outcomes.contains_key(&key) {
                continue;
            }
            let path = image_path(query.0).unwrap_or_default();
            let outcome = match rules.iter().find(|r| same_path(&r.path, &path)) {
                Some(rule) => apply(pid, &query, rule, system_mask),
                None => Outcome::NotOurs,
            };
            outcomes.insert(key, (path, outcome));
        }
        outcomes.retain(|key, _| live.contains(key));

        let status = summarise(&rules, &outcomes);
        if status != last_status && reg::write_multi(reg::VALUE_STATUS, &status).is_ok() {
            last_status = status;
        }
        let now = reg::now_filetime();
        if now.saturating_sub(last_beat) >= HEARTBEAT_SECS * 10_000_000 && reg::write_qword(reg::VALUE_HEARTBEAT, now).is_ok() {
            last_beat = now;
        }
        std::thread::sleep(Duration::from_secs(PASS_SECS));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_prefers_failures_then_applied() {
        let rule = SystemRule { path: r"C:\a.exe".into(), affinity: Some(1), priority: None };
        let other = SystemRule { path: r"C:\b.exe".into(), affinity: Some(1), priority: None };
        let mut outcomes = HashMap::new();
        outcomes.insert((1, 1), (r"c:\A.EXE".to_string(), Outcome::Applied));
        outcomes.insert((2, 1), (r"C:\a.exe".to_string(), Outcome::Applied));
        outcomes.insert((3, 1), (r"D:\a.exe".to_string(), Outcome::NotOurs));
        let lines = summarise(&[rule.clone(), other.clone()], &outcomes);
        assert_eq!(lines, [r"C:\a.exe|applied|2", r"C:\b.exe|waiting|"]);

        outcomes.insert((4, 1), (r"C:\a.exe".to_string(), Outcome::Failed("denied".into())));
        assert_eq!(summarise(&[rule], &outcomes), [r"C:\a.exe|failed|denied"]);
    }

    /// The helper skips standard-integrity processes: this test process is one.
    #[test]
    fn skips_standard_processes() {
        let pid = std::process::id();
        let query = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).unwrap();
        let rule = SystemRule { path: image_path(query.0).unwrap(), affinity: Some(1), priority: None };
        if sec::is_elevated() {
            return; // an elevated test run is high integrity
        }
        assert!(matches!(apply(pid, &query, &rule, system_mask()), Outcome::Skipped(_)));
    }
}
