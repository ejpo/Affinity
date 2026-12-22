//! Shared by Affinity (the app) and `affinity-helper` (the optional system
//! helper): the system-rule format, where rules and status are stored, and
//! the limits every system rule must respect.
//!
//! System rules live in `HKLM\SOFTWARE\AffinityTool`. Only administrators and
//! SYSTEM can write there (Users can read it, and can't create keys under
//! `HKLM\SOFTWARE`), so every change to a system rule needs a UAC prompt and
//! nothing a standard process writes can steer the helper.

pub mod download;
pub mod drift;
pub mod log;
pub mod presence;
pub mod reg;
pub mod service;
pub mod task;

/// Whether this process runs with an elevated (administrator) token.
///
/// Shared by the app and the helper so they can't disagree. `TokenElevation`
/// is a fixed-size class: Windows rejects any buffer that isn't exactly
/// `size_of::<TOKEN_ELEVATION>()` with ERROR_BAD_LENGTH, so the size must be
/// exact, and a failure is returned rather than read as "not elevated".
pub fn elevation() -> windows::core::Result<bool> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0;
        let result = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        result.map(|()| elevation.TokenIsElevated != 0)
    }
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// File name of the helper exe, next to `Affinity.exe` in Program Files.
pub const HELPER_EXE: &str = "affinity-helper.exe";
/// Folder in Program Files the helper (and the installer) installs into.
/// Not "Affinity": that folder belongs to Serif's Affinity apps.
pub const INSTALL_DIR: &str = "AffinityTool";
/// Folder inside the install folder that updates are downloaded to.
pub const UPDATE_DIR: &str = "update";
/// Folder inside the install folder for the service's log: the only place on
/// disk it can write to.
pub const LOG_DIR: &str = "log";
pub const HELPER_LOG: &str = "helper.log";
/// What administrators approved: the elevated commands' log, in the install
/// folder itself. The service can't write there, so nothing that happens to
/// it, or that fills its log, can touch this record.
pub const COMMANDS_LOG: &str = "commands.log";

/// Program Files, as Windows records it (not from the environment, which
/// whoever started the process controls).
pub fn program_files() -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
        let path = p.to_string().ok().map(std::path::PathBuf::from);
        CoTaskMemFree(Some(p.0.cast()));
        path
    }
}

/// Where the helper installs: `Program Files\AffinityTool`.
pub fn install_dir() -> Option<std::path::PathBuf> {
    program_files().map(|p| p.join(INSTALL_DIR))
}

/// The elevated commands' log file.
pub fn commands_log() -> Option<std::path::PathBuf> {
    install_dir().map(|d| d.join(COMMANDS_LOG))
}

/// A CPU mask as core numbers: "0, 1, 14".
pub fn core_list(mask: u64) -> String {
    (0..64).filter(|i| mask >> i & 1 == 1).map(|i: u32| i.to_string()).collect::<Vec<_>>().join(", ")
}

/// Characters that don't show, or that change the order the others show in.
/// A path with one can look like a different path.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
        || (c != ' ' && c.is_whitespace())
}

/// When the helper runs. Stored with the rules in HKLM, so changing it
/// needs administrator approval, like a rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// The default: only while Affinity is running (in any session).
    /// Affinity starts the service when it opens, and the helper exits soon
    /// after the last Affinity closes.
    #[default]
    WithApp,
    /// From boot, before anyone logs on, until turned off.
    Always,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::WithApp => "with-app",
            Mode::Always => "always",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Mode::WithApp, Mode::Always].into_iter().find(|m| m.as_str().eq_ignore_ascii_case(s.trim()))
    }

    /// The stored mode. `None` for a helper installed before modes existed:
    /// that one runs from boot (`Always`) until `install` moves it to the
    /// default.
    pub fn stored() -> Option<Self> {
        reg::read_string(reg::VALUE_MODE).and_then(|s| Self::parse(&s))
    }

    /// The mode the installed helper actually runs in.
    pub fn current() -> Self {
        Self::stored().unwrap_or(Mode::Always)
    }
}

/// With `Mode::WithApp`, the helper exits once no Affinity has been running
/// for this long (a little slack for Affinity restarting or updating).
pub const WITH_APP_GRACE_SECS: u64 = 10;

/// Seconds between the helper's passes over the process list.
pub const PASS_SECS: u64 = 2;
/// The helper refreshes its heartbeat at least this often...
pub const HEARTBEAT_SECS: u64 = 30;
/// ...and the app reports it as not running once it is this old.
pub const STALE_SECS: u64 = 90;

/// Priority classes a system rule may set. There is deliberately no
/// Realtime: a service at Realtime can starve the whole machine, including
/// the input needed to undo it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
}

impl Priority {
    pub const ALL: [Priority; 5] =
        [Priority::Idle, Priority::BelowNormal, Priority::Normal, Priority::AboveNormal, Priority::High];

    pub fn as_str(self) -> &'static str {
        match self {
            Priority::Idle => "Idle",
            Priority::BelowNormal => "BelowNormal",
            Priority::Normal => "Normal",
            Priority::AboveNormal => "AboveNormal",
            Priority::High => "High",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Priority::ALL.into_iter().find(|p| p.as_str().eq_ignore_ascii_case(s))
    }
}

/// Processes no system rule may touch, by exe name. Changing them can hang
/// or destabilise Windows; Windows also protects most of them anyway.
pub const DENIED_EXES: &[&str] = &[
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "dwm.exe",
    "fontdrvhost.exe",
    "logonui.exe",
    HELPER_EXE,
];

/// Why a system rule may not target this exe, if it may not.
pub fn denied_reason(path: &str) -> Option<String> {
    let name = file_name(path);
    DENIED_EXES
        .iter()
        .any(|d| d.eq_ignore_ascii_case(name))
        .then(|| format!("{name} is a core Windows process; changing it can make Windows unstable"))
}

fn file_name(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

/// Case-insensitive comparison of two Windows paths.
pub fn same_path(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.to_lowercase() == b.to_lowercase()
}

/// A rule the helper applies, matched by the exe's full path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemRule {
    pub path: String,
    pub affinity: Option<u64>,
    pub priority: Option<Priority>,
    /// A disabled rule is kept but not applied; the helper puts back the
    /// processes it had changed.
    pub enabled: bool,
}

/// What to put back for one setting when its rule is removed or disabled.
/// `None` means the rule didn't set it, so it's left alone. Otherwise the
/// value from before the rule, unless that's what the rule sets: then the
/// process most likely still had it from earlier (a previous Affinity
/// session, or another tool), and Windows' default is used instead.
pub fn restore_value<T: PartialEq>(target: Option<T>, before: Option<T>, default: T) -> Option<T> {
    target.map(|t| match before {
        Some(b) if b != t => b,
        _ => default,
    })
}

impl SystemRule {
    pub fn exe_name(&self) -> &str {
        file_name(&self.path)
    }

    /// Stored form, e.g. `C:\Windows\System32\audiodg.exe|0x1|-`, where `-`
    /// means "leave as it is". A disabled rule ends in `|off`: helpers from
    /// before disabling existed reject that line, which also leaves it unapplied.
    pub fn to_line(&self) -> String {
        let affinity = self.affinity.map_or("-".to_string(), |m| format!("{m:#x}"));
        let priority = self.priority.map_or("-", Priority::as_str);
        let off = if self.enabled { "" } else { "|off" };
        format!("{}|{affinity}|{priority}{off}", self.path)
    }

    /// Parse and validate the stored form.
    pub fn parse(line: &str) -> Result<Self, String> {
        let mut parts = line.split('|');
        let (Some(path), Some(affinity), Some(priority), flag, None) =
            (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("not a rule: {line}"));
        };
        let enabled = match flag {
            None => true,
            Some("off") => false,
            Some(other) => return Err(format!("not a rule setting: {other}")),
        };
        let affinity = match affinity {
            "-" => None,
            hex => Some(
                u64::from_str_radix(hex.trim_start_matches("0x"), 16)
                    .map_err(|_| format!("bad CPU mask: {hex}"))?,
            ),
        };
        let priority = match priority {
            "-" => None,
            name => Some(Priority::parse(name).ok_or_else(|| format!("not an allowed priority: {name}"))?),
        };
        let rule = Self { path: path.to_string(), affinity, priority, enabled };
        rule.validate()?;
        Ok(rule)
    }

    /// The limits on what a system rule may do.
    pub fn validate(&self) -> Result<(), String> {
        let p = &self.path;
        let b = p.as_bytes();
        let drive_path = b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
        if !drive_path || p.len() > 1024 {
            return Err(format!("needs a full path like C:\\Folder\\program.exe: {p}"));
        }
        if p.chars().any(|c| c.is_control() || matches!(c, '|' | '"' | '/' | '*' | '?' | '<' | '>')) {
            return Err(format!("path has characters a path can't have: {p}"));
        }
        if p.chars().any(is_invisible) {
            return Err(format!("path has invisible characters, which can make it look like another: {p}"));
        }
        // Including names ending in a space or dot, which Windows' own
        // programs hide or drop: `C:\Windows \` isn't `C:\Windows\`.
        if p.split('\\').any(|seg| seg.is_empty() || seg.ends_with(['.', ' ']) || seg.starts_with(' ')) {
            return Err(format!("path isn't in its plain form: {p}"));
        }
        if !p.to_lowercase().ends_with(".exe") {
            return Err(format!("not an .exe: {p}"));
        }
        if let Some(reason) = denied_reason(p) {
            return Err(reason);
        }
        if self.affinity == Some(0) {
            return Err("pick at least one CPU core".into());
        }
        if self.affinity.is_none() && self.priority.is_none() {
            return Err("the rule doesn't change anything".into());
        }
        Ok(())
    }
}

/// What the helper last did for a rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No matching process is running.
    Waiting,
    Applied,
    /// A matching process isn't one the helper handles (see `detail`).
    Skipped,
    Failed,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            State::Waiting => "waiting",
            State::Applied => "applied",
            State::Skipped => "skipped",
            State::Failed => "failed",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [State::Waiting, State::Applied, State::Skipped, State::Failed]
            .into_iter()
            .find(|st| st.as_str() == s)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleStatus {
    pub path: String,
    pub state: State,
    pub detail: String,
}

impl RuleStatus {
    pub fn to_line(&self) -> String {
        format!("{}|{}|{}", self.path, self.state.as_str(), self.detail)
    }

    pub fn parse(line: &str) -> Option<Self> {
        let mut parts = line.splitn(3, '|');
        Some(Self {
            path: parts.next()?.to_string(),
            state: State::parse(parts.next()?)?,
            detail: parts.next().unwrap_or("").to_string(),
        })
    }
}

/// Exit codes of the helper's commands. The app runs those elevated and
/// reads the code back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Ok = 0,
    Usage = 2,
    NotAdmin = 3,
    BadRule = 4,
    UnsafeLocation = 5,
    Registry = 7,
    Service = 8,
    Privileges = 9,
    NotInstalled = 10,
    Download = 11,
    Installer = 12,
    Declined = 13,
    ManyChanges = 14,
}

impl Exit {
    pub fn from_code(code: u32) -> Option<Self> {
        [
            Exit::Ok,
            Exit::Usage,
            Exit::NotAdmin,
            Exit::BadRule,
            Exit::UnsafeLocation,
            Exit::Registry,
            Exit::Service,
            Exit::Privileges,
            Exit::NotInstalled,
            Exit::Download,
            Exit::Installer,
            Exit::Declined,
            Exit::ManyChanges,
        ]
        .into_iter()
        .find(|e| *e as u32 == code)
    }

    pub fn message(self) -> &'static str {
        match self {
            Exit::Ok => "done",
            Exit::Usage => "the helper didn't understand the request (version mismatch?)",
            Exit::NotAdmin => "the helper needs administrator rights for this",
            Exit::BadRule => "a rule was rejected by the helper's safety limits",
            Exit::UnsafeLocation => "the helper's folder or settings can be changed by non-administrators, so it refused",
            Exit::Registry => "couldn't write the helper's settings to the registry",
            Exit::Service => "couldn't set up or start the helper's Windows service",
            Exit::Privileges => "couldn't reduce the helper's privileges or access, so it stopped",
            Exit::NotInstalled => "this only works with the helper Affinity's installer puts in Program Files",
            Exit::Download => "couldn't download the update, or it didn't pass its checks",
            Exit::Installer => "couldn't start the downloaded installer",
            Exit::Declined => "the change wasn't approved",
            Exit::ManyChanges => "it was asked for more than one change at once; the rules may have changed meanwhile, so try again",
        }
    }
}

/// The helper as the app sees it, read from the registry (no admin needed).
#[derive(Clone, Debug, Default)]
pub struct HelperState {
    /// Set up (the registry key exists with an install path).
    pub installed: bool,
    /// Its heartbeat is recent.
    pub running: bool,
    pub version: Option<String>,
    pub mode: Mode,
    /// Full path of the installed helper exe.
    pub exe: Option<String>,
    pub rules: Vec<SystemRule>,
    pub status: Vec<RuleStatus>,
}

impl HelperState {
    pub fn read() -> Self {
        let exe = reg::read_string(reg::VALUE_EXE);
        let heartbeat = reg::read_qword(reg::VALUE_HEARTBEAT).unwrap_or(0);
        let age_secs = reg::now_filetime().saturating_sub(heartbeat) / 10_000_000;
        Self {
            installed: exe.is_some(),
            running: heartbeat != 0 && age_secs <= STALE_SECS,
            version: reg::read_string(reg::VALUE_VERSION),
            mode: Mode::current(),
            exe,
            rules: reg::read_multi(reg::VALUE_RULES)
                .unwrap_or_default()
                .iter()
                .filter_map(|l| SystemRule::parse(l).ok())
                .collect(),
            status: reg::read_multi(reg::VALUE_STATUS)
                .unwrap_or_default()
                .iter()
                .filter_map(|l| RuleStatus::parse(l))
                .collect(),
        }
    }

    pub fn status_for(&self, path: &str) -> Option<&RuleStatus> {
        self.status.iter().find(|s| same_path(&s.path, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(path: &str, affinity: Option<u64>, priority: Option<Priority>) -> SystemRule {
        SystemRule { path: path.into(), affinity, priority, enabled: true }
    }

    #[test]
    fn rules_round_trip() {
        let r = rule(r"C:\Windows\System32\audiodg.exe", Some(0b10), None);
        assert_eq!(r.to_line(), r"C:\Windows\System32\audiodg.exe|0x2|-");
        assert_eq!(SystemRule::parse(&r.to_line()).unwrap(), r);
        let r = rule(r"C:\Program Files\Game\game.exe", None, Some(Priority::High));
        assert_eq!(SystemRule::parse(&r.to_line()).unwrap(), r);
        // Disabled rules keep their settings, and older lines read as enabled.
        let off = SystemRule { enabled: false, ..r.clone() };
        assert_eq!(off.to_line(), r"C:\Program Files\Game\game.exe|-|High|off");
        assert_eq!(SystemRule::parse(&off.to_line()).unwrap(), off);
        assert!(SystemRule::parse(r"C:\x.exe|0x1|-").unwrap().enabled);
    }

    #[test]
    fn restores_what_was_there_or_the_default() {
        // The rule didn't set it: leave it.
        assert_eq!(restore_value(None, Some(3), 0xff), None);
        // Put back what it had before the rule.
        assert_eq!(restore_value(Some(1), Some(3), 0xff), Some(3));
        // It already had the rule's value (or it couldn't be read): default.
        assert_eq!(restore_value(Some(1), Some(1), 0xff), Some(0xff));
        assert_eq!(restore_value(Some(1), None, 0xff), Some(0xff));
    }

    #[test]
    fn rejects_unsafe_rules() {
        let bad = [
            r"C:\Windows\System32\csrss.exe|0x1|-",
            r"C:\Windows\System32\LSASS.EXE|-|High",
            r"C:\Program Files\AffinityTool\affinity-helper.exe|0x1|-",
            r"audiodg.exe|0x1|-",
            r"\\server\share\x.exe|0x1|-",
            r"C:\Windows\..\x.exe|0x1|-",
            r"C:\x.exe|0x1|Realtime",
            r"C:\x.exe|0x0|-",
            r"C:\x.exe|-|-",
            r"C:\x.dll|0x1|-",
            r"C:\x.exe|0x1",
            r"C:\x.exe|0x1|-|extra",
            r"C:\x.exe|0x1|-|off|more",
            // Looks like another path.
            r"C:\Windows \System32\audiodg.exe|0x1|-",
            r"C:\Windows.\System32\audiodg.exe|0x1|-",
            "C:\\a\u{202e}exe.txt.exe|0x1|-",
            "C:\\audio\u{200b}dg.exe|0x1|-",
            "C:\\Program\u{a0}Files\\x.exe|0x1|-",
        ];
        for line in bad {
            assert!(SystemRule::parse(line).is_err(), "accepted: {line}");
        }
        assert!(SystemRule::parse(r"C:\x.exe|0x1|-").is_ok());
        assert!(SystemRule::parse(r"C:\Program Files (x86)\Ünï 1.2\x y.exe|0x1|-").is_ok());
        assert_eq!(core_list(0xc001), "0, 14, 15");
    }

    #[test]
    fn status_round_trip_keeps_pipes_in_detail() {
        let s = RuleStatus { path: r"C:\a.exe".into(), state: State::Failed, detail: "a | b".into() };
        assert_eq!(RuleStatus::parse(&s.to_line()).unwrap(), s);
    }

    #[test]
    fn modes_round_trip_and_default_to_with_app() {
        for m in [Mode::WithApp, Mode::Always] {
            assert_eq!(Mode::parse(m.as_str()), Some(m));
        }
        assert_eq!(Mode::parse(" ALWAYS "), Some(Mode::Always));
        assert_eq!(Mode::parse("sometimes"), None);
        assert_eq!(Mode::default(), Mode::WithApp);
    }

    #[test]
    fn exit_codes_round_trip() {
        for code in 0..20 {
            if let Some(e) = Exit::from_code(code) {
                assert_eq!(e as u32, code);
            }
        }
    }
}
