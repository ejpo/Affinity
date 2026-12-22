//! What the helper's service does (`svc.rs` starts it). Every couple of seconds
//! it applies the system rules to newly started matching processes, puts
//! back any that something else has changed since (up to a limit), and
//! records what happened, for the app to show.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, FILETIME, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Security::{SE_CHANGE_NOTIFY_NAME, SE_DEBUG_NAME};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetPriorityClass, GetProcessAffinityMask,
    GetProcessTimes, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
    PROCESS_ACCESS_RIGHTS, PROCESS_CREATION_FLAGS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, QueryFullProcessImageNameW, REALTIME_PRIORITY_CLASS, SetPriorityClass,
    SetProcessAffinityMask, WaitForSingleObject,
};
use windows::core::PWSTR;

use affinity_helper::{
    Exit, HEARTBEAT_SECS, Mode, PASS_SECS, Priority, RuleStatus, State, SystemRule, WITH_APP_GRACE_SECS, core_list, drift, log,
    restore_value,
    drift::DriftLog, presence, reg, same_path,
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
            Some(Ok(h)) => {
                log::limited("opened", &format!("pid {pid}: access denied, opened with SeDebugPrivilege on for that call"));
                Ok(h)
            }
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


/// A process's affinity mask and priority class before a rule changed them.
type Before = (Option<u64>, Option<u32>);

/// Puts back what a removed or disabled rule changed: each setting the rule
/// set goes back to what the process had before, or to Windows' default if
/// it already had the rule's value then (`restore_value`). Same access as
/// applying a rule. A Realtime original goes back as Normal: the helper
/// never sets Realtime.
fn restore(pid: u32, created: u64, path: &str, rule: &SystemRule, before: Before, system_mask: u64) {
    let Ok(query) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return };
    if creation_time(query.0) != created {
        return; // exited, and the PID was reused
    }
    let normal = NORMAL_PRIORITY_CLASS.0;
    let mask = restore_value(rule.affinity.map(|m| m & system_mask), before.0, system_mask);
    let class_now = restore_value(
        rule.priority.map(|p| class(p).0),
        before.1.filter(|c| *c != REALTIME_PRIORITY_CLASS.0),
        normal,
    );
    if mask.is_none() && class_now.is_none() {
        return;
    }
    let h = match open_for_change(pid) {
        Ok(h) => h,
        Err(e) => {
            log::write(&format!("pid {pid} {path}: rule removed or disabled; couldn't put it back: {e}"));
            return;
        }
    };
    let mut done = Vec::new();
    unsafe {
        if let Some(m) = mask {
            match SetProcessAffinityMask(h.0, m as usize) {
                Ok(()) => done.push(format!("cores {}", core_list(m))),
                Err(e) => done.push(format!("cores FAILED: {}", e.message().trim())),
            }
        }
        if let Some(c) = class_now {
            match SetPriorityClass(h.0, PROCESS_CREATION_FLAGS(c)) {
                Ok(()) => done.push(format!("priority {}", priority_name(c))),
                Err(e) => done.push(format!("priority FAILED: {}", e.message().trim())),
            }
        }
    }
    log::write(&format!("pid {pid} {path}: rule removed or disabled; put back {}", done.join(", ")));
}

/// A process's affinity mask and priority class, where readable.
/// Query-limited access is enough for both.
fn current(h: HANDLE) -> Before {
    let (mut proc_mask, mut sys_mask) = (0usize, 0usize);
    unsafe {
        let mask = GetProcessAffinityMask(h, &mut proc_mask, &mut sys_mask).ok().map(|_| proc_mask as u64);
        let class = GetPriorityClass(h);
        (mask, (class != 0).then_some(class))
    }
}

fn priority_name(class_now: u32) -> String {
    match Priority::ALL.into_iter().find(|p| class(*p).0 == class_now) {
        Some(p) => p.as_str().to_string(),
        None if class_now == REALTIME_PRIORITY_CLASS.0 => "Realtime".to_string(),
        None => format!("{class_now:#x}"),
    }
}

/// How a process differs from its rule, or `None` if it matches. Values
/// that couldn't be read count as matching: the helper only corrects what
/// it can see.
fn drift(rule: &SystemRule, system_mask: u64, mask: Option<u64>, class_now: Option<u32>) -> Option<String> {
    let mut parts = Vec::new();
    if let (Some(want), Some(now)) = (rule.affinity.map(|m| m & system_mask), mask) {
        if want != now {
            parts.push(format!("cores {} instead of {}", core_list(now), core_list(want)));
        }
    }
    if let (Some(p), Some(now)) = (rule.priority, class_now) {
        if class(p).0 != now {
            parts.push(format!("priority {} instead of {}", priority_name(now), p.as_str()));
        }
    }
    (!parts.is_empty()).then(|| parts.join(", "))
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

/// A kind of log line for `log::limited`: one per rule.
fn kind(what: &str, rule: &str) -> String {
    format!("{what} {}", rule.to_lowercase())
}

/// Runs until `stop` is set, the helper is turned off or, by default,
/// Affinity closes.
pub fn run(stop: HANDLE) -> Exit {
    // First, before reading anything: keep only SeDebugPrivilege (off until
    // needed) and SeChangeNotifyPrivilege. Windows already gives the
    // service no others (`service.rs`), but switches these on. Refuse to
    // run if that fails.
    if let Err(e) = sec::keep_only_privileges(&[SE_DEBUG_NAME, SE_CHANGE_NOTIFY_NAME]) {
        log::write(&format!("couldn't reduce privileges: {e}"));
        return Exit::Privileges;
    }
    let kept: Vec<String> =
        sec::privileges().into_iter().map(|(n, on)| format!("{n}{}", if on { " (on)" } else { "" })).collect();
    log::write(&format!("privileges kept: {}", if kept.is_empty() { "none".into() } else { kept.join(", ") }));
    let failed = sec::lock_down();
    // Older versions of Windows lack some of these, so carry on without.
    log::write(&if failed.is_empty() {
        "locked down: no starting programs, generated code or others' DLLs".to_string()
    } else {
        format!("locked down, except: {}", failed.join(", "))
    });
    // Checked when it was installed too, but anything could have changed
    // since. Rules others could change aren't administrators' rules.
    if let Err(exit) = crate::installed_exe() {
        return exit;
    }
    if let Err(e) = sec::check_key_admin_only(reg::KEY) {
        return crate::fail(Exit::UnsafeLocation, "unsafe settings", e);
    }
    // The restriction itself must be in force, not just asked for.
    if reg::can_change_settings() {
        return crate::fail(Exit::Privileges, "refused", "Windows isn't limiting what the service can write to");
    }
    log::write("write-restricted: can't change its own settings");
    log::write(&format!("mode: {}", Mode::current().as_str()));
    let system_mask = system_mask();
    let mut last_rules: Option<Vec<String>> = None;
    let mut last_status: Vec<String> = Vec::new();
    let mut last_beat = 0u64;
    let mut write_failed = false;
    // Keyed by (pid, creation time) so a reused PID counts as a new process.
    let mut outcomes: HashMap<(u32, u64), (String, Outcome)> = HashMap::new();
    // When each process last drifted from its rule, for the give-up limit.
    let mut drifts: HashMap<(u32, u64), DriftLog> = HashMap::new();
    // What each process had before its rule first changed it, to put back
    // when the rule is removed or disabled. Kept across rule edits.
    let mut originals: HashMap<(u32, u64), Before> = HashMap::new();
    // When Affinity was last seen gone, for the with-app grace period.
    let mut absent_since: Option<Instant> = None;

    loop {
        // Turned off from Affinity: the key is gone.
        if reg::read_string(reg::VALUE_EXE).is_none() {
            log::write("settings removed (helper turned off); stopping");
            return Exit::Ok;
        }
        // Only while Affinity runs (the default): stop once none has been
        // running for a few seconds. Affinity starts the service again when
        // it opens. Processes keep the cores the helper set.
        if Mode::current() == Mode::WithApp && !presence::app_running() {
            let since = *absent_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_secs(WITH_APP_GRACE_SECS) {
                log::write("Affinity isn't running, and the helper is set to run only while it does; stopping");
                // So Affinity shows it as stopped straight away, not after
                // the heartbeat goes stale.
                let _ = reg::write_qword(reg::VALUE_HEARTBEAT, 0);
                return Exit::Ok;
            }
        } else {
            absent_since = None;
        }
        let lines = reg::read_multi(reg::VALUE_RULES).unwrap_or_default();
        if last_rules.as_ref() != Some(&lines) {
            // Rules changed: apply everything again.
            log::write(&format!("{} rules: {}", lines.len(), if lines.is_empty() { "-".into() } else { lines.join(", ") }));
            for l in &lines {
                if let Err(e) = SystemRule::parse(l) {
                    log::write(&format!("ignoring rule {l}: {e}"));
                }
            }
            // Put back processes whose rule was removed or disabled.
            let enabled = |lines: &[String]| -> Vec<SystemRule> {
                lines.iter().filter_map(|l| SystemRule::parse(l).ok()).filter(|r| r.enabled).collect()
            };
            let (old, new) = (enabled(last_rules.as_deref().unwrap_or_default()), enabled(&lines));
            for (&(pid, created), (path, outcome)) in &outcomes {
                if !matches!(outcome, Outcome::Applied) || new.iter().any(|r| same_path(&r.path, path)) {
                    continue;
                }
                if let Some(rule) = old.iter().find(|r| same_path(&r.path, path)) {
                    let before = originals.remove(&(pid, created)).unwrap_or_default();
                    restore(pid, created, path, rule, before, system_mask);
                }
            }
            outcomes.clear();
            drifts.clear();
            last_rules = Some(lines.clone());
        }
        let rules: Vec<SystemRule> =
            lines.iter().filter_map(|l| SystemRule::parse(l).ok()).filter(|r| r.enabled).collect();

        let mut live = HashSet::new();
        for (pid, name) in processes() {
            if !rules.iter().any(|r| r.exe_name().eq_ignore_ascii_case(&name)) {
                continue;
            }
            let Ok(query) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { continue };
            let key = (pid, creation_time(query.0));
            live.insert(key);
            if let Some((path, outcome)) = outcomes.get_mut(&key) {
                // Already handled. If it was applied, check nothing has
                // changed it since (another tool, Task Manager) and put it
                // back if something has.
                if !matches!(outcome, Outcome::Applied) {
                    continue;
                }
                let Some(rule) = rules.iter().find(|r| same_path(&r.path, path)) else { continue };
                let (mask, class_now) = current(query.0);
                let Some(how) = drift(rule, system_mask, mask, class_now) else { continue };
                if drifts.entry(key).or_default().too_many(Instant::now()) {
                    let why = drift::gave_up(&how);
                    log::limited(&kind("gave up", path), &format!("pid {pid} {path}: FAILED: {why}"));
                    *outcome = Outcome::Failed(why);
                } else {
                    *outcome = apply(pid, &query, rule, system_mask);
                    match outcome {
                        Outcome::Applied => {
                            log::limited(&kind("drift", path), &format!("pid {pid} {path}: changed to {how}; re-applied"))
                        }
                        Outcome::Failed(why) | Outcome::Skipped(why) => log::limited(
                            &kind("drift failed", path),
                            &format!("pid {pid} {path}: changed to {how}; re-applying FAILED: {why}"),
                        ),
                        Outcome::NotOurs => {}
                    }
                }
                continue;
            }
            let path = image_path(query.0).unwrap_or_default();
            let outcome = match rules.iter().find(|r| same_path(&r.path, &path)) {
                Some(rule) => {
                    // Only the first time: after a rule edit the process
                    // already has the old rule's settings.
                    originals.entry(key).or_insert_with(|| current(query.0));
                    apply(pid, &query, rule, system_mask)
                }
                None => Outcome::NotOurs,
            };
            // First time this process is seen. Any program can start more
            // of them, so each kind is limited. One that isn't ours goes by
            // its name, which is a rule's: its path could be anything.
            match &outcome {
                Outcome::NotOurs => log::limited(
                    &kind("not ours", &name),
                    &format!("pid {pid} {path}: same name, different path; left alone"),
                ),
                Outcome::Applied => log::limited(&kind("applied", &path), &format!("pid {pid} {path}: applied")),
                Outcome::Skipped(why) => {
                    log::limited(&kind("skipped", &path), &format!("pid {pid} {path}: skipped: {why}"))
                }
                Outcome::Failed(why) => {
                    log::limited(&kind("failed", &path), &format!("pid {pid} {path}: FAILED: {why}"))
                }
            }
            outcomes.insert(key, (path, outcome));
        }
        outcomes.retain(|key, _| live.contains(key));
        drifts.retain(|key, _| live.contains(key));
        originals.retain(|key, _| live.contains(key));

        let status = summarise(&rules, &outcomes);
        if status != last_status {
            match reg::write_multi(reg::VALUE_STATUS, &status) {
                Ok(()) => last_status = status,
                Err(e) if !write_failed => {
                    write_failed = true;
                    log::write(&format!("couldn't write status: {e}"));
                }
                Err(_) => {}
            }
        }
        let now = reg::now_filetime();
        if now.saturating_sub(last_beat) >= HEARTBEAT_SECS * 10_000_000 {
            match reg::write_qword(reg::VALUE_HEARTBEAT, now) {
                Ok(()) => last_beat = now,
                Err(e) if !write_failed => {
                    write_failed = true;
                    log::write(&format!("couldn't write heartbeat: {e}"));
                }
                Err(_) => {}
            }
        }
        // Between passes: wait, unless Windows asks the service to stop.
        if unsafe { WaitForSingleObject(stop, PASS_SECS as u32 * 1000) } == WAIT_OBJECT_0 {
            log::write("asked to stop");
            let _ = reg::write_qword(reg::VALUE_HEARTBEAT, 0);
            return Exit::Ok;
        }
    }
}

/// For the test of `sec::lock_down`: the calls each pass makes still work.
#[cfg(test)]
pub fn can_still_look_around() -> bool {
    let me = std::process::id();
    processes().iter().any(|(pid, _)| *pid == me)
        && open(me, PROCESS_QUERY_LIMITED_INFORMATION).is_ok_and(|h| image_path(h.0).is_some() && current(h.0).0.is_some())
        && affinity_helper::install_dir().is_some()
        && sec::check_key_admin_only(r"SYSTEM\CurrentControlSet\Control\Lsa").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_prefers_failures_then_applied() {
        let rule = SystemRule { path: r"C:\a.exe".into(), affinity: Some(1), priority: None, enabled: true };
        let other = SystemRule { path: r"C:\b.exe".into(), affinity: Some(1), priority: None, enabled: true };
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
        let rule = SystemRule { path: image_path(query.0).unwrap(), affinity: Some(1), priority: None, enabled: true };
        if sec::is_elevated() {
            return; // an elevated test run is high integrity
        }
        assert!(matches!(apply(pid, &query, &rule, system_mask()), Outcome::Skipped(_)));
    }

    #[test]
    fn detects_drift_in_cores_and_priority() {
        let rule = SystemRule { path: r"C:\a.exe".into(), affinity: Some(0x4000), priority: Some(Priority::High), enabled: true };
        let high = HIGH_PRIORITY_CLASS.0;
        let normal = NORMAL_PRIORITY_CLASS.0;
        assert_eq!(drift(&rule, 0xffff, Some(0x4000), Some(high)), None);
        assert_eq!(drift(&rule, 0xffff, Some(0xc000), Some(high)).unwrap(), "cores 14, 15 instead of 14");
        assert_eq!(
            drift(&rule, 0xffff, Some(0x8000), Some(normal)).unwrap(),
            "cores 15 instead of 14, priority Normal instead of High"
        );
        assert_eq!(
            drift(&rule, 0xffff, Some(0x4000), Some(REALTIME_PRIORITY_CLASS.0)).unwrap(),
            "priority Realtime instead of High"
        );
        // Unreadable values, and parts the rule doesn't set, are left alone.
        assert_eq!(drift(&rule, 0xffff, None, None), None);
        let cores_only = SystemRule { priority: None, ..rule.clone() };
        assert_eq!(drift(&cores_only, 0xffff, Some(0x4000), Some(normal)), None);
        // Cores the rule names that this PC doesn't have don't count.
        let wide = SystemRule { affinity: Some(0x1_0000_4000), ..cores_only };
        assert_eq!(drift(&wide, 0xffff, Some(0x4000), None), None);
    }


    #[test]
    fn reads_own_cores_and_priority() {
        let query = open(std::process::id(), PROCESS_QUERY_LIMITED_INFORMATION).unwrap();
        let (mask, class_now) = current(query.0);
        assert_eq!(mask, Some(system_mask() & mask.unwrap()));
        assert!(mask.unwrap() != 0);
        assert!(class_now.is_some());
    }
}
