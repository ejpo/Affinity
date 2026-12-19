//! Saved rules (%APPDATA%\AffinityTool\config.json) and "Start with
//! Windows": an entry under HKCU\...\Run, or, when set up as administrator,
//! an elevated logon task (see `task`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR};

use crate::proc::Priority;
use crate::task::{self, TaskState};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "AffinityTool";
pub const MINIMIZED_ARG: &str = "--minimized";

/// Applied automatically to every process whose exe name matches.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub exe: String,
    pub affinity: Option<u64>,
    pub priority: Option<Priority>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Config {
    /// Master switch for applying saved rules (toggled from the tray).
    #[serde(default = "yes")]
    pub rules_enabled: bool,
    pub rules: Vec<Rule>,
    /// Last known: "Start with Windows" uses the elevated logon task. Only a
    /// fallback for when Task Scheduler won't say whether the task exists.
    #[serde(default)]
    pub admin_autostart: bool,
}

fn yes() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Self { rules_enabled: true, rules: Vec::new(), admin_autostart: false }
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

    pub fn rule_for(&self, exe: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.exe.eq_ignore_ascii_case(exe))
    }

    pub fn upsert(&mut self, rule: Rule) {
        match self.rules.iter_mut().find(|r| r.exe.eq_ignore_ascii_case(&rule.exe)) {
            Some(existing) => *existing = rule,
            None => self.rules.push(rule),
        }
        self.rules.sort_by_key(|r| r.exe.to_lowercase());
    }
}

fn startup_command() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(format!("\"{}\" {MINIMIZED_ARG}", exe.display()))
}

/// How Affinity starts with Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Autostart {
    Off,
    /// Run-key entry: starts unelevated.
    User,
    /// Logon task: starts elevated, no UAC prompt.
    Admin,
}

pub fn autostart_state(admin_hint: bool) -> Autostart {
    match task::state() {
        TaskState::Present => Autostart::Admin,
        TaskState::Unknown if admin_hint => Autostart::Admin,
        _ if run_entry_enabled() => Autostart::User,
        _ => Autostart::Off,
    }
}

/// Turn startup on (as admin when `elevated`, otherwise as a normal Run
/// entry) or off. Returns the new state.
pub fn set_autostart(on: bool, elevated: bool) -> Result<Autostart, String> {
    if on {
        if elevated {
            task::create()?;
            // One startup entry at a time.
            let _ = set_run_entry(false);
            Ok(Autostart::Admin)
        } else {
            set_run_entry(true)?;
            Ok(Autostart::User)
        }
    } else {
        set_run_entry(false)?;
        task::delete()?;
        Ok(Autostart::Off)
    }
}

/// True when the Run entry exists and points at this executable.
fn run_entry_enabled() -> bool {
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

fn set_run_entry(enabled: bool) -> Result<(), String> {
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
