//! Notification-area (tray) icon and its context menu.

use std::sync::Arc;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::config::Mode;

/// Something the user did in the tray, forwarded to the app.
#[derive(Debug, Clone)]
pub enum TrayCmd {
    Show,
    ToggleRules,
    ToggleAutostart,
    ToggleNotify,
    ToggleUpdateCheck,
    /// Open the window filtered to this exe.
    ShowRule(String),
    SetProfile(u32, Mode),
    Quit,
}

const ID_OPEN: &str = "open";
const ID_RULES: &str = "rules-enabled";
const ID_AUTOSTART: &str = "autostart";
const ID_NOTIFY: &str = "notify";
const ID_UPDATES: &str = "update-check";
const ID_QUIT: &str = "quit";
const RULE_PREFIX: &str = "rule:";
/// Followed by the profile's id, ":" and the mode's name.
const PROFILE_PREFIX: &str = "profile:";
const MODES: [(&str, &str, Mode); 3] =
    [("auto", "Automatic", Mode::Auto), ("on", "On", Mode::On), ("off", "Off", Mode::Off)];

fn parse_profile_id(id: &str) -> Option<TrayCmd> {
    let (profile, mode) = id.strip_prefix(PROFILE_PREFIX)?.split_once(':')?;
    let mode = MODES.iter().find(|m| m.0 == mode)?.2;
    Some(TrayCmd::SetProfile(profile.parse().ok()?, mode))
}

/// One line in the "Saved rules" submenu.
#[derive(Clone, PartialEq)]
pub struct RuleLine {
    pub exe: String,
    pub label: String,
}

/// One profile in the "Profiles" submenu.
#[derive(Clone, PartialEq)]
pub struct ProfileLine {
    pub id: u32,
    pub name: String,
    pub mode: Mode,
    /// On right now.
    pub on: bool,
}

pub struct Tray {
    _icon: TrayIcon,
    rules_enabled: CheckMenuItem,
    autostart: CheckMenuItem,
    notify: CheckMenuItem,
    updates: CheckMenuItem,
    /// The icon's id in Shell_NotifyIcon calls, found at startup (see
    /// `find_icon_id`); `None` if it couldn't be found.
    icon_id: Option<u32>,
    rules: Submenu,
    shown_rules: Vec<RuleLine>,
    profiles: Submenu,
    shown_profiles: Vec<ProfileLine>,
}

impl Tray {
    /// Must run on the UI thread: the tray's hidden window is pumped by
    /// GPUI's message loop.
    pub fn new(
        rules_enabled: bool,
        notify: bool,
        autostart: bool,
        update_check: bool,
        send: async_channel::Sender<TrayCmd>,
    ) -> Result<Self, String> {
        let open = MenuItem::with_id(ID_OPEN, "Open Affinity", true, None);
        let rules_enabled = CheckMenuItem::with_id(ID_RULES, "Apply saved rules", true, rules_enabled, None);
        let rules = Submenu::new("Saved rules", true);
        let profiles = Submenu::new("Profiles", true);
        let notify = CheckMenuItem::with_id(ID_NOTIFY, "Notify when rules apply", true, notify, None);
        let autostart = CheckMenuItem::with_id(ID_AUTOSTART, "Start with Windows", true, autostart, None);
        let updates = CheckMenuItem::with_id(ID_UPDATES, "Check for updates daily", true, update_check, None);
        let quit = MenuItem::with_id(ID_QUIT, "Quit", true, None);

        let menu = Menu::new();
        menu.append_items(&[
            &open,
            &PredefinedMenuItem::separator(),
            &rules_enabled,
            &rules,
            &profiles,
            &notify,
            &PredefinedMenuItem::separator(),
            &autostart,
            &updates,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .map_err(|e| e.to_string())?;

        // Resource 1 is the icon embedded by build.rs.
        let icon = Icon::from_resource(1, None).map_err(|e| e.to_string())?;
        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("Affinity")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| e.to_string())?;

        let tx = send.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let id = e.id.0.as_str();
            let cmd = match id {
                ID_OPEN => TrayCmd::Show,
                ID_RULES => TrayCmd::ToggleRules,
                ID_AUTOSTART => TrayCmd::ToggleAutostart,
                ID_NOTIFY => TrayCmd::ToggleNotify,
                ID_UPDATES => TrayCmd::ToggleUpdateCheck,
                ID_QUIT => TrayCmd::Quit,
                _ => match id.strip_prefix(RULE_PREFIX) {
                    Some(exe) => TrayCmd::ShowRule(exe.to_string()),
                    None => match parse_profile_id(id) {
                        Some(cmd) => cmd,
                        None => return,
                    },
                },
            };
            let _ = tx.try_send(cmd);
        })));
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            let open = match e {
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => true,
                TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => true,
                _ => false,
            };
            if open {
                let _ = send.try_send(TrayCmd::Show);
            }
        }));

        let icon_id = find_icon_id(tray.window_handle());
        if icon_id.is_none() {
            affinity_helper::log::write("couldn't find the tray icon's id; notifications won't show");
        }
        let mut this = Self {
            _icon: tray,
            rules_enabled,
            autostart,
            notify,
            updates,
            icon_id,
            rules,
            shown_rules: Vec::new(),
            profiles,
            shown_profiles: Vec::new(),
        };
        this.set_rules(Vec::new());
        this.set_profiles(Vec::new());
        Ok(this)
    }

    /// Rebuild the profiles submenu, only when its contents changed. Each
    /// profile is a submenu of its own: Automatic, On, Off.
    pub fn set_profiles(&mut self, lines: Vec<ProfileLine>) {
        if lines == self.shown_profiles && !self.profiles.items().is_empty() {
            return;
        }
        while self.profiles.remove_at(0).is_some() {}
        if lines.is_empty() {
            let _ = self.profiles.append(&MenuItem::new("No profiles", false, None));
        }
        for line in &lines {
            let name = line.name.replace('&', "&&");
            let menu = Submenu::new(format!("{name}  ·  {}", if line.on { "on" } else { "off" }), true);
            for (id, label, mode) in MODES {
                let id = format!("{PROFILE_PREFIX}{}:{id}", line.id);
                let _ = menu.append(&CheckMenuItem::with_id(id, label, true, line.mode == mode, None));
            }
            let _ = self.profiles.append(&menu);
        }
        self.shown_profiles = lines;
    }

    /// Show a Windows notification from the tray icon (Windows 10 and 11
    /// show tray balloons as ordinary notifications, named after the exe's
    /// FileDescription). Silent, and held back during Do Not Disturb.
    pub fn notify(&self, title: &str, text: &str) -> Result<(), String> {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Shell::{
            NIF_INFO, NIIF_NONE, NIIF_NOSOUND, NIIF_RESPECT_QUIET_TIME, NIM_MODIFY, NOTIFYICONDATAW,
            Shell_NotifyIconW,
        };
        fn fill<const N: usize>(dst: &mut [u16; N], s: &str) {
            for (d, c) in dst.iter_mut().take(N - 1).zip(s.encode_utf16()) {
                *d = c;
            }
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: HWND(self._icon.window_handle()),
            uID: self.icon_id.ok_or("couldn't find the tray icon")?,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_NONE | NIIF_NOSOUND | NIIF_RESPECT_QUIET_TIME,
            ..Default::default()
        };
        fill(&mut nid.szInfoTitle, title);
        fill(&mut nid.szInfo, text);
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool() {
            Ok(())
        } else {
            Err("Windows didn't accept the notification".into())
        }
    }

    pub fn set_checks(&self, rules_enabled: bool, notify: bool, autostart: bool, update_check: bool) {
        // Windows toggles the check itself on click; re-assert the real state.
        self.rules_enabled.set_checked(rules_enabled);
        self.autostart.set_checked(autostart);
        self.notify.set_checked(notify);
        self.updates.set_checked(update_check);
    }

    /// Rebuild the rules submenu, only when its contents actually changed.
    pub fn set_rules(&mut self, lines: Vec<RuleLine>) {
        if lines == self.shown_rules && !self.rules.items().is_empty() {
            return;
        }
        while self.rules.remove_at(0).is_some() {}
        if lines.is_empty() {
            let _ = self.rules.append(&MenuItem::new("No saved rules", false, None));
        }
        for line in &lines {
            let item = MenuItem::with_id(format!("{RULE_PREFIX}{}", line.exe), line.label.replace('&', "&&"), true, None);
            let _ = self.rules.append(&item);
        }
        self.rules.set_text(format!("Saved rules ({})", lines.len()));
        self.shown_rules = lines;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_profile_menu_ids() {
        assert!(matches!(parse_profile_id("profile:12:on"), Some(TrayCmd::SetProfile(12, Mode::On))));
        assert!(matches!(parse_profile_id("profile:1:auto"), Some(TrayCmd::SetProfile(1, Mode::Auto))));
        for bad in ["profile:1", "profile:x:on", "profile:1:maybe", "rule:1:on"] {
            assert!(parse_profile_id(bad).is_none(), "{bad}");
        }
    }
}

/// tray-icon doesn't expose the id it registered the icon under, and its
/// numbering is internal (it starts at 1 but also uses the counter for
/// names). Each icon has its own window, so ask Windows: a modify that
/// changes nothing succeeds only for the id that window really has.
fn find_icon_id(hwnd: *mut std::ffi::c_void) -> Option<u32> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{NIM_MODIFY, NOTIFY_ICON_DATA_FLAGS, NOTIFYICONDATAW, Shell_NotifyIconW};
    (1..=64).find(|&id| {
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: HWND(hwnd),
            uID: id,
            uFlags: NOTIFY_ICON_DATA_FLAGS(0),
            ..Default::default()
        };
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool()
    })
}
