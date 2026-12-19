//! Notification-area (tray) icon and its context menu.

use std::sync::Arc;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// Something the user did in the tray, forwarded to the app.
#[derive(Debug, Clone)]
pub enum TrayCmd {
    Show,
    ToggleRules,
    ToggleAutostart,
    /// Open the window filtered to this exe.
    ShowRule(String),
    Quit,
}

const ID_OPEN: &str = "open";
const ID_RULES: &str = "rules-enabled";
const ID_AUTOSTART: &str = "autostart";
const ID_QUIT: &str = "quit";
const RULE_PREFIX: &str = "rule:";

/// One line in the "Saved rules" submenu.
#[derive(Clone, PartialEq)]
pub struct RuleLine {
    pub exe: String,
    pub label: String,
}

pub struct Tray {
    _icon: TrayIcon,
    rules_enabled: CheckMenuItem,
    autostart: CheckMenuItem,
    rules: Submenu,
    shown_rules: Vec<RuleLine>,
}

impl Tray {
    /// Must run on the UI thread: the tray's hidden window is pumped by
    /// GPUI's message loop.
    pub fn new(
        rules_enabled: bool,
        autostart: bool,
        send: async_channel::Sender<TrayCmd>,
    ) -> Result<Self, String> {
        let open = MenuItem::with_id(ID_OPEN, "Open Affinity", true, None);
        let rules_enabled = CheckMenuItem::with_id(ID_RULES, "Apply saved rules", true, rules_enabled, None);
        let rules = Submenu::new("Saved rules", true);
        let autostart = CheckMenuItem::with_id(ID_AUTOSTART, "Start with Windows", true, autostart, None);
        let quit = MenuItem::with_id(ID_QUIT, "Quit", true, None);

        let menu = Menu::new();
        menu.append_items(&[
            &open,
            &PredefinedMenuItem::separator(),
            &rules_enabled,
            &rules,
            &PredefinedMenuItem::separator(),
            &autostart,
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
                ID_QUIT => TrayCmd::Quit,
                _ => match id.strip_prefix(RULE_PREFIX) {
                    Some(exe) => TrayCmd::ShowRule(exe.to_string()),
                    None => return,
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

        let mut this = Self { _icon: tray, rules_enabled, autostart, rules, shown_rules: Vec::new() };
        this.set_rules(Vec::new());
        Ok(this)
    }

    pub fn set_checks(&self, rules_enabled: bool, autostart: bool) {
        // Windows toggles the check itself on click; re-assert the real state.
        self.rules_enabled.set_checked(rules_enabled);
        self.autostart.set_checked(autostart);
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
