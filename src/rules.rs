//! Which saved rule applies to a process, what it should get, and whether
//! it has drifted from that. Pure functions, so they're tested without
//! touching real processes; `main.rs` does the applying.

use affinity_helper::{restore_value, same_path};

use crate::config::Rule;
use crate::proc::{Priority, format_mask};

/// What a rule wants a process to have. `None` parts are left alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub affinity: Option<usize>,
    pub priority: Option<Priority>,
}

impl Target {
    /// The rule's settings on this PC, with its "while in front" ones taking
    /// over when `in_front`. Cores this PC doesn't have are dropped, and a
    /// mask left with none counts as not set.
    pub fn of(rule: &Rule, in_front: bool, system_mask: usize) -> Self {
        let here = |mask: Option<u64>| mask.map(|m| m as usize & system_mask).filter(|m| *m != 0);
        let front = rule.front.filter(|_| in_front);
        Self {
            affinity: front.and_then(|f| here(f.affinity)).or_else(|| here(rule.affinity)),
            priority: front.and_then(|f| f.priority).or(rule.priority),
        }
    }

    /// What to apply to a process that has `old` applied so it ends up with
    /// this target: its own settings, plus the reset of any setting only
    /// `old` had. `original` is what the process had before any rule.
    pub fn change_from(
        self,
        old: Target,
        original: (Option<usize>, Option<Priority>),
        system_mask: usize,
    ) -> Target {
        Target {
            affinity: self.affinity.or_else(|| restore_value(old.affinity, original.0, system_mask)),
            priority: self.priority.or_else(|| restore_value(old.priority, original.1, Priority::Normal)),
        }
    }
}

/// What a process had before `rule`, judging by its settings when the rule
/// first applies to it. A value the rule itself sets, normally or while in
/// front, counts as unknown: Windows starts a process with its parent's
/// cores, so a child of a program under the rule already has them.
pub fn before(
    rule: &Rule,
    affinity: Option<usize>,
    priority: Option<Priority>,
    system_mask: usize,
) -> (Option<usize>, Option<Priority>) {
    let ours = [false, true].map(|in_front| Target::of(rule, in_front, system_mask));
    (
        affinity.filter(|a| ours.iter().all(|t| t.affinity != Some(*a))),
        priority.filter(|p| ours.iter().all(|t| t.priority != Some(*p))),
    )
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
    use crate::config::{Config, Front, Power};

    fn rule(exe: &str, path: Option<&str>, affinity: u64) -> Rule {
        Rule {
            exe: exe.into(),
            path: path.map(Into::into),
            affinity: Some(affinity),
            priority: Some(Priority::High),
            front: None,
            power: Power::Always,
            children: false,
            enabled: true,
        }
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
        assert_eq!(Target::of(&r, false, 0xffff).affinity, Some(0x4000));
        let gone = rule("a.exe", None, 0x1_0000_0000);
        assert_eq!(Target::of(&gone, false, 0xffff).affinity, None, "no cores left: leave them alone");
    }

    #[test]
    fn front_settings_replace_only_what_they_set() {
        let mut r = rule("a.exe", None, 0x0f);
        r.priority = None;
        assert_eq!(Target::of(&r, true, 0xff), Target::of(&r, false, 0xff), "no front settings: no difference");

        r.front = Some(Front { affinity: None, priority: Some(Priority::High) });
        assert_eq!(Target::of(&r, false, 0xff), Target { affinity: Some(0x0f), priority: None });
        assert_eq!(Target::of(&r, true, 0xff), Target { affinity: Some(0x0f), priority: Some(Priority::High) });

        r.front = Some(Front { affinity: Some(0xf0), priority: None });
        assert_eq!(Target::of(&r, true, 0xff).affinity, Some(0xf0));
        assert_eq!(Target::of(&r, true, 0x0f).affinity, Some(0x0f), "none of its cores here: the normal ones");
    }

    #[test]
    fn leaving_the_front_resets_what_only_the_boost_set() {
        let original = (Some(0xff), Some(Priority::BelowNormal));
        let normal = Target { affinity: Some(0x0f), priority: None };
        let boosted = Target { affinity: Some(0x0f), priority: Some(Priority::High) };
        // Into the front: nothing to reset.
        assert_eq!(boosted.change_from(normal, original, 0xff), boosted);
        // Back: the priority the process had before the rule.
        assert_eq!(
            normal.change_from(boosted, original, 0xff),
            Target { affinity: Some(0x0f), priority: Some(Priority::BelowNormal) }
        );
        // It already had the boost's value (an earlier session): Normal.
        assert_eq!(normal.change_from(boosted, (None, Some(Priority::High)), 0xff).priority, Some(Priority::Normal));
    }

    #[test]
    fn power_condition() {
        assert!(Power::Always.met(true) && Power::Always.met(false));
        assert!(Power::Battery.met(true) && !Power::Battery.met(false));
        assert!(Power::Mains.met(false) && !Power::Mains.met(true));
    }

    #[test]
    fn inherited_settings_are_not_what_it_had_before() {
        let mut r = rule("a.exe", None, 0x0f);
        r.front = Some(Front { affinity: Some(0xf0), priority: None });
        // Started by a program under the rule, behind or in front.
        for inherited in [0x0f, 0xf0] {
            let was = before(&r, Some(inherited), Some(Priority::Normal), 0xff);
            assert_eq!(was, (None, Some(Priority::Normal)));
            // So once the rule goes, it gets every core back.
            assert_eq!(restore_value(Some(0x0f), was.0, 0xff), Some(0xff));
        }
        assert_eq!(before(&r, Some(0x3c), None, 0xff), (Some(0x3c), None), "its own cores");
    }

    #[test]
    fn conditions_are_saved_only_when_set() {
        let plain = rule("a.exe", None, 1);
        let saved = serde_json::to_string(&plain).unwrap();
        assert!(!saved.contains("front") && !saved.contains("power") && !saved.contains("children"), "{saved}");
        let family = Rule { children: true, ..plain.clone() };
        let saved = serde_json::to_string(&family).unwrap();
        assert!(saved.contains(r#""children":true"#), "{saved}");
        assert_eq!(serde_json::from_str::<Rule>(&saved).unwrap(), family);

        let front = Some(Front { affinity: None, priority: Some(Priority::High) });
        let r = Rule { front, power: Power::Battery, ..plain };
        let saved = serde_json::to_string(&r).unwrap();
        assert!(saved.contains(r#""front":{"priority":"High"},"power":"battery""#), "{saved}");
        assert_eq!(serde_json::from_str::<Rule>(&saved).unwrap(), r);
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
