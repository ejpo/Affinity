//! The helper's own question before it changes a system rule.
//!
//! The UAC prompt says that the helper wants to run, but shows what for only
//! in its details, so another program could put up a prompt of its own just
//! when one is expected. This window is part of the elevated helper: other
//! programs can't click in it or type into it (Windows blocks input from
//! lower integrity levels), and it says in plain words what will change.
//! `set-rules` allows one change at a time, so nothing can hide in a list.

use affinity_helper::{SystemRule, core_list, same_path};

/// What would change between two sets of rules, one description each.
pub fn changes(old: &[SystemRule], new: &[SystemRule]) -> Vec<String> {
    let find = |rules: &[SystemRule], path: &str| rules.iter().find(|r| same_path(&r.path, path)).cloned();
    let mut out = Vec::new();
    for rule in new {
        match find(old, &rule.path) {
            None => out.push(describe("Add a rule for", rule, None)),
            Some(was) if (was.affinity, was.priority) != (rule.affinity, rule.priority) => {
                out.push(describe("Change the rule for", rule, Some(&was)));
            }
            Some(was) if was.enabled != rule.enabled => {
                out.push(describe(if rule.enabled { "Enable the rule for" } else { "Disable the rule for" }, rule, None));
            }
            Some(_) => {}
        }
    }
    for rule in old {
        if find(new, &rule.path).is_none() {
            out.push(describe("Remove the rule for", rule, None));
        }
    }
    out
}

/// The program's name comes first, on a line of its own, so a long or
/// lookalike folder can't push it out of sight.
fn describe(what: &str, rule: &SystemRule, was: Option<&SystemRule>) -> String {
    let cores = |r: &SystemRule| r.affinity.map_or("not changed".to_string(), core_list);
    let priority = |r: &SystemRule| r.priority.map_or("not changed", |p| p.as_str()).to_string();
    let state = |r: &SystemRule| if r.enabled { "on" } else { "disabled" }.to_string();
    let line = |name: &str, value: &dyn Fn(&SystemRule) -> String| match was.map(value) {
        Some(before) if before != value(rule) => format!("{name}: {} (was {before})\n", value(rule)),
        _ => format!("{name}: {}\n", value(rule)),
    };
    let mut text = format!("{what} {}\n\n", rule.exe_name());
    text += &line("CPU cores", &cores);
    text += &line("Priority", &priority);
    if was.is_some_and(|w| w.enabled != rule.enabled) || (was.is_none() && !rule.enabled && what.starts_with("Add")) {
        text += &line("Rule", &state);
    }
    text += &format!("Program: {}", rule.path);
    if !rule.path.is_ascii() {
        text += "\n\nCareful: this path has letters that aren't plain English ones. Some look the same as others.";
    }
    text
}

/// Ask, and wait for the answer. Only Yes is a yes: No is the default, and
/// if the window can't be shown nothing changes.
pub fn ask(change: &str) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
    };
    use windows::core::{HSTRING, PCWSTR, s, w};
    type MessageBoxW = unsafe extern "system" fn(HWND, PCWSTR, PCWSTR, u32) -> i32;

    let text = HSTRING::from(format!(
        "{change}\n\nAllow this? Choose Yes only if you just did this in Affinity: the helper applies system rules \
         with full rights, to services and programs run as administrator."
    ));
    // Loaded only here: the service has no windows and doesn't need it.
    unsafe {
        let Ok(user32) = LoadLibraryExW(w!("user32.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return false };
        let Some(show) = GetProcAddress(user32, s!("MessageBoxW")) else { return false };
        let show: MessageBoxW = std::mem::transmute(show);
        let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND;
        show(HWND::default(), PCWSTR(text.as_ptr()), w!("Affinity system helper"), style.0) == IDYES.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(lines: &[&str]) -> Vec<SystemRule> {
        lines.iter().map(|l| SystemRule::parse(l).unwrap()).collect()
    }

    #[test]
    fn describes_each_change_in_plain_words() {
        let audio = r"C:\Windows\System32\audiodg.exe|0x4000|Normal";
        let one = |old: &[&str], new: &[&str]| {
            let c = changes(&rules(old), &rules(new));
            assert_eq!(c.len(), 1, "{c:?}");
            c[0].clone()
        };
        assert_eq!(
            one(&[], &[audio]),
            "Add a rule for audiodg.exe\n\nCPU cores: 14\nPriority: Normal\nProgram: C:\\Windows\\System32\\audiodg.exe"
        );
        assert!(one(&[audio], &[]).starts_with("Remove the rule for audiodg.exe\n"));
        assert!(one(&[audio], &[&format!("{audio}|off")]).starts_with("Disable the rule for audiodg.exe\n"));
        assert!(one(&[&format!("{audio}|off")], &[audio]).starts_with("Enable the rule for audiodg.exe\n"));

        let changed = one(&[audio], &[r"c:\windows\system32\AUDIODG.exe|0xc000|-|off"]);
        assert!(changed.starts_with("Change the rule for"), "{changed}");
        assert!(changed.contains("CPU cores: 14, 15 (was 14)"), "{changed}");
        assert!(changed.contains("Priority: not changed (was Normal)"), "{changed}");
        assert!(changed.contains("Rule: disabled (was on)"), "{changed}");
    }

    #[test]
    fn finds_nothing_and_every_change() {
        let (a, b) = (r"C:\a.exe|0x1|-", r"C:\b.exe|0x1|-");
        assert!(changes(&rules(&[a, b]), &rules(&[b, a])).is_empty());
        // A second change riding along is seen.
        assert_eq!(changes(&rules(&[a]), &rules(&[r"C:\a.exe|0x1|-|off", b])).len(), 2);
        assert_eq!(changes(&rules(&[a]), &rules(&[b])).len(), 2);
    }

    #[test]
    fn points_out_letters_that_can_imitate_others() {
        // The first "a" is Cyrillic.
        let c = changes(&[], &rules(&["C:\\\u{430}udiodg.exe|0x1|-"]));
        assert!(c[0].contains("Careful"), "{c:?}");
    }
}
