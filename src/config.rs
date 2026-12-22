//! Saved rules (%APPDATA%\AffinityTool\config.json) and the
//! "Start with Windows" entry under HKCU\...\Run.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR};

use crate::proc::Priority;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "AffinityTool";
pub const MINIMIZED_ARG: &str = "--minimized";

/// Applied automatically to every process whose exe name (or, with `path`,
/// full path) matches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    /// The exe's file name, such as `game.exe`. For a path rule, the file
    /// name of `path`.
    pub exe: String,
    /// Only processes started from this full path (case-insensitive). `None`
    /// matches any process with the exe name. A path rule wins over a name
    /// rule for the same exe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub affinity: Option<u64>,
    pub priority: Option<Priority>,
    /// Settings that replace the ones above while the program's window is in
    /// the foreground. `None`: the same all the time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front: Option<Front>,
    /// Only apply the rule on this power source.
    #[serde(default, skip_serializing_if = "Power::is_always")]
    pub power: Power,
    /// Also apply to the processes the program starts, and those they start,
    /// unless they have a rule of their own (see `family.rs`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub children: bool,
    /// A turned-off rule is kept but not applied, and the processes it
    /// changed are restored. Older configs have no field: on.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

/// A rule's settings while its program is in front. A `None` part is the
/// same as the rule's normal setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Front {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affinity: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<Priority>,
}

/// The power source a rule is limited to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Power {
    #[default]
    Always,
    Battery,
    Mains,
}

impl Power {
    fn is_always(&self) -> bool {
        *self == Self::Always
    }

    /// Whether a rule with this condition applies right now.
    pub fn met(self, on_battery: bool) -> bool {
        match self {
            Self::Always => true,
            Self::Battery => on_battery,
            Self::Mains => !on_battery,
        }
    }

    /// For rule summaries; `None` when there's no condition.
    pub fn summary(self) -> Option<&'static str> {
        match self {
            Self::Always => None,
            Self::Battery => Some("on battery only"),
            Self::Mains => Some("on mains only"),
        }
    }
}

impl Rule {
    /// Identifies the rule: two rules with the same key can't coexist.
    pub fn key(&self) -> String {
        match &self.path {
            Some(p) => format!("path:{}", p.to_lowercase()),
            None => format!("exe:{}", self.exe.to_lowercase()),
        }
    }

    /// What the rule matches, for display: the exe name or the full path.
    pub fn label(&self) -> &str {
        self.path.as_deref().unwrap_or(&self.exe)
    }
}

/// The profile that `Config::rules` belongs to: always on, and weaker than
/// every other.
pub const DEFAULT_PROFILE: u32 = 0;

/// A named set of rules, with its own switch. While it's on, its rules win
/// over those of the profiles below it for the programs it has rules for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    /// Unique, never `DEFAULT_PROFILE`; stays the same when it's renamed.
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub mode: Mode,
    /// Programs that turn an automatic profile on while one of them runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<Trigger>,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

impl Profile {
    pub fn label(&self) -> &str {
        let name = self.name.trim();
        if name.is_empty() { "Unnamed profile" } else { name }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// On while one of its trigger programs runs.
    #[default]
    Auto,
    On,
    Off,
}

/// A program an automatic profile looks for, by exe name or full path.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trigger {
    pub exe: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl Trigger {
    pub fn matches(&self, exe: &str, path: Option<&str>) -> bool {
        match &self.path {
            Some(want) => path.is_some_and(|p| affinity_helper::same_path(want, p)),
            None => self.exe.eq_ignore_ascii_case(exe),
        }
    }

    pub fn label(&self) -> &str {
        self.path.as_deref().unwrap_or(&self.exe)
    }
}

/// Identifies a rule across profiles: `Rule::key`, after the profile's id
/// for any but the Default profile.
pub fn rule_key(profile: u32, rule: &Rule) -> String {
    match profile {
        DEFAULT_PROFILE => rule.key(),
        id => format!("{id}/{}", rule.key()),
    }
}

/// The profile and the `Rule::key` in a key from `rule_key`.
pub fn split_key(key: &str) -> (u32, &str) {
    // `Rule::key` starts with "exe:" or "path:", never with digits and "/".
    key.split_once('/').and_then(|(id, rest)| Some((id.parse().ok()?, rest))).unwrap_or((DEFAULT_PROFILE, key))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Config {
    /// Master switch for applying saved rules (toggled from the tray).
    #[serde(default = "yes")]
    pub rules_enabled: bool,
    /// A Windows notification each time a rule is applied. Off by default.
    #[serde(default)]
    pub notify_rules: bool,
    /// Check GitHub once a day for a new version. `None` until the user has
    /// been asked, which happens the first time Affinity opens.
    #[serde(default)]
    pub update_check: Option<bool>,
    /// When the last update check ran, in seconds since 1970.
    #[serde(default)]
    pub last_update_check: u64,
    /// The Default profile's rules.
    pub rules: Vec<Rule>,
    /// The other profiles, strongest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<Profile>,
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Default for Config {
    fn default() -> Self {
        Self {
            rules_enabled: true,
            notify_rules: false,
            update_check: None,
            last_update_check: 0,
            rules: Vec::new(),
            profiles: Vec::new(),
        }
    }
}

fn config_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("AffinityTool").join("config.json"))
}

impl Config {
    pub fn load() -> Self {
        let mut config: Self = config_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        config.fix_profile_ids();
        config
    }

    /// Gives profiles with a missing or repeated id (a config edited by
    /// hand) one of their own.
    fn fix_profile_ids(&mut self) {
        for i in 0..self.profiles.len() {
            let id = self.profiles[i].id;
            if id == DEFAULT_PROFILE || self.profiles[..i].iter().any(|p| p.id == id) {
                self.profiles[i].id = self.free_profile_id();
            }
        }
    }

    pub fn free_profile_id(&self) -> u32 {
        (1..).find(|id| self.profiles.iter().all(|p| p.id != *id)).unwrap_or(u32::MAX)
    }

    pub fn save(&self) -> Result<(), String> {
        let path = config_path().ok_or("APPDATA is not set")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| e.to_string())
    }

    /// Any profile but Default, which isn't a `Profile`.
    pub fn profile(&self, id: u32) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn profile_mut(&mut self, id: u32) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    pub fn profile_label(&self, id: u32) -> &str {
        self.profile(id).map_or("Default", Profile::label)
    }

    /// Every profile's rules, strongest profile first, Default last.
    pub fn rule_sets(&self) -> impl Iterator<Item = (u32, &[Rule])> {
        self.profiles.iter().map(|p| (p.id, p.rules.as_slice())).chain([(DEFAULT_PROFILE, self.rules.as_slice())])
    }

    fn rules_of_mut(&mut self, profile: u32) -> Option<&mut Vec<Rule>> {
        match profile {
            DEFAULT_PROFILE => Some(&mut self.rules),
            id => self.profile_mut(id).map(|p| &mut p.rules),
        }
    }

    /// The rule with this key (from `rule_key`).
    pub fn rule(&self, key: &str) -> Option<&Rule> {
        let (profile, key) = split_key(key);
        self.rule_sets().find(|(id, _)| *id == profile)?.1.iter().find(|r| r.key() == key)
    }

    pub fn rule_mut(&mut self, key: &str) -> Option<&mut Rule> {
        let (profile, key) = split_key(key);
        self.rules_of_mut(profile)?.iter_mut().find(|r| r.key() == key)
    }

    /// Add a rule to a profile, or replace the one with the same key.
    pub fn upsert(&mut self, profile: u32, rule: Rule) {
        let Some(rules) = self.rules_of_mut(profile) else { return };
        let key = rule.key();
        match rules.iter_mut().find(|r| r.key() == key) {
            Some(existing) => *existing = rule,
            None => rules.push(rule),
        }
        rules.sort_by_key(|r| (r.exe.to_lowercase(), r.path.is_some()));
    }

    pub fn remove_rule(&mut self, key: &str) {
        let (profile, key) = split_key(key);
        if let Some(rules) = self.rules_of_mut(profile) {
            rules.retain(|r| r.key() != key);
        }
    }
}

fn startup_command() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(format!("\"{}\" {MINIMIZED_ARG}", exe.display()))
}

/// True when the Run entry exists and points at this executable.
pub fn autostart_enabled() -> bool {
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN_KEY),
            &HSTRING::from(RUN_VALUE),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS {
        return false;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let current = String::from_utf16_lossy(&buf[..len]);
    startup_command().is_ok_and(|cmd| cmd.eq_ignore_ascii_case(&current))
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let status = unsafe {
        if enabled {
            let cmd: Vec<u16> = startup_command()?.encode_utf16().chain([0]).collect();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                &HSTRING::from(RUN_VALUE),
                REG_SZ.0,
                Some(cmd.as_ptr().cast()),
                (cmd.len() * 2) as u32,
            )
        } else {
            RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                PCWSTR(HSTRING::from(RUN_VALUE).as_ptr()),
            )
        }
    };
    if status == ERROR_SUCCESS || (!enabled && status.0 == 2) {
        Ok(())
    } else {
        Err(windows::core::Error::from(status.to_hresult()).message())
    }
}
