//! Which saved rule applies to a process, what it should get, and whether
//! it has drifted from that. Pure functions, so they're tested without
//! touching real processes; `main.rs` does the applying.

use affinity_helper::same_path;

use crate::config::Rule;
use crate::proc::{Priority, format_mask};

/// What a rule wants a process to have. `None` parts are left alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub affinity: Option<usize>,
    pub priority: Option<Priority>,
}

impl Target {
    /// The rule's settings on this PC: cores it doesn't have are dropped,
    /// and a mask left with none means "don't change the cores".
    pub fn of(rule: &Rule, system_mask: usize) -> Self {
        Self {
            affinity: rule.affinity.map(|m| m as usize & system_mask).filter(|m| *m != 0),
            priority: rule.priority,
        }
    }
}

/// Identifies a process across passes: PIDs get reused, so the start time
/// is part of it (0 when it can't be read).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct ProcKey {
    pub pid: u32,
    pub started: u64,
}

/// Whether a path rule could match a process with this exe name, so its
/// full path is worth looking up.
pub fn wants_path(rules: &[Rule], exe: &str) -> bool {
    rules.iter().any(|r| r.path.is_some() && r.exe.eq_ignore_ascii_case(exe))
}

/// The rule for a process. A rule for its full path wins over one for its
/// exe name, being more specific.
pub fn find<'a>(rules: &'a [Rule], exe: &str, path: Option<&str>) -> Option<&'a Rule> {
    path.and_then(|p| rules.iter().find(|r| r.path.as_deref().is_some_and(|rp| same_path(rp, p))))
        .or_else(|| rules.iter().find(|r| r.path.is_none() && r.exe.eq_ignore_ascii_case(exe)))
}

/// How a process differs from its target, or `None` if it matches. Values
/// that couldn't be read count as matching. Without administrator rights
/// Windows quietly turns Realtime into High, so then High meets a Realtime
/// target (otherwise the rule would be re-applied forever).
pub fn drift(
    target: Target,
    affinity: Option<usize>,
    priority: Option<Priority>,
    elevated: bool,
    system_mask: usize,
) -> Option<String> {
    let mut parts = Vec::new();
    if let (Some(want), Some(now)) = (target.affinity, affinity) {
        if want != now {
            parts.push(format!(
                "cores {} instead of {}",
                format_mask(now, system_mask),
                format_mask(want, system_mask)
            ));
        }
    }
    if let (Some(want), Some(now)) = (target.priority, priority) {
        let met = now == want || (!elevated && want == Priority::Realtime && now == Priority::High);
        if !met {
            parts.push(format!("priority {} instead of {}", now.label(), want.label()));
        }
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn rule(exe: &str, path: Option<&str>, affinity: u64) -> Rule {
        Rule { exe: exe.into(), path: path.map(Into::into), affinity: Some(affinity), priority: Some(Priority::High), enabled: true }
    }

    #[test]
    fn path_rules_win_over_name_rules() {
        let rules = vec![
            rule("game.exe", None, 0b0001),
            rule("game.exe", Some(r"D:\Games\Beta\game.exe"), 0b0010),
        ];
        let beta = Some(r"d:\games\beta\GAME.EXE");
        let other = Some(r"C:\Games\game.exe");
        assert_eq!(find(&rules, "game.exe", beta).unwrap().affinity, Some(0b0010));
        assert_eq!(find(&rules, "GAME.exe", other).unwrap().affinity, Some(0b0001));
        // Path not readable: only the name rule can match.
        assert_eq!(find(&rules, "game.exe", None).unwrap().affinity, Some(0b0001));
        assert!(find(&rules, "other.exe", None).is_none());

        assert!(wants_path(&rules, "Game.exe"));
        assert!(!wants_path(&rules[..1], "game.exe"), "no path rule, no lookup");
    }

    #[test]
    fn a_path_rule_alone_needs_the_path() {
        let rules = vec![rule("tool.exe", Some(r"C:\Tools\tool.exe"), 1)];
        assert!(find(&rules, "tool.exe", Some(r"C:\Tools\tool.exe")).is_some());
        assert!(find(&rules, "tool.exe", Some(r"C:\Other\tool.exe")).is_none());
        assert!(find(&rules, "tool.exe", None).is_none());
    }

    #[test]
    fn targets_drop_cores_this_pc_lacks() {
        let r = rule("a.exe", None, 0x1_0000_4000);
        assert_eq!(Target::of(&r, 0xffff).affinity, Some(0x4000));
        let gone = rule("a.exe", None, 0x1_0000_0000);
        assert_eq!(Target::of(&gone, 0xffff).affinity, None, "no cores left: leave them alone");
    }

    #[test]
    fn detects_drift() {
        let t = Target { affinity: Some(0x4000), priority: Some(Priority::High) };
        assert_eq!(drift(t, Some(0x4000), Some(Priority::High), false, 0xffff), None);
        assert_eq!(drift(t, Some(0x5000), Some(Priority::High), false, 0xffff).unwrap(), "cores 12, 14 instead of 14");
        assert_eq!(
            drift(t, Some(0x8000), Some(Priority::Normal), false, 0xffff).unwrap(),
            "cores 15 instead of 14, priority Normal instead of High"
        );
        // Unreadable values, and parts the rule doesn't set, are left alone.
        assert_eq!(drift(t, None, None, false, 0xffff), None);
        let cores_only = Target { priority: None, ..t };
        assert_eq!(drift(cores_only, Some(0x4000), Some(Priority::Idle), false, 0xffff), None);
    }

    #[test]
    fn realtime_without_admin_is_met_by_high() {
        let t = Target { affinity: None, priority: Some(Priority::Realtime) };
        assert_eq!(drift(t, None, Some(Priority::High), false, 0xffff), None);
        assert!(drift(t, None, Some(Priority::High), true, 0xffff).is_some(), "elevated, Realtime really applies");
        assert!(drift(t, None, Some(Priority::Normal), false, 0xffff).is_some());
    }

    #[test]
    fn rule_keys_tell_name_and_path_rules_apart() {
        let name = rule("Game.exe", None, 1);
        let path = rule("game.exe", Some(r"D:\Games\Game.exe"), 1);
        assert_eq!(name.key(), "exe:game.exe");
        assert_eq!(path.key(), r"path:d:\games\game.exe");
        assert_eq!(path.label(), r"D:\Games\Game.exe");

        let mut config = Config::default();
        config.upsert(name.clone());
        config.upsert(path.clone());
        config.upsert(Rule { affinity: Some(2), ..name.clone() });
        assert_eq!(config.rules.len(), 2);
        assert_eq!(config.rule(&name.key()).unwrap().affinity, Some(2));
    }

    #[test]
    fn loads_configs_from_before_path_rules() {
        let old = r#"{"rules_enabled":true,"rules":[{"exe":"audiodg.exe","affinity":16384,"priority":"High"}]}"#;
        let config: Config = serde_json::from_str(old).unwrap();
        assert_eq!(config.rules[0].path, None);
        assert!(config.rules[0].enabled, "rules from before the on/off switch are on");
        // A name rule saves without "path" or "enabled", so older versions read it.
        let saved = serde_json::to_string(&config.rules[0]).unwrap();
        assert!(!saved.contains("path") && !saved.contains("enabled"), "{saved}");
        // Only a turned-off rule records it.
        let off = Rule { enabled: false, ..config.rules[0].clone() };
        let saved = serde_json::to_string(&off).unwrap();
        assert!(saved.contains(r#""enabled":false"#), "{saved}");
        assert!(!serde_json::from_str::<Rule>(&saved).unwrap().enabled);
    }
}
