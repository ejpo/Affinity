//! Exporting rules and profiles to a file and importing them again. Pure:
//! the format, what an import would change, and the result, tested without
//! files or a window (`transfer_ui.rs`).
//!
//! An import only adds and replaces. System rules aren't part of the file:
//! they go through the helper and a UAC prompt.

use serde::{Deserialize, Serialize};

use crate::config::{Config, DEFAULT_PROFILE, Mode, Profile, Rule};

/// Tells an Affinity export from any other JSON file.
const FORMAT: &str = "affinity-rules";
/// Raise it when older versions would misread the file, such as a new
/// condition that they'd leave out and so apply the rule more widely.
const VERSION: u32 = 1;
/// Far more than any real export; keeps a wrong file from being read whole.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RuleFile {
    format: String,
    version: u32,
    /// The Default profile's rules.
    #[serde(default)]
    rules: Vec<Rule>,
    /// Strongest first, like `Config::profiles`. Their ids mean nothing here.
    #[serde(default)]
    profiles: Vec<Profile>,
}

/// One thing an import does.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// A profile that isn't there yet, with the programs that turn it on. Its
    /// rules follow as changes of their own.
    AddProfile { name: String, mode: Mode, programs: Vec<String> },
    /// A program that turns a profile you already have on.
    AddTrigger { profile: String, program: String },
    AddRule { profile: String, rule: Rule },
    ReplaceRule { profile: String, old: Rule, new: Rule },
}

/// The config after an import, and how it differs.
pub struct Merged {
    pub rules: Vec<Rule>,
    pub profiles: Vec<Profile>,
    pub changes: Vec<Change>,
    /// Rules in the file that are already there, exactly the same.
    pub unchanged: usize,
}

pub fn export(config: &Config) -> Result<String, String> {
    let file = RuleFile {
        format: FORMAT.into(),
        version: VERSION,
        rules: config.rules.clone(),
        profiles: config.profiles.clone(),
    };
    serde_json::to_string_pretty(&file).map_err(|e| e.to_string())
}

/// Reads an export, refusing files that aren't one, that a newer version
/// made, or whose rules make no sense.
pub fn parse(text: &str) -> Result<RuleFile, String> {
    #[derive(Deserialize)]
    struct Header {
        format: String,
        version: u32,
    }
    let text = text.trim_start_matches('\u{feff}');
    let header = serde_json::from_str::<Header>(text).ok().filter(|h| h.format == FORMAT);
    let Some(header) = header else { return Err("it isn't an Affinity rules file".into()) };
    if header.version > VERSION {
        return Err("a newer version of Affinity made it; update Affinity first".into());
    }
    let mut file: RuleFile = serde_json::from_str(text).map_err(|e| format!("it's damaged ({e})"))?;
    for p in &mut file.profiles {
        p.name.retain(|c| !c.is_control());
        for t in &p.triggers {
            check_program(&t.exe, t.path.as_deref())?;
        }
    }
    for r in file.rules.iter().chain(file.profiles.iter().flat_map(|p| &p.rules)) {
        check_program(&r.exe, r.path.as_deref())?;
        if r.affinity == Some(0) || r.front.is_some_and(|f| f.affinity == Some(0)) {
            return Err(format!("its rule for {} has no CPU cores", r.exe));
        }
    }
    Ok(file)
}

/// A rule's or trigger's exe must be a plain file name, the one its path
/// ends in: matching looks at the name first.
fn check_program(exe: &str, path: Option<&str>) -> Result<(), String> {
    let plain = !exe.is_empty() && !exe.contains(['\\', '/', ':']) && !exe.chars().any(char::is_control);
    let fits = path.is_none_or(|p| {
        !p.chars().any(char::is_control) && p.rsplit(['\\', '/']).next().is_some_and(|name| name.eq_ignore_ascii_case(exe))
    });
    if plain && fits { Ok(()) } else { Err(format!("it names a program that can't be right: \"{}\"", path.unwrap_or(exe))) }
}

/// What importing `file` into `config` gives. Profiles go by name: one you
/// already have keeps its switch and place, and gets the file's rules and
/// programs added. New ones go below yours, so they don't win over them.
pub fn merge(config: &Config, file: &RuleFile) -> Merged {
    let mut to = Config { rules: config.rules.clone(), profiles: config.profiles.clone(), ..Default::default() };
    let mut changes = Vec::new();
    let mut unchanged = 0;
    for from in &file.profiles {
        let same_name = |p: &&Profile| p.label().to_lowercase() == from.label().to_lowercase();
        let id = match to.profiles.iter().find(same_name).map(|p| p.id) {
            Some(id) => id,
            None => {
                let id = to.free_profile_id();
                to.profiles.push(Profile { id, rules: Vec::new(), ..from.clone() });
                changes.push(Change::AddProfile {
                    name: from.label().to_string(),
                    mode: from.mode,
                    programs: from.triggers.iter().map(|t| t.label().to_string()).collect(),
                });
                id
            }
        };
        let name = to.profile_label(id).to_string();
        if let Some(p) = to.profile_mut(id) {
            for t in &from.triggers {
                if !p.triggers.iter().any(|have| have.label().to_lowercase() == t.label().to_lowercase()) {
                    p.triggers.push(t.clone());
                    changes.push(Change::AddTrigger { profile: name.clone(), program: t.label().to_string() });
                }
            }
        }
        unchanged += merge_rules(&mut to, id, &name, &from.rules, &mut changes);
    }
    let name = to.profile_label(DEFAULT_PROFILE).to_string();
    unchanged += merge_rules(&mut to, DEFAULT_PROFILE, &name, &file.rules, &mut changes);
    Merged { rules: to.rules, profiles: to.profiles, changes, unchanged }
}

/// Returns how many of the rules were already there.
fn merge_rules(to: &mut Config, id: u32, name: &str, rules: &[Rule], changes: &mut Vec<Change>) -> usize {
    let mut unchanged = 0;
    for rule in rules {
        let profile = name.to_string();
        match to.rule(&crate::config::rule_key(id, rule)) {
            Some(old) if old == rule => {
                unchanged += 1;
                continue;
            }
            Some(old) => changes.push(Change::ReplaceRule { profile, old: old.clone(), new: rule.clone() }),
            None => changes.push(Change::AddRule { profile, rule: rule.clone() }),
        }
        to.upsert(id, rule.clone());
    }
    unchanged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Power, Trigger};
    use crate::proc::Priority;

    fn rule(exe: &str, affinity: u64) -> Rule {
        Rule {
            exe: exe.into(),
            path: None,
            affinity: Some(affinity),
            priority: Some(Priority::High),
            front: None,
            power: Power::Always,
            children: false,
            enabled: true,
        }
    }

    fn profile(id: u32, name: &str, rules: Vec<Rule>) -> Profile {
        let triggers = vec![Trigger { exe: "game.exe".into(), path: None }];
        Profile { id, name: name.into(), mode: Mode::Auto, triggers, rules }
    }

    fn config(rules: Vec<Rule>, profiles: Vec<Profile>) -> Config {
        Config { rules, profiles, ..Default::default() }
    }

    fn import(into: &Config, from: &Config) -> Merged {
        merge(into, &parse(&export(from).unwrap()).unwrap())
    }

    #[test]
    fn an_export_restores_everything_into_an_empty_config() {
        let mut r = rule("a.exe", 3);
        (r.power, r.children, r.enabled) = (Power::Battery, true, false);
        r.path = Some(r"C:\Tools\A.exe".into());
        let from = config(vec![r, rule("b.exe", 1)], vec![profile(4, "Gaming", vec![rule("b.exe", 2)]), profile(2, "Work", vec![])]);
        let m = import(&Config::default(), &from);
        assert_eq!(m.profiles.iter().map(|p| (p.id, p.label())).collect::<Vec<_>>(), [(1, "Gaming"), (2, "Work")]);
        assert_eq!(m.profiles[0].rules, from.profiles[0].rules);
        assert_eq!(m.profiles[0].triggers, from.profiles[0].triggers);
        assert_eq!(m.rules, from.rules);
        assert_eq!((m.changes.len(), m.unchanged), (5, 0), "two profiles and three rules");

        let again = import(&config(m.rules, m.profiles), &from);
        assert!(again.changes.is_empty(), "a second import changes nothing");
        assert_eq!(again.unchanged, 3);
    }

    #[test]
    fn merging_keeps_what_you_have() {
        let mut mine = profile(9, "Gaming", vec![rule("mine.exe", 1), rule("both.exe", 1)]);
        (mine.mode, mine.triggers) = (Mode::Off, vec![Trigger { exe: "other.exe".into(), path: None }]);
        let into = config(vec![rule("mine.exe", 1)], vec![mine]);
        let from = config(vec![], vec![profile(9, "Music", vec![]), profile(1, "gaming", vec![rule("BOTH.exe", 2)])]);
        let m = import(&into, &from);
        assert_eq!(m.rules, into.rules);
        assert_eq!(m.profiles.iter().map(Profile::label).collect::<Vec<_>>(), ["Gaming", "Music"], "new ones go below");
        assert_eq!((m.profiles[0].id, m.profiles[0].mode), (9, Mode::Off));
        assert_ne!(m.profiles[1].id, 9);
        assert_eq!(m.profiles[0].triggers.len(), 2);
        assert_eq!(m.profiles[0].rules.len(), 2);
        assert_eq!(m.changes, [
            Change::AddProfile { name: "Music".into(), mode: Mode::Auto, programs: vec!["game.exe".into()] },
            Change::AddTrigger { profile: "Gaming".into(), program: "game.exe".into() },
            Change::ReplaceRule { profile: "Gaming".into(), old: rule("both.exe", 1), new: rule("BOTH.exe", 2) },
        ]);
    }

    #[test]
    fn refuses_files_it_cannot_trust() {
        let with = |rules: &str| format!(r#"{{"format":"affinity-rules","version":1,"rules":[{rules}]}}"#);
        let why = |text: &str| parse(text).unwrap_err();
        for other in ["", "hello", "{}", r#"{"rules":[]}"#, r#"{"format":"x","version":1}"#] {
            assert!(why(other).contains("isn't an Affinity"), "{other}");
        }
        assert!(why(r#"{"format":"affinity-rules","version":2,"rules":"new"}"#).contains("newer version"));
        assert!(why(&with(r#"{"affinity":1}"#)).contains("damaged"));
        assert!(why(&with(r#"{"exe":"a.exe","affinity":0,"priority":null}"#)).contains("no CPU cores"));
        for bad in [r#""exe":"""#, r#""exe":"c:\\a.exe""#, r#""exe":"a.exe","path":"C:\\b.exe""#] {
            assert!(why(&with(&format!(r#"{{{bad},"affinity":1,"priority":null}}"#))).contains("can't be right"), "{bad}");
        }
        // Saved by Notepad with a byte order mark.
        assert!(parse(&format!("\u{feff}{}", with(""))).is_ok());
    }
}
