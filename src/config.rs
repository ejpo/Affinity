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
    pub rules: Vec<Rule>,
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
        Self { rules_enabled: true, notify_rules: false, update_check: None, last_update_check: 0, rules: Vec::new() }
    }
}

fn config_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("AffinityTool").join("config.json"))
}

impl Config {
    pub fn load() -> Self {
        config_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = config_path().ok_or("APPDATA is not set")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| e.to_string())
    }

    pub fn rule(&self, key: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.key() == key)
    }

    /// Add a rule, or replace the one with the same key.
    pub fn upsert(&mut self, rule: Rule) {
        let key = rule.key();
        match self.rules.iter_mut().find(|r| r.key() == key) {
            Some(existing) => *existing = rule,
            None => self.rules.push(rule),
        }
        self.rules.sort_by_key(|r| (r.exe.to_lowercase(), r.path.is_some()));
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
