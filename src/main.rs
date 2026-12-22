#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod config;
mod family;
mod load;
mod proc;
mod profile_ui;
mod profiles;
mod rules;
mod transfer;
mod transfer_ui;
mod tray;
mod update;
mod win;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, Bounds, Context, Div, ElementInputHandler, EntityInputHandler, FocusHandle, Hsla,
    KeyDownEvent, MouseButton, MouseMoveEvent, Pixels, Point, ScrollHandle, SharedString, Stateful, TitlebarOptions,
    ScrollStrategy, UTF16Selection, UniformListScrollHandle, Window,
    WindowBounds, WindowOptions, canvas, div, prelude::*, px, rgb, rgba, size, uniform_list,
};

use affinity_helper as sys;
use about::AboutTab;
use config::{Config, DEFAULT_PROFILE, Front, Power, Rule, rule_key, split_key};
use family::Family;
use proc::{ApplyError, Priority, ProcInfo, format_mask};
use profile_ui::Field;
use profiles::Activity;
use rules::{ProcKey, Sets, Target};
use transfer_ui::Import;
use tray::{ProfileLine, RuleLine, Tray, TrayCmd};
use win::Hwnd;

const REFRESH: Duration = Duration::from_secs(2);
/// How long the pointer rests on a core before its load tooltip shows.
const CORE_TIP_DELAY: Duration = Duration::from_millis(250);

// Process list column widths.
const COL_PID: f32 = 56.;
const COL_CPU: f32 = 56.;
const COL_MEM: f32 = 76.;
const COL_PRIORITY: f32 = 96.;
const COL_CORES: f32 = 84.;

/// CPU time used over `elapsed`, as a percentage of the whole machine.
fn cpu_percent(cpu_time: u64, elapsed: Duration, cpus: u32) -> Option<f32> {
    let secs = elapsed.as_secs_f64();
    (secs > 0.0).then(|| (cpu_time as f64 / 1e7 / secs / f64::from(cpus.max(1)) * 100.0).clamp(0.0, 100.0) as f32)
}

/// "0%", "0.4%", "12%": one decimal place below 10%, like Task Manager.
fn format_cpu(percent: f32) -> String {
    if percent < 0.05 {
        "0%".into()
    } else if percent < 10.0 {
        format!("{percent:.1}%")
    } else {
        format!("{percent:.0}%")
    }
}

/// "840 KB", "12.5 MB", "310 MB", "1.24 GB".
fn format_bytes(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b < KB * KB {
        format!("{:.0} KB", b / KB)
    } else if b < KB * KB * 100.0 {
        format!("{:.1} MB", b / KB / KB)
    } else if b < KB * KB * KB {
        format!("{:.0} MB", b / KB / KB)
    } else {
        format!("{:.2} GB", b / KB / KB / KB)
    }
}

/// CPU and memory figures for one process, worked out from two samples.
struct Stat {
    /// With the PID, identifies the process (PIDs get reused).
    started: u64,
    cpu_time: u64,
    at: Instant,
    /// Share of the whole machine over the last pass, in percent. `None`
    /// until there are two samples.
    cpu: Option<f32>,
    /// Smoothed `cpu`, for sorting, so the list doesn't jump every pass.
    avg: f32,
    memory: Option<usize>,
}

/// Which column the process list is sorted by.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Name,
    Pid,
    Cpu,
    Memory,
    Priority,
}

/// A process that a saved rule applies to.
struct Managed {
    exe: String,
    /// The rule's key (`config::rule_key`).
    rule: String,
    /// The rule as it was when last applied, to notice when it's edited.
    saved: Rule,
    /// What the rule wants, as last applied. Changes with the rule, and when
    /// the program's window comes to the front or leaves it.
    target: Target,
    /// When `target` was last applied. A snapshot from before that still has
    /// the old settings, which isn't drift.
    changed: Instant,
    /// Its settings before any rule changed it, put back when rules are
    /// turned off or the rule goes. `None` if no rule has changed it.
    original: Option<(Option<usize>, Option<Priority>)>,
    state: Hold,
    drifts: sys::drift::DriftLog,
}

impl Managed {
    /// What to apply so the process goes from its current target to this one
    /// (see `Target::change_from`).
    fn change_to(&self, target: Target, system_mask: usize) -> Target {
        match (&self.state, self.original) {
            (Hold::Applied, Some(original)) => target.change_from(self.target, original, system_mask),
            _ => target,
        }
    }
}

/// A process a rule was just applied to for the first time.
struct NewlyApplied {
    key: ProcKey,
    exe: String,
    /// For the notification: "game.exe: cores 0-3, High".
    text: String,
}

/// Where a managed process stands. Anything but `Applied` is left alone
/// until the process restarts or its rule changes.
enum Hold {
    /// The rule is applied, and put back if something changes it.
    Applied,
    /// Windows refused the change.
    Failed(ApplyError),
    /// Something else kept changing it, so re-applying stopped.
    GaveUp(String),
    /// Changed by hand with Apply.
    Paused,
}

/// Put a process back as it was before its rule: each setting the rule set
/// returns to what it had, or to Windows' default (all cores, Normal) if it
/// already had the rule's value then, e.g. left over from an earlier
/// session (`sys::restore_value`). The settings it now has, or `None` if
/// there was nothing to restore or Windows refused.
fn restore(pid: u32, m: &Managed, system_mask: usize) -> Option<(Option<usize>, Option<Priority>)> {
    let (Hold::Applied, Some((before_affinity, before_priority))) = (&m.state, m.original) else { return None };
    let affinity = sys::restore_value(m.target.affinity, before_affinity, system_mask);
    let priority = sys::restore_value(m.target.priority, before_priority, Priority::Normal);
    if affinity.is_none() && priority.is_none() {
        return None;
    }
    match proc::apply(pid, affinity, priority) {
        Ok(()) => {
            sys::log::write(&format!(
                "restored: {} (pid {pid}): {}",
                m.exe,
                describe(affinity, priority, system_mask)
            ));
            Some((affinity, priority))
        }
        Err(e) => {
            sys::log::write(&format!("restore failed: {} (pid {pid}): {e}", m.exe));
            None
        }
    }
}

// Palette
const BG: u32 = 0x1b1c1f;
const PANEL: u32 = 0x232428;
const SURFACE: u32 = 0x2c2e33;
const HOVER: u32 = 0x34363c;
const BORDER: u32 = 0x36383e;
const SELECTED: u32 = 0x2f3f5e;
const ACCENT: u32 = 0x4c8dff;
const TEXT: u32 = 0xe8e9eb;
const MUTED: u32 = 0x8e939b;
const ERROR: u32 = 0xff7373;
const OK: u32 = 0x5fd38d;
const WARN: u32 = 0xe0b25c;
const ADMIN_BG: u32 = 0x4a3a1a;
const ADMIN_TEXT: u32 = 0xffc861;

struct Status {
    text: SharedString,
    error: bool,
}

/// The right-click menu on a process, a saved rule or a system rule: the
/// saved rule it.s for (`key`), the system rule (`system`, by path), what to
/// call it, and where it opened. Both are `None` for a process without rules.
/// `parent` is the process a child process got its saved rule from.
struct RuleMenu {
    key: Option<String>,
    system: Option<String>,
    parent: Option<ProcKey>,
    name: String,
    at: Point<Pixels>,
}

/// A scrollbar thumb being dragged: which pane, and where on the thumb it
/// was grabbed (pixels from the thumb's top).
struct ScrollDrag {
    handle: ScrollHandle,
    grab: f32,
}

/// Where a pane's scrollbar thumb goes, in pixels from the top of the pane:
/// `(top, height)`. `None` when everything fits and nothing scrolls.
fn thumb_geometry(view: f32, max: f32, offset: f32) -> Option<(f32, f32)> {
    if view <= 0. || max <= 0.5 {
        return None;
    }
    let height = (view * view / (view + max)).clamp(24_f32.min(view), view);
    let top = (view - height) * (-offset / max).clamp(0., 1.);
    Some((top, height))
}

/// The scroll offset that puts the thumb's top at `top` (inverse of
/// `thumb_geometry`).
fn offset_for_thumb(view: f32, max: f32, height: f32, top: f32) -> f32 {
    let travel = view - height;
    if travel <= 0. {
        return 0.;
    }
    -(top.clamp(0., travel) / travel) * max
}

/// A plain text tooltip box.
fn tip_box(text: String) -> Div {
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(SURFACE))
        .text_xs()
        .text_color(rgb(TEXT))
        .whitespace_nowrap()
        .child(text)
}

struct AffinityApp {
    focus: FocusHandle,
    procs: Vec<ProcInfo>,
    /// Indices into `procs` that match the filter.
    visible: Vec<usize>,
    filter: String,
    /// What typed text goes into.
    typing: Field,
    /// Byte range of that text that an IME is still composing.
    marked: Option<Range<usize>>,
    system_mask: usize,

    selected: Option<(u32, String)>,
    edit_mask: usize,
    edit_priority: Option<Priority>,
    /// Rule editor: the pickers show the "while in front" settings. The
    /// normal ones wait in `edit_normal` meanwhile.
    edit_in_front: bool,
    edit_normal: (usize, Option<Priority>),
    /// Rule editor: the "while in front" settings; `None` parts are the same
    /// as the normal ones.
    edit_front: (Option<usize>, Option<Priority>),
    /// Rule editor: the rule's power condition.
    edit_power: Power,
    /// Rule editor: also apply to child processes.
    edit_children: bool,
    /// Rule editor: the profile the rule is saved in.
    edit_profile: u32,
    /// The profile "Apply & remember" saves in.
    save_to: u32,
    /// The profile open in the detail panel, if any.
    profile_open: Option<u32>,
    /// The next click in the process list picks a program that turns the
    /// open profile on.
    picking: bool,
    /// Delete was pressed on the open profile; it takes a second press.
    confirm_delete: bool,
    /// Full exe path of the selected process, if Windows reveals it.
    selected_path: Option<String>,
    /// Whether Affinity itself may change the selected process.
    selected_writable: bool,

    config: Config,
    /// Which profiles are on.
    activity: Activity,
    /// Profiles that went on (`true`) or off in the last pass.
    profile_changes: Vec<(String, bool)>,
    /// Processes a saved rule applies to. Empty while rules are off.
    managed: HashMap<ProcKey, Managed>,
    /// The key of the rule matching each running process, by PID, whether
    /// or not rules are on.
    matches: HashMap<u32, String>,
    /// The ones in `matches` with no rule of their own, which got it from
    /// the program that started them: that program's process, by their PID.
    /// It may have exited.
    from_parent: HashMap<u32, ProcKey>,
    /// Which process started which.
    family: Family,
    /// The key of the rule whose program is in the foreground, if any.
    front_rule: Option<String>,
    /// The PC runs on battery, as of the last pass.
    on_battery: bool,
    /// When the latest process snapshot was started.
    poll_started: Instant,
    /// Full paths of processes a path rule might match, looked up once.
    paths: HashMap<ProcKey, Option<String>>,
    /// "Apply & remember" saves a rule for the selected process's full path
    /// rather than its exe name.
    match_path: bool,
    /// The key of the saved rule open in the detail panel, if any.
    editing: Option<String>,
    /// The process whose details the editor goes back to when it closes.
    edit_return: Option<u32>,
    /// Running as administrator.
    elevated: bool,
    autostart: bool,
    /// The optional system helper, as last read from the registry.
    helper: sys::HelperState,
    /// A UAC prompt, or the helper command it started, is in progress.
    helper_busy: bool,
    /// With the helper set to run only while Affinity runs: when Affinity
    /// last started its service, and the error if that failed.
    helper_start: Option<(std::time::Instant, Option<String>)>,
    /// Rate limits for rule notifications.
    notes: Notes,
    /// Applied process count per system rule (lower-case path), to notify
    /// when one goes up. `None` until the first read, so rules already
    /// applied at startup aren't announced.
    system_applied: Option<HashMap<String, u32>>,
    /// A newer release found by the update check, until installed or
    /// dismissed.
    update: Option<update::Release>,
    /// An update check or download is running.
    update_busy: bool,
    /// Show only processes that a saved or system rule matches.
    rules_only: bool,
    /// CPU and memory per PID, only while the window is showing.
    stats: HashMap<u32, Stat>,
    /// Load of each core (0 to 1), indexed like mask bits; empty while hidden.
    core_load: Vec<f32>,
    /// Logical processors on the machine, for CPU percentages.
    cpu_count: u32,
    sort_by: SortBy,
    /// Scroll positions of the process list and the detail panel, for
    /// their scrollbars.
    list_scroll: UniformListScrollHandle,
    detail_scroll: ScrollHandle,
    /// A scrollbar thumb being dragged.
    scroll_drag: Option<ScrollDrag>,
    /// The core button under the pointer and where the pointer is, for the
    /// load tooltip that follows it.
    core_hover: Option<(usize, Point<Pixels>)>,
    /// Set when a core button saw the current mouse move, so the window can
    /// tell the pointer has left every core (even one that's gone).
    core_hover_seen: bool,
    /// When the pointer came onto the cores; the tooltip shows once it has
    /// rested there for `CORE_TIP_DELAY`.
    core_tip_since: Option<Instant>,
    /// When a showing tooltip was last hidden by leaving the cores, so
    /// crossing the gap to the next core doesn't restart the delay.
    core_tip_left: Option<Instant>,
    /// The open right-click menu, if any.
    rule_menu: Option<RuleMenu>,
    /// Show the one-time question about daily update checks (first start).
    ask_updates: bool,
    status: Option<Status>,

    hwnd: Option<Hwnd>,
    window: Option<AnyWindowHandle>,
    /// False until GPUI has applied the initial window placement.
    placed: bool,
    tray: Option<Tray>,

    menu_open: bool,
    about: Option<AboutTab>,
    /// An import waiting for confirmation, over everything else.
    import: Option<Import>,
    /// Expanded group in the third-party licenses list.
    about_expanded: Option<usize>,
}

impl AffinityApp {
    fn new(show_signal: win::ShowSignal, elevated: bool, cx: &mut Context<Self>) -> Self {
        let system_mask = proc::system_mask();
        let mut config = Config::load();
        // First start: ask about update checks once, on this run only. "Off"
        // is saved straight away, so ignoring the question doesn't bring it
        // back next time; the answer (or the menus) can turn checks on.
        let ask_updates = config.update_check.is_none();
        if ask_updates {
            config.update_check = Some(false);
            match config.save() {
                Ok(()) => sys::log::write("first start: asking about daily update checks (saved as off until answered)"),
                Err(e) => sys::log::write(&format!("couldn't save the update check setting: {e}")),
            }
        }
        let autostart = config::autostart_enabled();

        // Tray menu events arrive on the UI thread's message loop; forward
        // them into the app through a channel.
        let (tx, rx) = async_channel::unbounded::<TrayCmd>();
        // A second launch of the exe signals us to show the window.
        let show_tx = tx.clone();
        std::thread::spawn(move || {
            while show_signal.wait() {
                sys::log::write("a second launch asked this copy to show its window");
                if show_tx.send_blocking(TrayCmd::Show).is_err() {
                    break;
                }
            }
        });
        let tray = match Tray::new(config.rules_enabled, config.notify_rules, autostart, config.update_check == Some(true), tx) {
            Ok(t) => Some(t),
            Err(e) => {
                eprintln!("tray icon unavailable: {e}");
                None
            }
        };
        cx.spawn(async move |this, cx| {
            while let Ok(cmd) = rx.recv().await {
                if this.update(cx, |this, cx| this.on_tray(cmd, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // "While in front" settings follow the foreground window at once;
        // without the hook, the 2-second pass still catches up.
        let (tx, rx) = async_channel::bounded::<()>(1);
        if !win::watch_foreground(tx) {
            sys::log::write("no foreground window events; checking every 2 seconds instead");
        }
        cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.foreground_changed(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        let mut this = Self {
            focus: cx.focus_handle(),
            procs: Vec::new(),
            visible: Vec::new(),
            filter: String::new(),
            typing: Field::Filter,
            marked: None,
            system_mask,
            selected: None,
            edit_mask: system_mask,
            edit_priority: None,
            edit_in_front: false,
            edit_normal: (system_mask, None),
            edit_front: (None, None),
            edit_power: Power::Always,
            edit_children: false,
            edit_profile: DEFAULT_PROFILE,
            save_to: DEFAULT_PROFILE,
            profile_open: None,
            picking: false,
            confirm_delete: false,
            selected_path: None,
            selected_writable: true,
            config,
            activity: Activity::default(),
            profile_changes: Vec::new(),
            managed: HashMap::new(),
            matches: HashMap::new(),
            from_parent: HashMap::new(),
            family: Family::default(),
            front_rule: None,
            on_battery: false,
            poll_started: Instant::now(),
            paths: HashMap::new(),
            match_path: false,
            editing: None,
            edit_return: None,
            elevated,
            autostart,
            helper: sys::HelperState::read(),
            helper_busy: false,
            helper_start: None,
            notes: Notes::default(),
            system_applied: None,
            update: None,
            update_busy: false,
            rules_only: false,
            stats: HashMap::new(),
            core_load: Vec::new(),
            cpu_count: proc::processor_count(),
            sort_by: SortBy::Name,
            list_scroll: UniformListScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            scroll_drag: None,
            core_hover: None,
            core_hover_seen: false,
            core_tip_since: None,
            core_tip_left: None,
            rule_menu: None,
            ask_updates,
            status: None,
            hwnd: None,
            window: None,
            placed: false,
            tray,
            menu_open: false,
            about: None,
            import: None,
            about_expanded: None,
        };
        this.refresh_helper();
        this.ingest(proc::list_processes(true), cx);

        // Daily update check, if it's turned on: shortly after startup, then
        // the timer looks again every hour.
        cx.spawn(async move |this, cx| {
            let mut wait = Duration::from_secs(15);
            loop {
                cx.background_executor().timer(wait).await;
                wait = Duration::from_secs(60 * 60);
                if this.update(cx, |this, cx| this.check_if_due(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Poll the process table off the UI thread. CPU, memory and per-core
        // load are only read while the window is showing.
        cx.spawn(async move |this, cx| {
            let mut cores = load::CoreLoad::open();
            loop {
                cx.background_executor().timer(REFRESH).await;
                let started = this.update(cx, |this, _| {
                    this.poll_started = Instant::now();
                    this.window_shown()
                });
                let Ok(shown) = started else { break };
                let (procs, loads, back) = cx
                    .background_executor()
                    .spawn(async move {
                        let mut cores = cores;
                        let loads = match cores.as_mut() {
                            Some(c) if shown => c.sample(),
                            Some(c) => {
                                c.pause();
                                Vec::new()
                            }
                            None => Vec::new(),
                        };
                        (proc::list_processes(shown), loads, cores)
                    })
                    .await;
                cores = back;
                let updated = this.update(cx, |this, cx| {
                    this.core_load = loads;
                    this.ingest(procs, cx)
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        this
    }

    /// Take a fresh process snapshot: enforce rules on new PIDs, refilter.
    fn ingest(&mut self, procs: Vec<ProcInfo>, cx: &mut Context<Self>) {
        self.helper = sys::HelperState::read();
        self.maybe_start_helper(cx);
        let live: HashSet<ProcKey> = procs.iter().map(key_of).collect();
        self.managed.retain(|k, _| live.contains(k));
        self.paths.retain(|k, _| live.contains(k));
        let live: HashSet<u32> = procs.iter().map(|p| p.pid).collect();

        // Not on the first pass: rules applied to what was already running
        // at startup (or when rules are turned back on) aren't news.
        // Nor is a rule that starts applying to a program that was already
        // running, such as one for battery power when the PC is unplugged.
        let announce = !self.procs.is_empty();
        let known: HashSet<ProcKey> = self.procs.iter().map(key_of).collect();
        let mut procs = procs;
        let applied_now = self.enforce_on(&mut procs);
        if announce {
            if self.config.rules_enabled {
                for (name, on) in std::mem::take(&mut self.profile_changes) {
                    let text = format!("The profile {name} is now {}", if on { "on" } else { "off" });
                    self.notify_rule("Profile switched", &name, text);
                }
            }
            for a in applied_now.into_iter().filter(|a| !known.contains(&a.key)) {
                self.notify_rule("Rule applied", &a.exe, a.text);
            }
        }
        self.notify_system_rules();
        self.update_stats(&procs);
        self.procs = procs;
        if let Some((pid, _)) = &self.selected {
            if !live.contains(pid) {
                self.selected = None;
            }
        }
        self.refilter();
        self.sync_tray();
        // No need to repaint a window that's hidden in the tray.
        if self.hwnd.is_none_or(|h| h.is_visible()) {
            cx.notify();
        }
    }

    /// The window is open (not hidden in the tray). True before it exists.
    fn window_shown(&self) -> bool {
        self.hwnd.is_none_or(|h| h.is_visible())
    }

    /// Turn this pass's CPU times into percentages, against the last pass.
    fn update_stats(&mut self, procs: &[ProcInfo]) {
        let now = Instant::now();
        let mut stats = HashMap::with_capacity(procs.len());
        for p in procs {
            let Some(u) = p.usage else { continue };
            let prev = self.stats.get(&p.pid).filter(|s| s.started == p.started);
            let cpu = prev.and_then(|s| cpu_percent(u.cpu_time - s.cpu_time.min(u.cpu_time), now - s.at, self.cpu_count));
            let avg = match (cpu, prev.and_then(|s| s.cpu.map(|_| s.avg))) {
                (Some(c), Some(avg)) => avg * 0.6 + c * 0.4,
                (Some(c), None) => c,
                (None, _) => 0.0,
            };
            stats.insert(p.pid, Stat { started: p.started, cpu_time: u.cpu_time, at: now, cpu, avg, memory: u.memory });
        }
        self.stats = stats;
    }

    fn set_sort(&mut self, by: SortBy, cx: &mut Context<Self>) {
        self.sort_by = by;
        self.refilter();
        cx.notify();
    }

    /// Match every process to its rule, look at what the rules' conditions
    /// depend on (the foreground window, the power source), and bring each
    /// process in line. Returns the processes a rule was newly applied to.
    fn enforce_on(&mut self, procs: &mut [ProcInfo]) -> Vec<NewlyApplied> {
        self.matches.clear();
        self.from_parent.clear();
        self.family.update(procs);
        for p in procs.iter().filter(|p| rules::any_wants_path(&self.config, &p.name)) {
            let path = self.paths.entry(key_of(p)).or_insert_with(|| proc::image_path(p.pid));
            if let Some(path) = path {
                self.family.set_path(key_of(p), path);
            }
        }
        self.on_battery = win::on_battery();
        self.update_profiles(procs);
        let sets = Sets::new(&self.config, &self.activity, self.on_battery);
        for p in procs.iter() {
            let path = self.paths.get(&key_of(p)).and_then(|p| p.as_deref());
            if let Some(found) = sets.find(&p.name, path) {
                self.matches.insert(p.pid, found.key());
            }
        }
        // A process without a rule of its own can get one from what started
        // it. Only now, because that needs every path recorded.
        for p in procs.iter() {
            if self.matches.contains_key(&p.pid) {
                continue;
            }
            if let Some((parent, found)) = self.family.rule_from_parent(key_of(p), &sets) {
                self.from_parent.insert(p.pid, parent);
                self.matches.insert(p.pid, found.key());
            }
        }
        self.front_rule = self.foreground_rule();
        let mut applied = Vec::new();
        for p in procs.iter_mut() {
            self.enforce(p, &mut applied);
        }
        applied
    }

    /// The key of the rule matching the program in the foreground.
    fn foreground_rule(&self) -> Option<String> {
        win::foreground_pid().and_then(|pid| self.matches.get(&pid).cloned())
    }

    /// Another window came to the front: switch the rules of the program
    /// that left the front and the one that came to it, without waiting for
    /// the next pass.
    fn foreground_changed(&mut self, cx: &mut Context<Self>) {
        let has_front = |r: &Rule| r.enabled && r.front.is_some();
        if !self.config.rules_enabled || !self.config.rule_sets().any(|(_, rules)| rules.iter().any(has_front)) {
            return;
        }
        let now = self.foreground_rule();
        if now == self.front_rule {
            return;
        }
        let before = std::mem::replace(&mut self.front_rule, now.clone());
        let switched: Vec<String> =
            [before, now].into_iter().flatten().filter(|k| self.config.rule(k).is_some_and(has_front)).collect();
        if switched.is_empty() {
            return;
        }
        let mut procs = std::mem::take(&mut self.procs);
        let mut applied = Vec::new();
        for p in procs.iter_mut() {
            if self.matches.get(&p.pid).is_some_and(|k| switched.contains(k)) {
                self.enforce(p, &mut applied);
            }
        }
        self.procs = procs;
        if self.window_shown() {
            cx.notify();
        }
    }

    /// Bring one process in line with its rule: apply it to a new process,
    /// apply it again if the rule changed, its window came to or left the
    /// front, or something else changed the process, or put the process back
    /// once no rule applies.
    fn enforce(&mut self, p: &mut ProcInfo, applied_now: &mut Vec<NewlyApplied>) {
        if !self.config.rules_enabled {
            return;
        }
        let key = key_of(p);
        // A turned-off rule still matches (so a name rule doesn't take over
        // from a turned-off path rule) but applies nothing. The same goes
        // for a rule waiting for its power source.
        let rule_key = self.matches.get(&p.pid).cloned().unwrap_or_default();
        let rule = self.config.rule(&rule_key).filter(|r| r.enabled).cloned();
        let waiting = rule.as_ref().is_some_and(|r| !r.power.met(self.on_battery));
        let Some(rule) = rule.filter(|_| !waiting) else {
            // While waiting, remember which processes the rule leaves alone
            // (changed by hand, or refused), so it still does afterwards.
            if waiting && self.managed.get(&key).is_some_and(|m| !matches!(m.state, Hold::Applied)) {
                return;
            }
            if let Some(m) = self.managed.remove(&key) {
                if let Some((affinity, priority)) = restore(p.pid, &m, self.system_mask) {
                    p.affinity = affinity.or(p.affinity);
                    p.priority = priority.or(p.priority);
                }
            }
            return;
        };
        let in_front = self.front_rule.as_ref() == Some(&rule_key);
        let target = Target::of(&rule, in_front, self.system_mask);

        // Same rule as last pass: only switch it between its normal and its
        // "while in front" settings, or put it back if something changed it.
        if let Some(m) = self.managed.get_mut(&key).filter(|m| m.saved == rule && m.rule == rule_key) {
            if !matches!(m.state, Hold::Applied) {
                return;
            }
            if m.target != target {
                let change = m.change_to(target, self.system_mask);
                match proc::apply(p.pid, change.affinity, change.priority) {
                    Ok(()) => {
                        p.affinity = change.affinity.or(p.affinity);
                        p.priority = change.priority.or(p.priority);
                        m.target = target;
                        m.changed = Instant::now();
                    }
                    Err(e) => {
                        let place = if in_front { "in front" } else { "no longer in front" };
                        sys::log::write(&format!("rule failed: {} (pid {}), {place}: {e}", p.name, p.pid));
                        m.state = Hold::Failed(e);
                    }
                }
                return;
            }
            if m.changed > self.poll_started {
                // The snapshot may predate the last switch.
                p.affinity = target.affinity.or(p.affinity);
                p.priority = target.priority.or(p.priority);
                return;
            }
            let Some(how) = rules::drift(target, p.affinity, p.priority, self.elevated, self.system_mask) else { return };
            if m.drifts.too_many(Instant::now()) {
                let why = sys::drift::gave_up(&how);
                sys::log::write(&format!("rule stopped: {} (pid {}): {why}", p.name, p.pid));
                m.state = Hold::GaveUp(why);
                return;
            }
            match proc::apply(p.pid, target.affinity, target.priority) {
                Ok(()) => {
                    sys::log::write(&format!("rule re-applied: {} (pid {}): it had {how}", p.name, p.pid));
                    p.affinity = target.affinity.or(p.affinity);
                    p.priority = target.priority.or(p.priority);
                }
                Err(e) => {
                    sys::log::write(&format!("rule re-apply failed: {} (pid {}): {e}", p.name, p.pid));
                    m.state = Hold::Failed(e);
                }
            }
            return;
        }

        // A new process, or its rule changed. Keep what it had before any
        // rule touched it. A failure is recorded too, so a protected process
        // isn't retried every pass.
        // A setting the rule no longer has goes back to that too.
        let earlier = self.managed.get(&key).map(|m| m.original);
        let change = self.managed.get(&key).map_or(target, |m| m.change_to(target, self.system_mask));
        let what = describe(target.affinity, target.priority, self.system_mask);
        let (state, original) = match proc::apply(p.pid, change.affinity, change.priority) {
            Ok(()) => {
                // Child processes come and go too often to announce.
                let child = self.from_parent.contains_key(&p.pid);
                let mut via = if child { format!(", child process of {}", rule.exe) } else { String::new() };
                let profile = split_key(&rule_key).0;
                if profile != DEFAULT_PROFILE {
                    via += &format!(", profile {}", self.config.profile_label(profile));
                }
                sys::log::write(&format!("rule applied: {} (pid {}{via}): {what}", p.name, p.pid));
                if earlier.is_none() && !child {
                    applied_now.push(NewlyApplied { key, exe: p.name.clone(), text: format!("{}: {what}", p.name) });
                }
                let original =
                    earlier.flatten().unwrap_or_else(|| rules::before(&rule, p.affinity, p.priority, self.system_mask));
                p.affinity = change.affinity.or(p.affinity);
                p.priority = change.priority.or(p.priority);
                (Hold::Applied, Some(original))
            }
            Err(e) => {
                sys::log::write(&format!("rule failed: {} (pid {}): {e}", p.name, p.pid));
                (Hold::Failed(e), earlier.flatten())
            }
        };
        self.managed.insert(
            key,
            Managed {
                exe: p.name.clone(),
                rule: rule_key,
                saved: rule,
                target,
                changed: Instant::now(),
                original,
                state,
                drifts: Default::default(),
            },
        );
    }

    fn set_rules_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        sys::log::write(if enabled { "saved rules turned on" } else { "saved rules turned off; restoring the processes they changed" });
        self.config.rules_enabled = enabled;
        if enabled {
            self.managed.clear();
            let procs = std::mem::take(&mut self.procs);
            self.ingest(procs, cx);
            self.set_status("Saved rules are on", false);
        } else {
            let restored = self.restore_where(|_| true);
            self.set_status(format!("Saved rules are off ({restored} process(es) restored)"), false);
        }
        if let Err(e) = self.config.save() {
            self.set_status(format!("Couldn't save setting: {e}"), true);
        }
        self.sync_tray();
        cx.notify();
    }

    /// Put back, and stop managing, the processes whose rule key passes
    /// `which`. Returns how many were restored.
    fn restore_where(&mut self, which: impl Fn(&str) -> bool) -> usize {
        let keys: Vec<ProcKey> = self.managed.iter().filter(|(_, m)| which(&m.rule)).map(|(k, _)| *k).collect();
        let mut restored = 0;
        for k in keys {
            let Some(m) = self.managed.remove(&k) else { continue };
            if let Some((affinity, priority)) = restore(k.pid, &m, self.system_mask) {
                restored += 1;
                if let Some(p) = self.procs.iter_mut().find(|p| key_of(p) == k) {
                    p.affinity = affinity.or(p.affinity);
                    p.priority = priority.or(p.priority);
                }
            }
        }
        restored
    }

    /// Push current state into the tray menu.
    fn sync_tray(&mut self) {
        if self.tray.is_none() {
            return;
        }
        let profiles: Vec<ProfileLine> = self
            .config
            .profiles
            .iter()
            .map(|p| ProfileLine {
                id: p.id,
                name: p.label().to_string(),
                mode: p.mode,
                on: self.activity.is_on(p.id),
            })
            .collect();
        let lines: Vec<RuleLine> = self
            .config
            .rule_sets()
            .flat_map(|(profile, rules)| rules.iter().map(move |r| (profile, r)))
            .map(|(profile, r)| {
                let key = rule_key(profile, r);
                let running = self.matches.values().filter(|k| **k == key).count();
                let mut parts = vec![r.label().to_string()];
                if let Some(m) = r.affinity {
                    parts.push(format!("cores {}", format_mask(m as usize, self.system_mask)));
                }
                if let Some(p) = r.priority {
                    parts.push(p.label().to_string());
                }
                parts.extend(conditions(r, self.system_mask));
                if profile != DEFAULT_PROFILE {
                    parts.push(self.config.profile_label(profile).to_string());
                }
                if !r.enabled {
                    parts.push("disabled".into());
                }
                if running > 0 {
                    parts.push(format!("{running} running"));
                }
                if self.rule_needs_helper(&key) {
                    parts.push("needs a system rule".into());
                }
                RuleLine { exe: r.exe.clone(), label: parts.join("  ·  ") }
            })
            .collect();
        let (rules_enabled, notify, autostart) = (self.config.rules_enabled, self.config.notify_rules, self.autostart);
        let update_check = self.config.update_check == Some(true);
        if let Some(tray) = self.tray.as_mut() {
            tray.set_checks(rules_enabled, notify, autostart, update_check);
            tray.set_rules(lines);
            tray.set_profiles(profiles);
        }
    }

    /// A running process for this rule was refused access: it runs as a
    /// service or as administrator, so only a system rule can change it.
    fn rule_needs_helper(&self, rule: &str) -> bool {
        self.managed.values().any(|m| m.rule == rule && matches!(&m.state, Hold::Failed(e) if e.access_denied))
    }

    /// Why this rule isn't in force on one of its running processes, if so.
    fn rule_problem(&self, rule: &str) -> Option<String> {
        self.managed.values().filter(|m| m.rule == rule).find_map(|m| match &m.state {
            Hold::Failed(e) => Some(format!("Couldn't apply: {e}")),
            // "something else keeps changing it (...); stopped re-applying"
            Hold::GaveUp(why) => Some(why[..1].to_uppercase() + &why[1..]),
            Hold::Applied | Hold::Paused => None,
        })
    }

    fn show_window(&mut self, cx: &mut Context<Self>) {
        // A window opened hidden (startup) gets its size and position from
        // GPUI on first activation, which also shows it. After that, a window
        // hidden by the close button has to be un-hidden first.
        if self.placed {
            if let Some(h) = self.hwnd {
                h.unhide();
            }
        }
        self.placed = true;
        if let Some(handle) = self.window {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            });
        }
        cx.notify();
    }

    fn on_tray(&mut self, cmd: TrayCmd, cx: &mut Context<Self>) {
        sys::log::write(&format!("tray: {cmd:?}"));
        match cmd {
            TrayCmd::Show => self.show_window(cx),
            TrayCmd::ToggleRules => self.set_rules_enabled(!self.config.rules_enabled, cx),
            TrayCmd::ToggleAutostart => self.toggle_autostart(cx),
            TrayCmd::ToggleNotify => self.toggle_notify(cx),
            TrayCmd::ToggleUpdateCheck => self.set_update_check(self.config.update_check != Some(true), cx),
            TrayCmd::SetProfile(id, mode) => self.set_profile_mode(id, mode, cx),
            TrayCmd::ShowRule(exe) => {
                self.filter = exe;
                self.marked = None;
                self.refilter();
                if let Some(&ix) = self.visible.first() {
                    self.select(ix, cx);
                }
                self.show_window(cx);
            }
            TrayCmd::Quit => self.quit(cx),
        }
    }

    /// A Windows notification that a rule was applied or a profile switched, if they're turned
    /// on and the rate limits allow it.
    fn notify_rule(&mut self, title: &str, exe: &str, text: String) {
        if !self.config.notify_rules {
            return;
        }
        if !self.notes.allow(exe, std::time::Instant::now()) {
            return;
        }
        let more = std::mem::take(&mut self.notes.held_back);
        let text = if more > 0 { format!("{text}\n(+{more} more not shown)") } else { text };
        if let Some(tray) = self.tray.as_ref() {
            if let Err(e) = tray.notify(title, &text) {
                sys::log::write(&format!("couldn't show a notification: {e}"));
            }
        }
    }

    /// Notify for system rules the helper has just applied: a rule whose
    /// applied process count went up since the last read.
    fn notify_system_rules(&mut self) {
        let now: HashMap<String, u32> = self
            .helper
            .status
            .iter()
            .filter(|s| s.state == sys::State::Applied)
            .map(|s| (s.path.to_lowercase(), s.detail.parse().unwrap_or(1)))
            .collect();
        let Some(before) = self.system_applied.replace(now.clone()) else { return };
        for (path, count) in now {
            if before.get(&path).is_some_and(|&b| b >= count) {
                continue;
            }
            let Some(rule) = self.helper.rules.iter().find(|r| r.path.eq_ignore_ascii_case(&path)).cloned() else {
                continue;
            };
            let exe = rule.exe_name().to_string();
            let what = describe(
                rule.affinity.map(|m| m as usize),
                rule.priority.map(from_system_priority),
                self.system_mask,
            );
            self.notify_rule("Rule applied", &exe, format!("System rule for {exe}: {what}"));
        }
    }

    fn toggle_notify(&mut self, cx: &mut Context<Self>) {
        self.config.notify_rules = !self.config.notify_rules;
        let on = self.config.notify_rules;
        sys::log::write(if on { "rule notifications turned on" } else { "rule notifications turned off" });
        match self.config.save() {
            Ok(()) => self.set_status(
                if on { "You'll get a notification when a rule is applied" } else { "Rule notifications are off" },
                false,
            ),
            Err(e) => self.set_status(format!("Couldn't save: {e}"), true),
        }
        self.sync_tray();
        cx.notify();
    }

    // ---------- updates ----------

    fn now_secs() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
    }

    /// The daily check, when it's turned on and a day has passed.
    fn check_if_due(&mut self, cx: &mut Context<Self>) {
        const DAY: u64 = 24 * 60 * 60;
        if self.config.update_check == Some(true) && Self::now_secs().saturating_sub(self.config.last_update_check) >= DAY {
            self.check_for_updates(false, cx);
        }
    }

    /// Ask GitHub for the latest release. `manual`: from the menu, so say
    /// what happened even when there's nothing new.
    fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.update_busy {
            return;
        }
        self.update_busy = true;
        sys::log::write("checking GitHub for a new version");
        if manual {
            self.set_status("Checking for updates…", false);
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async { update::latest() }).await;
            let _ = this.update(cx, |this, cx| {
                this.update_busy = false;
                this.config.last_update_check = Self::now_secs();
                let _ = this.config.save();
                let current = sys::download::current_version();
                match result {
                    Ok(r) if r.version > current => {
                        sys::log::write(&format!("update available: {}", r.tag));
                        if manual {
                            this.status = None;
                        }
                        this.update = Some(r);
                    }
                    Ok(r) => {
                        sys::log::write(&format!("up to date (latest release {})", r.tag));
                        if manual {
                            this.set_status(format!("Affinity is up to date (v{})", env!("CARGO_PKG_VERSION")), false);
                        }
                    }
                    Err(e) => {
                        sys::log::write(&format!("update check failed: {e}"));
                        if manual {
                            this.set_status(format!("Couldn't check for updates: {e}"), true);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Installed copies (Program Files, with the uninstaller next to them)
    /// can update themselves; portable ones get a link to the release.
    fn installed_copy() -> bool {
        let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) else {
            return false;
        };
        dir.join("unins000.exe").is_file()
            && sys::install_dir().is_some_and(|d| sys::same_path(&d.display().to_string(), &dir.display().to_string()))
    }

    /// Have the installed helper download the new installer, check it and
    /// run it (one UAC prompt; see the helper's `update.rs`). Only a version
    /// number is passed. Affinity quits so its files can be replaced; the
    /// installer starts it again.
    fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some(release) = self.update.clone() else { return };
        if !Self::installed_copy() {
            self.open_release_page(cx);
            return;
        }
        if self.update_busy || self.helper_busy {
            return;
        }
        let Some(exe) = Self::installed_helper() else {
            self.set_status(format!("Couldn't update: {} is missing. Run the new installer by hand.", sys::HELPER_EXE), true);
            cx.notify();
            return;
        };
        self.update_busy = true;
        let (a, b, c) = release.version;
        let args = vec!["update".to_string(), format!("{a}.{b}.{c}")];
        sys::log::write(&format!("running {} {} through UAC", exe.display(), args.join(" ")));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { win::run_elevated(&exe, &args) }).await;
            let _ = this.update(cx, |this, cx| {
                this.update_busy = false;
                match result {
                    Ok(Some(0)) => {
                        sys::log::write("installer started; quitting so it can replace Affinity");
                        this.quit(cx);
                        return;
                    }
                    Ok(None) => {
                        sys::log::write("update cancelled at the UAC prompt");
                        this.set_status("Update cancelled", false);
                    }
                    Ok(Some(code)) => this.set_status(format!("Couldn't update: {}", Self::helper_error(code)), true),
                    Err(e) => this.set_status(format!("Couldn't update: {e}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_release_page(&mut self, cx: &mut Context<Self>) {
        let Some(release) = self.update.as_ref() else { return };
        if let Err(e) = win::open_link(&release.page()) {
            self.set_status(format!("Couldn't open the release page: {e}"), true);
        }
        cx.notify();
    }

    fn set_update_check(&mut self, on: bool, cx: &mut Context<Self>) {
        self.ask_updates = false;
        self.config.update_check = Some(on);
        sys::log::write(if on { "daily update check turned on" } else { "daily update check turned off" });
        if let Err(e) = self.config.save() {
            self.set_status(format!("Couldn't save: {e}"), true);
        }
        self.sync_tray();
        self.menu_open = false;
        if on {
            self.check_if_due(cx);
        }
        cx.notify();
    }

    /// Explorer at `%LOCALAPPDATA%\AffinityTool` (app.log). The system
    /// helper's own log is next to it in Program Files; its errors name it.
    fn open_log_folder(&mut self, cx: &mut Context<Self>) {
        self.menu_open = false;
        let dir = sys::log::file().and_then(|f| f.parent().map(Path::to_path_buf));
        match dir {
            Some(dir) => {
                let _ = std::fs::create_dir_all(&dir);
                if let Err(e) = win::open_folder(&dir) {
                    self.set_status(format!("Couldn't open {}: {e}", dir.display()), true);
                }
            }
            None => self.set_status("No log folder: LOCALAPPDATA isn't set", true),
        }
        cx.notify();
    }

    fn quit(&mut self, cx: &mut Context<Self>) {
        sys::log::write("quitting");
        // Drop the tray icon first so it doesn't linger in the tray.
        self.tray = None;
        cx.quit();
    }

    // ---------- system helper ----------
    //
    // Affinity itself never runs elevated. Everything that needs
    // administrator rights is a helper command run through a UAC prompt:
    // install, uninstall, set-rules, set-mode and update. For a rule, the
    // helper then asks for itself, saying what will change. It's always the
    // helper in Program Files, never a copy somewhere a standard program
    // could swap it while the prompt is open.

    /// The helper exe in Program Files, where Affinity's installer puts it.
    fn installed_helper() -> Option<PathBuf> {
        sys::install_dir().map(|d| d.join(sys::HELPER_EXE)).filter(|p| p.is_file())
    }

    /// Why a helper command failed, and where to read more.
    fn helper_error(code: u32) -> String {
        format!(
            "{}. Details: {}",
            sys::Exit::from_code(code).map_or("failed unexpectedly", sys::Exit::message),
            sys::commands_log().map_or_else(|| sys::COMMANDS_LOG.to_string(), |p| p.display().to_string()),
        )
    }

    fn refresh_helper(&mut self) {
        self.helper = sys::HelperState::read();
        // Does nothing once held; see `presence` for why it might not be.
        let _ = sys::presence::hold();
    }

    /// With the helper set to run only while Affinity runs, start its
    /// service whenever it isn't running: at startup, and if it stops while
    /// Affinity is open. No UAC prompt: the service lets people logged on at
    /// this PC start it (and nothing more). At most every 30 seconds.
    fn maybe_start_helper(&mut self, cx: &mut Context<Self>) {
        const RETRY: Duration = Duration::from_secs(30);
        if !self.helper.installed || self.helper.mode != sys::Mode::WithApp || self.helper.running || self.helper_busy {
            return;
        }
        if self.helper_start.as_ref().is_some_and(|(at, _)| at.elapsed() < RETRY) {
            return;
        }
        self.helper_start = Some((std::time::Instant::now(), None));
        sys::log::write("starting the system helper's service (it runs only while Affinity runs)");
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async { sys::service::start() }).await;
            if let Err(e) = &result {
                sys::log::write(&format!("couldn't start the helper's service: {e}"));
            }
            let _ = this.update(cx, |this, cx| {
                if let Some((_, error)) = this.helper_start.as_mut() {
                    *error = result.err();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Switch the helper between running only while Affinity runs and
    /// running from boot (UAC prompt, like a rule change).
    fn set_helper_mode(&mut self, mode: sys::Mode, cx: &mut Context<Self>) {
        let Some(exe) = self.helper.exe.clone() else { return };
        let done = match mode {
            sys::Mode::WithApp => "The helper now runs only while Affinity runs",
            sys::Mode::Always => "The helper now runs from boot",
        };
        self.run_helper(PathBuf::from(exe), vec!["set-mode".into(), mode.as_str().into()], done, cx);
    }

    /// Set up the helper in Program Files again, keeping the system rules.
    /// The installer does this itself; this is for when that failed.
    fn update_helper(&mut self, cx: &mut Context<Self>) {
        let Some(exe) = Self::installed_helper() else { return };
        self.run_helper(exe, vec!["install".into()], "System helper updated. Your system rules are kept.", cx);
    }

    /// Run a helper command through a UAC prompt, off the UI thread, then
    /// re-read the helper's state and report.
    fn run_helper(&mut self, exe: PathBuf, args: Vec<String>, done: &'static str, cx: &mut Context<Self>) {
        if self.helper_busy || self.update_busy {
            return;
        }
        self.helper_busy = true;
        self.set_status("Waiting for administrator approval…", false);
        cx.notify();
        sys::log::write(&format!("running {} {} through UAC", exe.display(), args.join(" ")));
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { win::run_elevated(&exe, &args) }).await;
            sys::log::write(&match &result {
                Ok(None) => "UAC prompt cancelled".to_string(),
                Ok(Some(code)) => format!(
                    "helper exited with {code}: {}",
                    sys::Exit::from_code(*code).map_or("unknown exit code", sys::Exit::message)
                ),
                Err(e) => format!("couldn't start it: {e}"),
            });
            let _ = this.update(cx, |this, cx| {
                this.helper_busy = false;
                this.refresh_helper();
                match result {
                    Ok(None) => this.set_status("Cancelled at the administrator prompt", false),
                    Ok(Some(0)) => this.set_status(done, false),
                    Ok(Some(code)) if code == sys::Exit::Declined as u32 => {
                        this.set_status("Cancelled at the system helper's question. Nothing changed.", false)
                    }
                    Ok(Some(code)) => this.set_status(format!("System helper: {}", Self::helper_error(code)), true),
                    Err(e) => this.set_status(format!("Couldn't start the system helper: {e}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_helper(&mut self, cx: &mut Context<Self>) {
        if self.helper.installed {
            // The registered path is in a key only administrators can change.
            let Some(exe) = self.helper.exe.as_ref().map(PathBuf::from) else { return };
            self.run_helper(exe, vec!["uninstall".into()], "System helper removed, with its system rules", cx);
        } else {
            let Some(exe) = Self::installed_helper() else {
                self.set_status(
                    "The system helper needs the installed version of Affinity: it runs as SYSTEM, so it has to come \
                     from Program Files. Get the installer from the Releases page.",
                    true,
                );
                cx.notify();
                return;
            };
            self.run_helper(exe, vec!["install".into()], "System helper is on. It applies only your system rules.", cx);
        }
    }

    /// Replace the system rules (UAC prompt), using the installed helper.
    fn save_system_rules(&mut self, rules: Vec<sys::SystemRule>, done: &'static str, cx: &mut Context<Self>) {
        let Some(exe) = self.helper.exe.clone() else {
            self.set_status("Turn on the system helper first", true);
            cx.notify();
            return;
        };
        let mut args = vec!["set-rules".to_string()];
        args.extend(rules.iter().map(sys::SystemRule::to_line));
        self.run_helper(PathBuf::from(exe), args, done, cx);
    }

    fn apply_as_system_rule(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected_path.clone() else { return };
        if self.edit_mask == 0 {
            self.set_status("Pick at least one CPU core", true);
            cx.notify();
            return;
        }
        let priority = match self.edit_priority {
            Some(Priority::Realtime) => {
                self.set_status("System rules can't use Realtime: it can freeze Windows. Pick High or lower.", true);
                cx.notify();
                return;
            }
            p => p.and_then(to_system_priority),
        };
        let rule = sys::SystemRule { path, affinity: Some(self.edit_mask as u64), priority, enabled: true };
        if let Err(e) = rule.validate() {
            self.set_status(format!("Can't save that rule: {e}"), true);
            cx.notify();
            return;
        }
        let mut rules: Vec<sys::SystemRule> =
            self.helper.rules.iter().filter(|r| !sys::same_path(&r.path, &rule.path)).cloned().collect();
        rules.push(rule);
        self.save_system_rules(rules, "System rule saved. The helper applies it within a few seconds.", cx);
    }

    fn remove_system_rule(&mut self, path: String, cx: &mut Context<Self>) {
        let rules = self.helper.rules.iter().filter(|r| !sys::same_path(&r.path, &path)).cloned().collect();
        self.save_system_rules(rules, "System rule removed. The helper puts back what it changed.", cx);
    }

    /// Turns a system rule off (the helper puts back what it changed) or
    /// back on, through the same administrator prompt as saving one.
    fn set_system_rule_enabled(&mut self, path: String, on: bool, cx: &mut Context<Self>) {
        let rules = self
            .helper
            .rules
            .iter()
            .map(|r| sys::SystemRule { enabled: if sys::same_path(&r.path, &path) { on } else { r.enabled }, ..r.clone() })
            .collect();
        let done = if on {
            "System rule enabled. The helper applies it within a few seconds."
        } else {
            "System rule disabled. The helper puts back what it changed."
        };
        self.save_system_rules(rules, done, cx);
    }

    /// The system rule for the selected process: by its full path, or by exe
    /// name when Windows won't give the path and only one rule could match.
    fn selected_system_rule(&self) -> Option<&sys::SystemRule> {
        let (_, name) = self.selected.as_ref()?;
        match &self.selected_path {
            Some(path) => self.helper.rules.iter().find(|r| sys::same_path(&r.path, path)),
            None => {
                let mut named = self.helper.rules.iter().filter(|r| r.exe_name().eq_ignore_ascii_case(name));
                named.next().filter(|_| named.next().is_none())
            }
        }
    }

    fn open_about(&mut self, cx: &mut Context<Self>) {
        self.menu_open = false;
        self.about = Some(AboutTab::Info);
        cx.notify();
    }

    fn hide_to_tray(&mut self, cx: &mut Context<Self>) {
        self.menu_open = false;
        if let Some(h) = self.hwnd {
            h.hide();
        }
        cx.notify();
    }

    fn refilter(&mut self) {
        let needle = self.filter.to_lowercase();
        self.visible = self
            .procs
            .iter()
            .enumerate()
            .filter(|(_, p)| !self.rules_only || self.has_rule(p))
            .filter(|(_, p)| {
                needle.is_empty()
                    || p.name.to_lowercase().contains(&needle)
                    || p.pid.to_string().starts_with(&needle)
            })
            .map(|(i, _)| i)
            .collect();
        // `procs` is already in name order; the sort is stable, so ties
        // (and processes without figures) stay in name order.
        let stats = &self.stats;
        let procs = &self.procs;
        match self.sort_by {
            SortBy::Name => {}
            SortBy::Cpu => self.visible.sort_by(|&a, &b| {
                let key = |i: usize| stats.get(&procs[i].pid).map_or(-1.0, |s| s.avg);
                key(b).total_cmp(&key(a))
            }),
            SortBy::Pid => self.visible.sort_by_key(|&i| procs[i].pid),
            // Highest first; processes Affinity can't read go last.
            SortBy::Priority => self.visible.sort_by_key(|&i| std::cmp::Reverse(procs[i].priority)),
            SortBy::Memory => self.visible.sort_by_key(|&i| {
                std::cmp::Reverse(stats.get(&procs[i].pid).and_then(|s| s.memory).unwrap_or(0))
            }),
        }
    }

    /// A saved rule, or a system rule for an exe of this name.
    fn has_rule(&self, p: &ProcInfo) -> bool {
        self.matches.contains_key(&p.pid) || self.helper.rules.iter().any(|r| r.exe_name().eq_ignore_ascii_case(&p.name))
    }

    fn toggle_rules_only(&mut self, cx: &mut Context<Self>) {
        self.rules_only = !self.rules_only;
        self.refilter();
        cx.notify();
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(p) = self.procs.get(ix) else { return };
        self.selected = Some((p.pid, p.name.clone()));
        self.editing = None;
        self.edit_in_front = false;
        self.profile_open = None;
        self.picking = false;
        self.marked = self.marked.take().filter(|_| self.typing == Field::Filter);
        self.typing = Field::Filter;
        let rule = self.matches.get(&p.pid).and_then(|k| self.config.rule(k));
        // Saving again goes where the process's own rule is; for a process
        // without one, where the last rule went.
        if let Some(k) = self.matches.get(&p.pid).filter(|_| !self.from_parent.contains_key(&p.pid)) {
            self.save_to = split_key(k).0;
        }
        self.match_path = rule.is_some_and(|r| r.path.is_some());
        self.edit_mask = p
            .affinity
            .or(rule.and_then(|r| r.affinity.map(|m| m as usize)))
            .unwrap_or(self.system_mask);
        // A new rule leaves the priority alone unless one is picked; an
        // existing rule shows what it enforces.
        self.edit_priority = rule.and_then(|r| r.priority);
        self.selected_path = proc::image_path(p.pid);
        self.selected_writable = proc::can_change(p.pid);
        self.status = None;
        cx.notify();
    }

    /// Select a running process and scroll the list to it, clearing whatever
    /// hides it there.
    fn go_to_process(&mut self, key: ProcKey, cx: &mut Context<Self>) {
        let Some(ix) = self.procs.iter().position(|p| key_of(p) == key) else { return };
        if !self.visible.contains(&ix) {
            self.filter.clear();
            self.marked = None;
            self.refilter();
        }
        if !self.visible.contains(&ix) {
            self.rules_only = false;
            self.refilter();
        }
        self.select(ix, cx);
        if let Some(row) = self.visible.iter().position(|&i| i == ix) {
            self.list_scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
    }

    fn set_status(&mut self, text: impl Into<SharedString>, error: bool) {
        let text = text.into();
        if error {
            sys::log::write(&format!("error shown: {text}"));
        }
        self.status = Some(Status { text, error });
    }

    /// Apply the picked settings to the selected process, now and only once.
    /// Returns whether that worked; the status says so either way.
    fn apply_by_hand(&mut self, pid: u32, name: &str) -> bool {
        let result = proc::apply(pid, Some(self.edit_mask), self.edit_priority);
        match &result {
            Ok(()) => {
                if let Some(p) = self.procs.iter_mut().find(|p| p.pid == pid) {
                    p.affinity = Some(self.edit_mask);
                    p.priority = self.edit_priority.or(p.priority);
                }
                sys::log::write(&format!(
                    "applied by hand: {name} (pid {pid}): {}",
                    describe(Some(self.edit_mask), self.edit_priority, self.system_mask)
                ));
                self.set_status(format!("Applied to {name} ({pid})"), false);
            }
            Err(e) => self.set_status(format!("{name}: {e}"), true),
        }
        result.is_ok()
    }

    fn apply_selected(&mut self, remember: bool, cx: &mut Context<Self>) {
        let Some((pid, name)) = self.selected.clone() else { return };
        if self.edit_mask == 0 {
            self.set_status("Pick at least one CPU core", true);
            cx.notify();
            return;
        }
        let Some(key) = self.procs.iter().find(|p| p.pid == pid).map(key_of) else { return };
        if !remember {
            // A rule would put its settings back within a pass, so it leaves
            // this process alone until it restarts.
            if self.apply_by_hand(pid, &name) {
                if let Some(m) = self.managed.get_mut(&key) {
                    m.state = Hold::Paused;
                    sys::log::write(&format!("rule paused for {name} (pid {pid}): changed by hand"));
                    self.set_status(format!("Applied to {name} ({pid}). Its rule leaves it alone until it restarts."), false);
                }
            }
            cx.notify();
            return;
        }

        let path = if self.match_path { self.selected_path.clone() } else { None };
        let mut rule = Rule {
            exe: name.clone(),
            path,
            affinity: Some(self.edit_mask as u64),
            priority: self.edit_priority,
            front: None,
            power: Power::Always,
            children: false,
            enabled: true,
        };
        // Conditions are set in the rule editor; saving over a rule from
        // here keeps the ones it has.
        if self.config.profile(self.save_to).is_none() {
            self.save_to = DEFAULT_PROFILE;
        }
        let profile = self.save_to;
        let saved_key = rule_key(profile, &rule);
        if let Some(old) = self.config.rule(&saved_key) {
            (rule.front, rule.power, rule.children) = (old.front, old.power, old.children);
        }
        let mut label = rule.label().to_string();
        let profile_name = self.config.profile_label(profile).to_string();
        if profile != DEFAULT_PROFILE {
            label += &format!(" in {profile_name}");
        }
        let waiting = rule.power.summary().filter(|_| !rule.power.met(self.on_battery));
        self.config.upsert(profile, rule);
        if let Err(e) = self.config.save() {
            self.set_status(format!("Couldn't save rule: {e}"), true);
        } else {
            sys::log::write(&format!("rule saved for {label}"));
            self.set_status(format!("Applied and saved rule for {label}"), false);
        }
        if !self.config.rules_enabled {
            // Saved for later; this once it's applied by hand.
            if self.apply_by_hand(pid, &name) {
                self.set_status(format!("Applied to {name} and saved rule for {label}. Saved rules are off."), false);
            }
        } else {
            // A process the rule left alone gets it again, even unchanged.
            if let Some(m) = self.managed.get_mut(&key).filter(|m| !matches!(m.state, Hold::Applied)) {
                m.rule.clear();
            }
            self.enforce_all();
            let failed = self.managed.get(&key).and_then(|m| match &m.state {
                Hold::Failed(e) => Some(format!("{name}: {e}")),
                _ => None,
            });
            if let Some(text) = failed {
                self.set_status(text, true);
            } else if !self.activity.is_on(profile) {
                self.set_status(format!("Saved rule for {label}. It applies while {profile_name} is on."), false);
            } else if let Some(when) = waiting {
                self.set_status(format!("Saved rule for {label}. It applies {when}."), false);
            } else if self.matches.get(&pid) != Some(&saved_key) {
                self.set_status(format!("Saved rule for {label}. Another rule for this process comes first."), false);
            }
        }
        self.refilter();
        self.sync_tray();
        cx.notify();
    }

    /// Open a saved rule in the detail panel.
    fn edit_rule(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(rule) = self.config.rule(&key) else { return };
        self.edit_mask = rule
            .affinity
            .map(|m| m as usize & self.system_mask)
            .filter(|m| *m != 0)
            .unwrap_or(self.system_mask);
        self.edit_priority = rule.priority;
        let front = rule.front.unwrap_or(Front { affinity: None, priority: None });
        self.edit_front = (front.affinity.map(|m| m as usize & self.system_mask).filter(|m| *m != 0), front.priority);
        self.edit_power = rule.power;
        self.edit_children = rule.children;
        self.edit_profile = split_key(&key).0;
        self.edit_in_front = false;
        self.profile_open = None;
        self.picking = false;
        self.typing = Field::Filter;
        self.marked = None;
        // Opened from a process's details (or its right-click menu): go back
        // to it afterwards.
        self.edit_return = self.selected.as_ref().map(|s| s.0).filter(|pid| self.matches.get(pid) == Some(&key));
        self.editing = Some(key);
        self.selected = None;
        self.status = None;
        cx.notify();
    }

    /// Switch the rule editor's pickers between the rule's normal settings
    /// and its "while in front" ones.
    fn show_front_settings(&mut self, front: bool) {
        if front == self.edit_in_front {
            return;
        }
        self.edit_in_front = front;
        if front {
            self.edit_normal = (self.edit_mask, self.edit_priority);
            self.edit_mask = self.edit_front.0.unwrap_or(self.edit_mask);
            self.edit_priority = self.edit_front.1;
        } else {
            // The same cores as normal aren't a setting of their own: they
            // follow the normal ones.
            self.edit_front = (Some(self.edit_mask).filter(|m| *m != self.edit_normal.0), self.edit_priority);
            (self.edit_mask, self.edit_priority) = self.edit_normal;
        }
    }

    /// Closes the rule editor and shows the details of the process it was
    /// opened from, or else a running process the rule matches, if any.
    fn stop_editing(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.editing.take() else { return };
        self.edit_in_front = false;
        let running = |pid: &u32| self.procs.iter().position(|p| p.pid == *pid);
        let ix = self
            .edit_return
            .take()
            .and_then(|pid| running(&pid))
            .or_else(|| {
                // The program itself rather than one of its children.
                let matching = self.matches.iter().filter(|(_, k)| **k == key).map(|(pid, _)| *pid);
                matching.min_by_key(|pid| (self.from_parent.contains_key(pid), *pid)).and_then(|pid| running(&pid))
            });
        match ix {
            Some(ix) => self.select(ix, cx),
            None => {
                self.selected = None;
                self.status = None;
                cx.notify();
            }
        }
    }

    /// Save the rule being edited and apply it to its running processes now
    /// rather than on the next pass.
    fn save_rule(&mut self, cx: &mut Context<Self>) {
        let Some(old_key) = self.editing.clone() else { return };
        let Some(mut rule) = self.config.rule(&old_key).cloned() else { return };
        self.show_front_settings(false);
        let (front_mask, front_priority) = self.edit_front;
        if self.edit_mask == 0 || front_mask == Some(0) {
            // Show the grid that's empty.
            self.show_front_settings(self.edit_mask != 0);
            self.set_status("Pick at least one CPU core", true);
            cx.notify();
            return;
        }
        rule.affinity = Some(self.edit_mask as u64);
        rule.priority = self.edit_priority;
        let front = Front { affinity: front_mask.filter(|m| *m != self.edit_mask).map(|m| m as u64), priority: front_priority };
        rule.front = Some(front).filter(|f| f.affinity.is_some() || f.priority.is_some());
        rule.power = self.edit_power;
        rule.children = self.edit_children;
        let label = rule.label().to_string();
        let new_key = rule_key(self.edit_profile, &rule);
        if new_key != old_key {
            // Moved to another profile.
            if self.config.rule(&new_key).is_some() {
                let name = self.config.profile_label(self.edit_profile).to_string();
                self.set_status(format!("{name} already has a rule for {label}"), true);
                cx.notify();
                return;
            }
            self.config.remove_rule(&old_key);
            self.editing = Some(new_key);
        }
        self.config.upsert(self.edit_profile, rule);
        let saved = self.config.save();
        self.enforce_all();
        self.stop_editing(cx);
        match saved {
            Ok(()) => {
                sys::log::write(&format!("rule changed for {label}"));
                self.set_status(format!("Saved rule for {label}"), false);
            }
            Err(e) => self.set_status(format!("Couldn't save rule: {e}"), true),
        }
        self.refilter();
        self.sync_tray();
        cx.notify();
    }

    /// Runs the rules over every known process now, after a rule changed,
    /// instead of waiting for the next pass.
    fn enforce_all(&mut self) {
        let mut procs = std::mem::take(&mut self.procs);
        self.enforce_on(&mut procs);
        self.procs = procs;
    }

    /// Turns one saved rule off (its processes are restored) or back on.
    fn set_rule_enabled(&mut self, key: String, on: bool, cx: &mut Context<Self>) {
        let Some(rule) = self.config.rule_mut(&key) else { return };
        rule.enabled = on;
        let label = rule.label().to_string();
        match self.config.save() {
            Ok(()) => {
                sys::log::write(&format!("rule {} for {label}", if on { "enabled" } else { "disabled" }));
                self.set_status(
                    if on {
                        format!("Enabled the rule for {label}")
                    } else if !self.config.profiles.is_empty() {
                        // Another profile's rule may take over.
                        format!("Disabled the rule for {label}")
                    } else {
                        format!("Disabled the rule for {label}; the processes it changed are restored")
                    },
                    false,
                );
            }
            Err(e) => self.set_status(format!("Couldn't save: {e}"), true),
        }
        self.enforce_all();
        self.refilter();
        self.sync_tray();
        cx.notify();
    }

    /// Opens the right-click menu for a rule (or a process without one).
    fn open_rule_menu(
        &mut self,
        key: Option<String>,
        system: Option<String>,
        parent: Option<ProcKey>,
        name: String,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.menu_open = false;
        self.rule_menu = Some(RuleMenu { key, system, parent, name, at });
        cx.notify();
    }

    /// The right-click menu, over a backdrop that closes it on any click
    /// outside it. It opens at the pointer, kept inside the window.
    fn render_rule_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let menu = self.rule_menu.as_ref()?;
        let rule = menu.key.as_deref().and_then(|k| self.config.rule(k));
        let item = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px_3()
                .py(px(7.))
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(HOVER)))
                .child(label)
        };
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.rule_menu = None;
            cx.notify();
        };

        const W: f32 = 210.;
        const H: f32 = 270.;
        let view = window.viewport_size();
        let x = menu.at.x.min(view.width - px(W + 4.)).max(px(4.));
        let y = menu.at.y.min(view.height - px(H)).max(px(4.));

        let body = div()
            .absolute()
            .left(x)
            .top(y)
            .w(px(W))
            .p_1()
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .shadow_lg()
            .occlude()
            .child(div().px_3().pt_1().pb_1().text_xs().text_color(rgb(MUTED)).truncate().child(menu.name.clone()));
        let system = menu
            .system
            .as_deref()
            .and_then(|p| self.helper.rules.iter().find(|r| sys::same_path(&r.path, p)));
        let separator = || div().my_1().h(px(1.)).bg(rgb(BORDER));
        let mut body = body;
        if let (Some(rule), Some(key)) = (rule, menu.key.clone()) {
            let on = rule.enabled;
            let (edit_key, toggle_key, remove_key) = (key.clone(), key.clone(), key);
            // A child process: the way to the process its rule comes from.
            if let Some(parent) = menu.parent {
                body = if self.procs.iter().any(|p| key_of(p) == parent) {
                    body.child(
                        item("rm-parent", "Go to")
                            .flex()
                            .gap_1()
                            .child(div().min_w(px(0.)).truncate().child(rule.exe.clone()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                close(this, cx);
                                this.go_to_process(parent, cx);
                            })),
                    )
                } else {
                    body.child(
                        div()
                            .px_3()
                            .py(px(7.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("Rule from {}, which has closed", rule.exe)),
                    )
                }
                .child(separator());
            }
            body = body
                .child(item("rm-edit", "Edit rule").on_click(cx.listener(move |this, _, _, cx| {
                    close(this, cx);
                    this.edit_rule(edit_key.clone(), cx);
                })))
                .child(item("rm-toggle", if on { "Disable rule" } else { "Enable rule" }).on_click(cx.listener(
                    move |this, _, _, cx| {
                        close(this, cx);
                        this.set_rule_enabled(toggle_key.clone(), !on, cx);
                    },
                )))
                .child(item("rm-remove", "Remove rule").text_color(rgb(ERROR)).on_click(cx.listener(
                    move |this, _, _, cx| {
                        close(this, cx);
                        this.remove_rule(remove_key.clone(), cx);
                    },
                )));
        }
        if let Some(sys_rule) = system {
            let on = sys_rule.enabled;
            let (toggle_path, remove_path) = (sys_rule.path.clone(), sys_rule.path.clone());
            if rule.is_some() {
                body = body.child(separator());
            }
            body = body
                .child(
                    item("rm-sys-toggle", if on { "Disable system rule" } else { "Enable system rule" }).on_click(
                        cx.listener(move |this, _, _, cx| {
                            close(this, cx);
                            this.set_system_rule_enabled(toggle_path.clone(), !on, cx);
                        }),
                    ),
                )
                .child(item("rm-sys-remove", "Remove system rule").text_color(rgb(ERROR)).on_click(cx.listener(
                    move |this, _, _, cx| {
                        close(this, cx);
                        this.remove_system_rule(remove_path.clone(), cx);
                    },
                )))
                .child(div().px_3().pb_1().text_xs().text_color(rgb(MUTED)).child("System rules ask for administrator approval."));
        }
        if rule.is_none() && system.is_none() {
            body = body.child(
                div()
                    .px_3()
                    .py(px(7.))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("No saved rule. Select it and use Apply & remember to make one."),
            );
        }

        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| close(this, cx)))
                        .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| close(this, cx))),
                )
                .child(body),
        )
    }

    /// Delete a saved rule and put back the processes it changed, unless
    /// another rule (a name rule, when a path rule goes, or a weaker
    /// profile's) takes over.
    fn remove_rule(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(label) = self.config.rule(&key).map(|r| r.label().to_string()) else { return };
        self.config.remove_rule(&key);
        let restored = self.restore_where(|k| k == key);
        self.enforce_all();
        self.refilter();
        if self.editing.as_deref() == Some(key.as_str()) {
            self.stop_editing(cx);
        }
        if let Err(e) = self.config.save() {
            self.set_status(format!("Couldn't save: {e}"), true);
        } else {
            sys::log::write(&format!("rule removed for {label}"));
            self.set_status(format!("Removed rule for {label} ({restored} process(es) restored)"), false);
        }
        self.sync_tray();
        cx.notify();
    }
    fn toggle_autostart(&mut self, cx: &mut Context<Self>) {
        let want = !self.autostart;
        match config::set_autostart(want) {
            Ok(()) => {
                self.autostart = want;
                sys::log::write(if want { "start with Windows turned on" } else { "start with Windows turned off" });
                self.set_status(
                    if want { "Will start in the tray with Windows" } else { "Removed from startup" },
                    false,
                );
            }
            Err(e) => self.set_status(format!("Startup setting failed: {e}"), true),
        }
        self.sync_tray();
        cx.notify();
    }

    /// Editing keys only. Typed characters (keyboard, IME, on-screen keyboard,
    /// injected Unicode) arrive through `EntityInputHandler` below.
    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let m = &ks.modifiers;
        if self.marked.is_some() {
            return; // the IME owns these keys while composing
        }
        if self.import.is_some() {
            if ks.key == "escape" {
                self.cancel_import(cx);
            }
            cx.stop_propagation();
            return;
        }
        // Esc closes the topmost overlay first.
        if ks.key == "escape" && (self.about.is_some() || self.menu_open) {
            if self.about.is_some() {
                self.about = None;
            } else {
                self.menu_open = false;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.about.is_some() {
            return; // don't edit the filter behind the About panel
        }
        if ks.key == "escape" && self.picking {
            self.picking = false;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let naming = self.typing != Field::Filter;
        match ks.key.as_str() {
            "backspace" if m.control => self.typed_mut().clear(),
            "backspace" => {
                self.typed_mut().pop();
            }
            "escape" | "enter" if naming => self.typing = Field::Filter,
            "escape" => self.filter.clear(),
            "v" if m.control => {
                let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else {
                    return;
                };
                let line = text.lines().next().unwrap_or("").trim();
                self.typed_mut().push_str(line);
            }
            "enter" => {
                if self.visible.len() == 1 {
                    self.select(self.visible[0], cx);
                }
                return;
            }
            _ => return,
        }
        self.typed_changed(naming);
        cx.stop_propagation();
        cx.notify();
    }

    /// The text being typed into: the filter, or the open profile's name.
    fn typed(&self) -> &str {
        match self.typing {
            Field::ProfileName => self.profile_open.and_then(|id| self.config.profile(id)).map_or("", |p| &p.name),
            Field::Filter => &self.filter,
        }
    }

    fn typed_mut(&mut self) -> &mut String {
        match self.typing {
            Field::ProfileName => {
                match self.profile_open.and_then(|id| self.config.profiles.iter_mut().find(|p| p.id == id)) {
                    Some(p) => &mut p.name,
                    None => &mut self.filter,
                }
            }
            Field::Filter => &mut self.filter,
        }
    }

    /// After a change to the filter, or (`name`) to a profile's name.
    fn typed_changed(&mut self, name: bool) {
        if !name {
            self.refilter();
            return;
        }
        if let Err(e) = self.config.save() {
            self.set_status(format!("Couldn't save: {e}"), true);
        }
        self.sync_tray();
    }

    fn set_typed_range(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        if self.about.is_some() || self.import.is_some() {
            return;
        }
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        self.typed_mut().replace_range(range, &text);
        self.typed_changed(self.typing != Field::Filter);
        cx.notify();
    }

    fn utf16_to_byte(&self, utf16: usize) -> usize {
        let mut units = 0;
        for (byte, ch) in self.typed().char_indices() {
            if units >= utf16 {
                return byte;
            }
            units += ch.len_utf16();
        }
        self.typed().len()
    }

    fn byte_to_utf16(&self, byte: usize) -> usize {
        self.typed()[..byte].encode_utf16().count()
    }

    fn bytes_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_to_byte(range.start)..self.utf16_to_byte(range.end)
    }

    /// Range to replace: the one asked for, else the IME's composition, else
    /// the caret (always at the end of the text).
    fn target_range(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        range_utf16
            .map(|r| self.bytes_from_utf16(&r))
            .or(self.marked.clone())
            .unwrap_or(self.typed().len()..self.typed().len())
    }

    /// Registers the view as the window's text input target while painting,
    /// so WM_CHAR / IME text lands in `replace_text_in_range`. Goes in the
    /// box that's being typed into, which must be `relative`.
    fn text_input(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let focus = self.focus.clone();
        let entity = cx.entity();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx)
            },
        )
        .absolute()
        .size_full()
    }

    // ---------- view pieces ----------

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.filter.is_empty();
        let typing = self.typing == Field::Filter;
        let input_target = typing.then(|| self.text_input(cx));
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .id("filter")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.typing = Field::Filter;
                        this.marked = None;
                        cx.notify();
                    }))
                    .relative()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(32.))
                    .children(input_target)
                    .px_3()
                    .rounded_md()
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(div().text_color(rgb(MUTED)).child("⌕"))
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(if empty { rgb(MUTED) } else { rgb(TEXT) })
                            .child(if empty {
                                "Type to filter by name or PID…".to_string()
                            } else {
                                format!("{}{}", self.filter, if typing { "▏" } else { "" })
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{} / {}", self.visible.len(), self.procs.len())),
                    ),
            )
            .child(
                chip("rules-only", "Rules only", self.rules_only, cx.listener(|this, _, _, cx| this.toggle_rules_only(cx)))
                    .py(px(7.)),
            )
            .when(self.elevated, |d| {
                d.child(
                    div()
                        .px_2()
                        .py(px(2.))
                        .rounded_sm()
                        .text_xs()
                        .bg(rgb(ADMIN_BG))
                        .text_color(rgb(ADMIN_TEXT))
                        .child("Administrator"),
                )
            })
            .child(checkbox(
                "autostart",
                "Start with Windows",
                self.autostart,
                cx.listener(|this, _, _, cx| this.toggle_autostart(cx)),
            ))
            .child(
                // Hamburger menu button.
                div()
                    .id("menu-button")
                    .size(px(32.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(3.))
                    .rounded_md()
                    .cursor_pointer()
                    .when(self.menu_open, |d| d.bg(rgb(HOVER)))
                    .hover(|s| s.bg(rgb(HOVER)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu_open = !this.menu_open;
                        cx.notify();
                    }))
                    .children((0..3).map(|_| div().w(px(14.)).h(px(2.)).rounded_sm().bg(rgb(TEXT)))),
            )
    }

    /// Under the toolbar: the one-time question about update checks, then
    /// a notice when a newer version is out.
    fn render_update_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let bar = || {
            div()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .bg(rgb(SURFACE))
                .border_b_1()
                .border_color(rgb(BORDER))
                .text_sm()
        };
        let small = |b: Stateful<Div>| b.px_3().py_1().text_xs();
        if self.ask_updates {
            return Some(
                bar()
                    .child(
                        div()
                            .flex_1()
                            .child("Check for updates once a day? Affinity asks GitHub whether a new version is out. It sends nothing about you or this PC."),
                    )
                    .child(small(button("updates-yes", "Check daily", true, cx.listener(|this, _, _, cx| this.set_update_check(true, cx)))))
                    .child(small(button("updates-no", "No thanks", false, cx.listener(|this, _, _, cx| this.set_update_check(false, cx))))),
            );
        }
        let release = self.update.as_ref()?;
        let installed = Self::installed_copy();
        let text = if self.update_busy {
            format!("Updating to Affinity {}: approve the prompt, then it's downloaded, checked and installed…", release.tag)
        } else {
            format!("Affinity {} is available. You have v{}.", release.tag, env!("CARGO_PKG_VERSION"))
        };
        let mut row = bar().child(div().flex_1().text_color(rgb(OK)).child(text));
        if !self.update_busy {
            row = row
                .child(small(button(
                    "update-install",
                    if installed { "Install update" } else { "Download" },
                    true,
                    cx.listener(|this, _, _, cx| this.install_update(cx)),
                )))
                .when(installed, |r| {
                    r.child(small(button("update-notes", "What's new", false, cx.listener(|this, _, _, cx| this.open_release_page(cx)))))
                })
                .child(small(button(
                    "update-later",
                    "Later",
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.update = None;
                        cx.notify();
                    }),
                )));
        }
        Some(row)
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |id: &'static str, label: &'static str, hint: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_between()
                .gap_6()
                .px_3()
                .py(px(7.))
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(HOVER)))
                .child(label)
                .child(div().text_xs().text_color(rgb(MUTED)).child(hint))
        };
        div()
            .absolute()
            .top(px(50.))
            .right(px(12.))
            .w(px(220.))
            .p_1()
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .shadow_lg()
            .occlude()
            .child(
                item("menu-about", "About Affinity", "")
                    .on_click(cx.listener(|this, _, _, cx| this.open_about(cx))),
            )
            .child(
                item("menu-hide", "Hide to tray", "")
                    .on_click(cx.listener(|this, _, _, cx| this.hide_to_tray(cx))),
            )
            .child(
                item("menu-logs", "Open log folder", "")
                    .on_click(cx.listener(|this, _, _, cx| this.open_log_folder(cx))),
            )
            .child(div().my_1().h(px(1.)).bg(rgb(BORDER)))
            .child(
                item("menu-import", "Import rules…", "")
                    .on_click(cx.listener(|this, _, _, cx| this.choose_import(cx))),
            )
            .child(
                item("menu-export", "Export rules…", "")
                    .on_click(cx.listener(|this, _, _, cx| this.export_rules(cx))),
            )
            .child(div().my_1().h(px(1.)).bg(rgb(BORDER)))
            .child(item("menu-update-now", "Check for updates", "").on_click(cx.listener(|this, _, _, cx| {
                this.menu_open = false;
                this.check_for_updates(true, cx);
            })))
            .child({
                let on = self.config.update_check == Some(true);
                item("menu-update-daily", "Check for updates daily", if on { "On" } else { "Off" })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_update_check(!on, cx)))
            })
            .child(div().my_1().h(px(1.)).bg(rgb(BORDER)))
            .child(
                item("menu-quit", "Quit", "Stops rules")
                    .on_click(cx.listener(|this, _, _, cx| this.quit(cx))),
            )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let header = div()
            .flex()
            .px_4()
            .py_2()
            .text_xs()
            .text_color(rgb(MUTED))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(self.sort_header("PROCESS", SortBy::Name, div().flex_1(), cx))
            .child(self.sort_header("PID", SortBy::Pid, div().w(px(COL_PID)), cx))
            .child(self.sort_header("CPU", SortBy::Cpu, div().w(px(COL_CPU)), cx))
            .child(self.sort_header("MEMORY", SortBy::Memory, div().w(px(COL_MEM)), cx))
            .child(self.sort_header("PRIORITY", SortBy::Priority, div().w(px(COL_PRIORITY)), cx))
            .child(div().w(px(COL_CORES)).child("CORES"));

        let list = uniform_list(
            "procs",
            self.visible.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                let selected_pid = this.selected.as_ref().map(|s| s.0);
                range
                    .filter_map(|row| {
                        let ix = *this.visible.get(row)?;
                        let p = &this.procs[ix];
                        let is_sel = selected_pid == Some(p.pid);
                        let rule_key = this.matches.get(&p.pid).cloned();
                        let parent = this.from_parent.get(&p.pid).copied();
                        // The pill for a saved rule that matches: whether it
                        // applies right now, and why not or how.
                        let rule_pill = rule_key.as_deref().and_then(|k| this.config.rule(k)).map(|r| {
                            let waiting = r.power.summary().filter(|_| !r.power.met(this.on_battery));
                            // Not for a process the rule leaves alone, e.g.
                            // after a change by hand.
                            let in_front = r.front.is_some()
                                && this.front_rule == rule_key
                                && this.managed.get(&key_of(p)).is_some_and(|m| matches!(m.state, Hold::Applied));
                            match waiting {
                                _ if !r.enabled => (false, "rule · disabled".to_string()),
                                Some(when) => (false, format!("rule · {when}")),
                                None if in_front => (true, "rule · in front".into()),
                                None if this.from_parent.contains_key(&p.pid) => (true, format!("rule · via {}", r.exe)),
                                None => match split_key(rule_key.as_deref().unwrap_or_default()).0 {
                                    DEFAULT_PROFILE => (true, "rule".into()),
                                    id => (true, format!("rule · {}", this.config.profile_label(id))),
                                },
                            }
                        });
                        // A system rule for this exe name, and how it stands:
                        // applied, waiting or failed, or disabled.
                        let system_rule = this
                            .helper
                            .rules
                            .iter()
                            .find(|r| r.exe_name().eq_ignore_ascii_case(&p.name))
                            .map(|r| match r.enabled {
                                false => ((SURFACE, MUTED), "system rule · disabled"),
                                true if this.helper.running
                                    && this.helper.status_for(&r.path).is_some_and(|s| s.state == sys::State::Applied) =>
                                {
                                    ((0x1f4d36, 0x8fe3b0), "system rule")
                                }
                                true => ((0x4a3d1c, 0xe6c87a), "system rule · not applied"),
                            });
                        let dim = p.priority.is_none();
                        let stat = this.stats.get(&p.pid);
                        let cpu = stat.and_then(|s| s.cpu).map(format_cpu).unwrap_or_else(|| "—".into());
                        let memory = stat.and_then(|s| s.memory).map(format_bytes).unwrap_or_else(|| "—".into());
                        Some(
                            div()
                                .id(("proc", p.pid))
                                .w_full()
                                .flex()
                                .items_center()
                                .h(px(30.))
                                .px_4()
                                .text_sm()
                                .cursor_pointer()
                                .text_color(if dim { rgb(MUTED) } else { rgb(TEXT) })
                                .when(is_sel, |d| d.bg(rgb(SELECTED)))
                                .when(!is_sel, |d| d.hover(|s| s.bg(rgb(HOVER))))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.picking {
                                        this.pick_trigger(ix, cx);
                                    } else {
                                        this.select(ix, cx);
                                    }
                                }))
                                .on_mouse_down(MouseButton::Right, {
                                    let name = p.name.clone();
                                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                        this.select(ix, cx);
                                        let system = this.selected_system_rule().map(|r| r.path.clone());
                                        this.open_rule_menu(rule_key.clone(), system, parent, name.clone(), ev.position, cx);
                                    })
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .overflow_hidden()
                                        .child(div().truncate().child(p.name.clone()))
                                        .when_some(rule_pill, |d, (on, label)| {
                                            let (bg, fg) = if on { (0x24406e, 0xa9c8ff) } else { (SURFACE, MUTED) };
                                            d.child(
                                                div()
                                                    .text_xs()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(rgb(bg))
                                                    .text_color(rgb(fg))
                                                    .child(label),
                                            )
                                        })
                                        .when_some(system_rule, |d, ((bg, fg), label)| {
                                            d.child(
                                                div()
                                                    .text_xs()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(rgb(bg))
                                                    .text_color(rgb(fg))
                                                    .child(label),
                                            )
                                        }),
                                )
                                .child(div().w(px(COL_PID)).text_color(rgb(MUTED)).child(p.pid.to_string()))
                                .child(div().w(px(COL_CPU)).child(cpu))
                                .child(div().w(px(COL_MEM)).child(memory))
                                .child(
                                    div()
                                        .w(px(COL_PRIORITY))
                                        .child(p.priority.map(Priority::label).unwrap_or("—")),
                                )
                                .child(
                                    div().w(px(COL_CORES)).truncate().child(
                                        p.affinity
                                            .map(|m| format_mask(m, this.system_mask))
                                            .unwrap_or_else(|| "—".into()),
                                    ),
                                ),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.list_scroll)
        .size_full();

        let handle = self.list_scroll.0.borrow().base_handle.clone();
        let list = div()
            .flex_1()
            .min_h(px(0.))
            .relative()
            .child(list)
            .when_some(self.scrollbar("list-scrollbar", &handle, cx), |d, bar| d.child(bar));

        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_w(px(0.))
            .child(header)
            .child(list)
    }

    /// A thin scrollbar over a pane's right edge, following `handle`. The
    /// thumb can be dragged, and clicking the track moves the thumb there.
    /// Nothing is drawn when the pane's contents fit.
    fn scrollbar(&self, id: &'static str, handle: &ScrollHandle, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let view = f32::from(handle.bounds().size.height);
        let max = f32::from(handle.max_offset().y);
        let (top, height) = thumb_geometry(view, max, f32::from(handle.offset().y))?;
        let dragging = self.scroll_drag.as_ref().is_some_and(|d| d.handle.bounds() == handle.bounds());

        let on_track = handle.clone();
        let on_thumb = handle.clone();
        Some(
            div()
                .id(id)
                .absolute()
                .top_0()
                .right_0()
                .bottom_0()
                .w(px(10.))
                .occlude()
                // The track hides mouse moves from the window behind it, so
                // it drives the drag itself while the pointer is over it.
                .on_mouse_move(cx.listener(Self::drag_scrollbar))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                        // Centre the thumb on the click, then drag from there.
                        let y = f32::from(ev.position.y - on_track.bounds().origin.y);
                        let offset = offset_for_thumb(view, max, height, y - height / 2.);
                        on_track.set_offset(gpui::point(on_track.offset().x, px(offset)));
                        this.scroll_drag = Some(ScrollDrag { handle: on_track.clone(), grab: height / 2. });
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id((id, 1usize))
                        .absolute()
                        .right(px(2.))
                        .top(px(top))
                        .w(px(6.))
                        .h(px(height))
                        .rounded_full()
                        .bg(if dragging { rgba(0xffffff66) } else { rgba(0xffffff2e) })
                        .hover(|s| s.bg(rgba(0xffffff52)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                let y = f32::from(ev.position.y - on_thumb.bounds().origin.y);
                                this.scroll_drag = Some(ScrollDrag { handle: on_thumb.clone(), grab: y - top });
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                ),
        )
    }

    /// The pointer moved over core `i`. Coming onto the cores starts the
    /// tooltip delay, unless a tooltip was showing a moment ago (moving
    /// along the grid crosses the gaps between buttons).
    fn hover_core(&mut self, i: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.core_hover_seen = true;
        if self.core_hover.is_none() {
            let now = Instant::now();
            let warm = self.core_tip_left.is_some_and(|t| t.elapsed() < CORE_TIP_DELAY);
            self.core_tip_since = Some(if warm { now.checked_sub(CORE_TIP_DELAY).unwrap_or(now) } else { now });
            if !warm {
                // Repaint once the delay is up, even if the pointer stays still.
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(CORE_TIP_DELAY).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }
        self.core_hover = Some((i, at));
        cx.notify();
    }

    /// The load tooltip for the core button under the pointer. It sits just
    /// left of the pointer, clear of the hand cursor, follows it as it moves
    /// and shows the load as it updates.
    fn render_core_tip(&self, window: &Window) -> Option<Div> {
        let (i, at) = self.core_hover?;
        if self.core_tip_since.is_none_or(|t| t.elapsed() < CORE_TIP_DELAY) {
            return None;
        }
        let text = match self.core_load.get(i) {
            Some(load) => format!("Core {i}: {:.0}% busy", load * 100.),
            None => format!("Core {i}: load not available"),
        };
        let right = window.viewport_size().width - at.x + px(10.);
        Some(tip_box(text).absolute().right(right).top(at.y - px(11.)))
    }

    /// Moves a dragged scrollbar thumb with the mouse; ends the drag once the
    /// button is up (including if it was released outside the window).
    fn drag_scrollbar(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = &self.scroll_drag else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.scroll_drag = None;
            cx.notify();
            return;
        }
        let h = &drag.handle;
        let view = f32::from(h.bounds().size.height);
        let max = f32::from(h.max_offset().y);
        if let Some((_, height)) = thumb_geometry(view, max, f32::from(h.offset().y)) {
            let top = f32::from(ev.position.y - h.bounds().origin.y) - drag.grab;
            h.set_offset(gpui::point(h.offset().x, px(offset_for_thumb(view, max, height, top))));
            cx.notify();
        }
    }

    /// A column header that sorts the list by its column when clicked.
    fn sort_header(&self, label: &'static str, by: SortBy, cell: Div, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.sort_by == by;
        cell.child(
            div()
                .id(label)
                .flex()
                .gap_1()
                .cursor_pointer()
                .when(active, |d| d.text_color(rgb(TEXT)))
                .hover(|s| s.text_color(rgb(TEXT)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_sort(by, cx)))
                .child(label)
                .when(active, |d| d.child(if matches!(by, SortBy::Name | SortBy::Pid) { "▴" } else { "▾" })),
        )
    }

    /// The CPU affinity grid (presets, per-core load) and the priority chips,
    /// editing `edit_mask` and `edit_priority`. The "Don't change" chip
    /// (`None`) leaves the priority alone. `current` is the selected
    /// process's priority right now, shown in the section title.
    fn render_pickers(&self, current: Option<Priority>, cx: &mut Context<Self>) -> (Div, Div) {
        let cores = (0..usize::BITS as usize)
            .filter(|i| self.system_mask & (1 << i) != 0)
            .map(|i| {
                let on = self.edit_mask & (1 << i) != 0;
                let load = self.core_load.get(i).copied();
                div()
                    .id(("core", i))
                    // Shows the core's load next to the pointer (`render_core_tip`).
                    .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                        this.hover_core(i, ev.position, cx)
                    }))
                    .relative()
                    .overflow_hidden()
                    .w(px(38.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .text_xs()
                    .cursor_pointer()
                    .border_1()
                    .when(on, |d| d.bg(rgb(ACCENT)).border_color(rgb(ACCENT)).text_color(rgb(0xffffff)))
                    .when(!on, |d| {
                        d.bg(rgb(SURFACE))
                            .border_color(rgb(BORDER))
                            .text_color(rgb(MUTED))
                            .hover(|s| s.bg(rgb(HOVER)))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_mask ^= 1 << i;
                        cx.notify();
                    }))
                    .when_some(load, |d, load| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(26. * load))
                                .bg(if on { rgba(0xffffff40) } else { rgba(ACCENT << 8 | 0x59) }),
                        )
                    })
                    .child(div().relative().child(i.to_string()))
            });

        let n = self.system_mask.count_ones() as usize;
        let half_lo: usize = (0..n / 2).fold(0, |m, i| m | 1 << i) & self.system_mask;
        let half_hi = self.system_mask & !half_lo;
        let even: usize = (0..n).step_by(2).fold(0, |m, i| m | 1 << i) & self.system_mask;
        let odd = self.system_mask & !even;

        let presets = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .when(self.edit_in_front, |d| {
                let normal = self.edit_normal.0;
                d.child(chip("p-same", "Same as normal", self.edit_mask == normal, cx.listener(move |this, _, _, cx| {
                    this.edit_mask = normal;
                    cx.notify();
                })))
            })
            .child(chip("p-all", "All", self.edit_mask == self.system_mask, cx.listener(|this, _, _, cx| {
                this.edit_mask = this.system_mask;
                cx.notify();
            })))
            .child(chip("p-lo", "First half", self.edit_mask == half_lo, cx.listener(move |this, _, _, cx| {
                this.edit_mask = half_lo;
                cx.notify();
            })))
            .child(chip("p-hi", "Second half", self.edit_mask == half_hi, cx.listener(move |this, _, _, cx| {
                this.edit_mask = half_hi;
                cx.notify();
            })))
            .child(chip("p-even", "Even", self.edit_mask == even, cx.listener(move |this, _, _, cx| {
                this.edit_mask = even;
                cx.notify();
            })))
            .child(chip("p-odd", "Odd", self.edit_mask == odd, cx.listener(move |this, _, _, cx| {
                this.edit_mask = odd;
                cx.notify();
            })))
            // A starting point for picking a few cores by hand; Apply and
            // Save refuse an empty pick.
            .child(chip("p-none", "None", self.edit_mask == 0, cx.listener(|this, _, _, cx| {
                this.edit_mask = 0;
                cx.notify();
            })));

        let keep_label = if self.edit_in_front { "Same as normal" } else { "Don't change" };
        let keep = chip("prio-keep", keep_label, self.edit_priority.is_none(), cx.listener(|this, _, _, cx| {
            this.edit_priority = None;
            cx.notify();
        }));
        let priorities = div().flex().flex_wrap().gap_1().child(keep).children(Priority::ALL.map(|p| {
            chip(
                SharedString::from(format!("prio-{}", p.label())),
                p.label(),
                self.edit_priority == Some(p),
                cx.listener(move |this, _, _, cx| {
                    this.edit_priority = Some(p);
                    cx.notify();
                }),
            )
        }));

        let affinity = section(
            format!("CPU affinity · {} of {}", self.edit_mask.count_ones(), n),
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().flex().flex_wrap().gap_1().children(cores))
                .when(!self.core_load.is_empty(), |d| {
                    d.child(div().text_xs().text_color(rgb(MUTED)).child("Bars show each core's load right now."))
                })
                .child(presets),
        );
        let title = match current {
            Some(p) => format!("Priority · now {}", p.label()),
            None => "Priority".to_string(),
        };
        (affinity, section(title, priorities))
    }

    /// The detail panel while a saved rule is open for editing.
    fn render_rule_editor(&self, panel: Stateful<Div>, key: &str, rule: &Rule, cx: &mut Context<Self>) -> Stateful<Div> {
        let (affinity, priority) = self.render_pickers(None, cx);
        let matching = || self.matches.iter().filter(|(_, k)| **k == key).map(|(pid, _)| pid);
        let children = matching().filter(|pid| self.from_parent.contains_key(pid)).count();
        let running = match children {
            0 => format!("Applies to {} running now", matching().count()),
            n => format!("Applies to {} running now, plus {n} started by it", matching().count() - n),
        };
        let scope = match &rule.path {
            Some(p) => format!("Only {p}"),
            None => format!("Any process named {}", rule.exe),
        };
        let tab = |id: &'static str, label: &'static str, front: bool, cx: &mut Context<Self>| {
            chip(id, label, self.edit_in_front == front, cx.listener(move |this, _, _, cx| {
                this.show_front_settings(front);
                cx.notify();
            }))
        };
        let settings_for = section(
            "Settings".into(),
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(tab("edit-normal", "Normally", false, cx))
                        .child(tab("edit-front", "While in front", true, cx)),
                )
                .when(self.edit_in_front, |d| {
                    d.child(div().text_xs().text_color(rgb(MUTED)).child(
                        "Used while one of the program's windows is the active one. Whatever is the same as normal follows the normal settings.",
                    ))
                }),
        );
        let power = section(
            "Applies".into(),
            div().flex().flex_wrap().gap_1().children(
                [("power-always", "Always", Power::Always), ("power-battery", "On battery", Power::Battery), ("power-mains", "On mains", Power::Mains)]
                    .map(|(id, label, p)| {
                        chip(id, label, self.edit_power == p, cx.listener(move |this, _, _, cx| {
                            this.edit_power = p;
                            cx.notify();
                        }))
                    }),
            ),
        );
        let children = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(checkbox(
                "edit-children",
                "Also apply to child processes",
                self.edit_children,
                cx.listener(|this, _, _, cx| {
                    this.edit_children = !this.edit_children;
                    cx.notify();
                }),
            ))
            .child(div().text_xs().text_color(rgb(MUTED)).child(
                "Everything the program starts, even after it closes. Programs with a rule of their own keep that one.",
            ));
        panel
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xs().text_color(rgb(MUTED)).child("EDIT SAVED RULE"))
                    .child(div().text_lg().text_color(rgb(TEXT)).truncate().child(rule.exe.clone()))
                    .child(div().text_xs().text_color(rgb(MUTED)).truncate().child(scope))
                    .child(div().text_xs().text_color(rgb(MUTED)).child(running)),
            )
            .child(settings_for)
            .child(affinity)
            .child(priority)
            .child(power)
            .child(children)
            .when(!self.config.profiles.is_empty(), |d| {
                d.child(section(
                    "Profile".into(),
                    self.profile_chips("edit-in", self.edit_profile, |this, id| this.edit_profile = id, cx),
                ))
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button("save-rule", "Save rule", true, cx.listener(|this, _, _, cx| this.save_rule(cx))))
                    .child(button("cancel-edit", "Cancel", false, cx.listener(|this, _, _, cx| this.stop_editing(cx)))),
            )
            .child(self.saved_rule_buttons(key, rule, false, cx))
    }

    /// Small buttons for a saved rule: Edit (unless it's already open),
    /// Disable or Enable, and Remove.
    fn saved_rule_buttons(&self, key: &str, rule: &Rule, with_edit: bool, cx: &mut Context<Self>) -> Div {
        let small = |b: Stateful<Div>| b.px_2().py_1().text_xs();
        let on = rule.enabled;
        let (edit_key, toggle_key, remove_key) = (key.to_string(), key.to_string(), key.to_string());
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .when(with_edit, |d| {
                d.child(small(button("act-edit", "Edit rule", false, cx.listener(move |this, _, _, cx| {
                    this.edit_rule(edit_key.clone(), cx)
                }))))
            })
            .child(small(button(
                "act-toggle",
                if on { "Disable rule" } else { "Enable rule" },
                false,
                cx.listener(move |this, _, _, cx| this.set_rule_enabled(toggle_key.clone(), !on, cx)),
            )))
            .child(
                small(button("act-remove", "Remove rule", false, cx.listener(move |this, _, _, cx| {
                    this.remove_rule(remove_key.clone(), cx)
                })))
                .text_color(rgb(ERROR)),
            )
    }

    /// The selected process's saved and system rules, with buttons to edit,
    /// disable or remove them. `None` when it has neither.
    fn render_rule_actions(&self, cx: &mut Context<Self>) -> Option<Div> {
        let pid = self.selected.as_ref()?.0;
        let saved = self.matches.get(&pid).and_then(|k| Some((k.clone(), self.config.rule(k)?.clone())));
        let system = self.selected_system_rule().cloned();
        if saved.is_none() && system.is_none() {
            return None;
        }
        let small = |b: Stateful<Div>| b.px_2().py_1().text_xs();
        let heading = |text: String| div().text_xs().text_color(rgb(MUTED)).truncate().child(text);
        let mut col = div().flex().flex_col().gap_2();
        if let Some((key, rule)) = &saved {
            let state = if rule.enabled { "" } else { " · disabled" };
            let profile = match split_key(key).0 {
                DEFAULT_PROFILE => String::new(),
                id => format!(" · {}", self.config.profile_label(id)),
            };
            let conditions = conditions(rule, self.system_mask);
            col = col
                .child(heading(format!("SAVED RULE{state}{profile} · {}", rule.label())))
                .when(!conditions.is_empty(), |d| d.child(heading(capitalize(&conditions.join(" · ")))))
                .when(self.from_parent.contains_key(&pid), |d| {
                    d.child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                        "Applies because {} started this process. Apply & remember gives it a rule of its own.",
                        rule.exe
                    )))
                })
                .child(self.saved_rule_buttons(key, rule, true, cx));
        }
        if let Some(rule) = system {
            let on = rule.enabled;
            let state = if on { "" } else { " · disabled" };
            let (toggle_path, remove_path) = (rule.path.clone(), rule.path.clone());
            col = col
                .child(heading(format!("SYSTEM RULE{state} · {}", rule.exe_name())))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(small(button(
                            "act-sys-toggle",
                            if on { "Disable system rule" } else { "Enable system rule" },
                            false,
                            cx.listener(move |this, _, _, cx| this.set_system_rule_enabled(toggle_path.clone(), !on, cx)),
                        )))
                        .child(
                            small(button("act-sys-remove", "Remove system rule", false, cx.listener(move |this, _, _, cx| {
                                this.remove_system_rule(remove_path.clone(), cx)
                            })))
                            .text_color(rgb(ERROR)),
                        ),
                )
                .child(div().text_xs().text_color(rgb(MUTED)).child("System rules ask for administrator approval."));
        }
        Some(col)
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .id("detail")
            .size_full()
            .flex()
            .flex_col()
            .gap_5()
            .p_4()
            .overflow_y_scroll()
            .track_scroll(&self.detail_scroll)
            // Scrolling moves the cores from under a still pointer, which no
            // mouse move reports.
            .on_scroll(cx.listener(|this, _, _, cx| {
                this.core_tip_since = None;
                this.core_tip_left = None;
                if this.core_hover.take().is_some() {
                    cx.notify();
                }
            }));

        let editing = self.editing.as_ref().and_then(|k| Some((k.clone(), self.config.rule(k)?.clone())));
        let profile = self.profile_open.and_then(|id| self.config.profile(id)).cloned();
        let panel = match (&editing, &self.selected) {
            (Some((key, rule)), _) => self.render_rule_editor(panel, key, rule, cx),
            (None, None) if profile.is_some() => panel.children(profile.map(|p| self.render_profile(&p, cx))),
            (None, None) => panel.child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("Select a process to change its CPU cores and priority."),
            ),
            (None, Some((pid, name))) => {
                let current = self.procs.iter().find(|p| p.pid == *pid).and_then(|p| p.priority);
                let (affinity, priority_section) = self.render_pickers(current, cx);

                panel
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_lg().text_color(rgb(TEXT)).truncate().child(name.clone()))
                            .child(div().text_xs().text_color(rgb(MUTED)).child({
                                let stat = self.stats.get(pid);
                                let mut line = format!("PID {pid}");
                                if let Some(cpu) = stat.and_then(|s| s.cpu) {
                                    line += &format!(" · CPU {}", format_cpu(cpu));
                                }
                                if let Some(memory) = stat.and_then(|s| s.memory) {
                                    line += &format!(" · {}", format_bytes(memory));
                                }
                                line
                            })),
                    )
                    .child(affinity)
                    .child(priority_section)
                    .when(self.edit_priority == Some(Priority::Realtime), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(rgb(WARN))
                                .child(if self.elevated {
                                    "Realtime can starve the rest of the system."
                                } else {
                                    "Windows only allows Realtime with admin rights, which Affinity runs without, so it uses High."
                                }),
                        )
                    })
                    .child(if self.selected_writable {
                        div()
                            .flex()
                            .gap_2()
                            .child(button("apply", "Apply", true, cx.listener(|this, _, _, cx| {
                                this.apply_selected(false, cx)
                            })))
                            .child(button("remember", "Apply & remember", false, cx.listener(|this, _, _, cx| {
                                this.apply_selected(true, cx)
                            })))
                    } else {
                        self.render_system_rule_offer(cx)
                    })
                    .when(self.selected_writable && self.selected_path.is_some(), |d| {
                        let path = self.selected_path.clone().unwrap_or_default();
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(checkbox(
                                    "match-path",
                                    "Remember for this path only",
                                    self.match_path,
                                    cx.listener(|this, _, _, cx| {
                                        this.match_path = !this.match_path;
                                        cx.notify();
                                    }),
                                ))
                                .when(self.match_path, |d| {
                                    d.child(div().text_xs().text_color(rgb(MUTED)).truncate().child(path))
                                }),
                        )
                    })
                    .when(self.selected_writable && !self.config.profiles.is_empty(), |d| {
                        d.child(section(
                            "Remember in profile".into(),
                            self.profile_chips("save-in", self.save_to, |this, id| this.save_to = id, cx),
                        ))
                    })
                    .when_some(self.render_rule_actions(cx), |d, actions| d.child(actions))
            }
        };

        let panel = match &self.status {
            Some(s) => panel.child(
                div()
                    .text_xs()
                    .text_color(if s.error { rgb(ERROR) } else { rgb(OK) })
                    .child(s.text.clone()),
            ),
            None => panel,
        };

        let panel = panel.child(self.render_rules(cx)).child(self.render_system_rules(cx));
        div()
            .w(px(340.))
            .flex_none()
            .relative()
            .bg(rgb(PANEL))
            .border_l_1()
            .border_color(rgb(BORDER))
            .child(panel)
            .when_some(self.scrollbar("detail-scrollbar", &self.detail_scroll, cx), |d, bar| d.child(bar))
    }

    /// In place of Apply, for a process Affinity can't change itself.
    fn render_system_rule_offer(&self, cx: &mut Context<Self>) -> Div {
        let note = |text: String| div().text_xs().text_color(rgb(MUTED)).child(text);
        let denied = self.selected_path.as_deref().and_then(sys::denied_reason);
        let col = div().flex().flex_col().gap_2().child(
            div()
                .text_xs()
                .text_color(rgb(WARN))
                .child("Affinity can't change this process itself: it runs as a service or as administrator."),
        );
        match (&self.selected_path, denied) {
            (None, _) => col.child(note("Windows won't say where its program file is, so it can't have a system rule.".into())),
            (Some(_), Some(reason)) => col.child(note(format!("No system rule allowed: {reason}."))),
            (Some(_), None) if !self.helper.installed => {
                col.child(note("Turn on the system helper (under System rules, below) to manage it with a system rule.".into()))
            }
            (Some(path), None) => col
                .child(button("system-rule", "Apply as system rule", true, cx.listener(|this, _, _, cx| {
                    this.apply_as_system_rule(cx)
                })))
                .child(note(format!(
                    "Asks for administrator approval. The helper then applies it now and whenever {path} starts."
                ))),
        }
    }

    fn render_system_rules(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let note = |text: String, color: u32| div().text_xs().text_color(rgb(color)).child(text);
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("SYSTEM RULES ({})", self.helper.rules.len())),
            )
            .child(checkbox(
                "helper-enabled",
                "System helper",
                self.helper.installed,
                cx.listener(|this, _, _, cx| this.toggle_helper(cx)),
            ));

        let body = if !self.helper.installed {
            div().child(note(
                "Optional, for services such as audiodg.exe that Affinity can't change itself. The helper runs \
                 as SYSTEM and applies only the system rules you approve here, each with an administrator prompt."
                    .into(),
                MUTED,
            ))
        } else {
            let version = self.helper.version.clone().unwrap_or_else(|| "?".into());
            let with_app = self.helper.mode == sys::Mode::WithApp;
            let state = if self.helper_busy {
                note("Waiting for administrator approval…".into(), MUTED)
            } else if self.helper.running {
                note(format!("Helper running as SYSTEM · v{version}"), OK)
            } else if with_app {
                match self.helper_start.as_ref().and_then(|(_, e)| e.as_ref()) {
                    Some(e) => note(format!("Couldn't start the helper: {e}"), ERROR),
                    None => note("Starting the helper…".into(), MUTED),
                }
            } else {
                note("Helper installed but not running. It starts with Windows.".into(), WARN)
            };
            let mode_toggle = checkbox(
                "helper-with-app",
                "Run the helper only while Affinity runs",
                with_app,
                cx.listener(move |this, _, _, cx| {
                    let next = if with_app { sys::Mode::Always } else { sys::Mode::WithApp };
                    this.set_helper_mode(next, cx)
                }),
            );
            let mode_note = note(
                if with_app {
                    "System rules apply while Affinity is open, including in the tray. The helper stops a few \
                     seconds after you quit Affinity; processes keep the cores it set."
                } else {
                    "System rules apply from boot, before anyone logs on, whether or not Affinity is open."
                }
                .into(),
                MUTED,
            );
            let mut col = div().flex().flex_col().gap_1().child(state).child(mode_toggle).child(mode_note);
            let version_differs = self.helper.version.as_deref() != Some(sys::VERSION);
            if version_differs && !self.helper_busy {
                let own = Self::installed_copy();
                let mut text = format!("The helper is v{version} and Affinity is v{}.", sys::VERSION);
                if !own {
                    text += " The installer updates both.";
                }
                col = col.child(note(text, WARN));
                if own {
                    col = col.child(
                        div().flex().child(
                            button("update-helper", "Update helper", false, cx.listener(|this, _, _, cx| this.update_helper(cx)))
                                .px_2()
                                .py_1()
                                .text_xs(),
                        ),
                    );
                }
            }
            if self.helper.rules.is_empty() {
                col = col.child(note(
                    "Select a service in the list, then use “Apply as system rule”.".into(),
                    MUTED,
                ));
            }
            col.children(self.helper.rules.iter().map(|r| {
                let path = r.path.clone();
                let summary = [
                    r.affinity.map(|m| format!("Cores {}", format_mask(m as usize, self.system_mask))),
                    r.priority.map(|p| from_system_priority(p).label().to_string()),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
                let (text, color) = match self.helper.status_for(&r.path) {
                    _ if !r.enabled => ("Disabled: not applied".to_string(), MUTED),
                    Some(s) => match s.state {
                        sys::State::Applied => (format!("Applied ({} running)", s.detail), OK),
                        sys::State::Waiting => ("Not running".to_string(), MUTED),
                        sys::State::Skipped => (format!("Left alone: {}", s.detail), WARN),
                        sys::State::Failed => (format!("Couldn't apply: {}", s.detail), ERROR),
                    },
                    None => ("Not checked yet".to_string(), MUTED),
                };
                let (menu_path, name) = (r.path.clone(), r.exe_name().to_string());
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(SURFACE))
                    .child(
                        div()
                            .id(SharedString::from(format!("sys-{}", r.path)))
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    this.open_rule_menu(None, Some(menu_path.clone()), None, name.clone(), ev.position, cx)
                                }),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(if r.enabled { TEXT } else { MUTED }))
                                    .truncate()
                                    .child(r.exe_name().to_string()),
                            )
                            .child(div().text_xs().text_color(rgb(MUTED)).truncate().child(summary))
                            .child(div().text_xs().text_color(rgb(color)).truncate().child(text)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("rm-sys-{}", r.path)))
                            .px_2()
                            .rounded_sm()
                            .text_color(rgb(MUTED))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(ERROR)))
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_system_rule(path.clone(), cx)))
                            .child("✕"),
                    )
            }))
        };
        div().flex().flex_col().gap_2().child(header).child(body)
    }

    /// One profile's rules, as rows that open the editor.
    fn render_rule_rows(&self, profile: u32, rules: &[Rule], cx: &mut Context<Self>) -> Div {
        div().flex().flex_col().gap_1().children(rules.iter().map(|r| {
            let key = rule_key(profile, r);
            let summary = rule_summary(r, self.system_mask);
            let conditions = conditions(r, self.system_mask);
            let problem = if self.rule_needs_helper(&key) {
                Some("Can't change it directly: make it a system rule".to_string())
            } else {
                self.rule_problem(&key)
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(if self.editing.as_deref() == Some(key.as_str()) { SELECTED } else { SURFACE }))
                .child(
                    div()
                        .id(SharedString::from(format!("edit-{key}")))
                        .flex_1()
                        .min_w(px(0.))
                        .cursor_pointer()
                        .on_click({
                            let key = key.clone();
                            cx.listener(move |this, _, _, cx| this.edit_rule(key.clone(), cx))
                        })
                        .on_mouse_down(MouseButton::Right, {
                            let (key, name) = (key.clone(), r.label().to_string());
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                this.open_rule_menu(Some(key.clone()), None, None, name.clone(), ev.position, cx)
                            })
                        })
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(if r.enabled { TEXT } else { MUTED }))
                                .truncate()
                                .child(r.label().to_string()),
                        )
                        .child(div().text_xs().text_color(rgb(MUTED)).truncate().child(if r.enabled {
                            summary
                        } else {
                            format!("Disabled · {summary}")
                        }))
                        .when(!conditions.is_empty(), |d| {
                            let text = capitalize(&conditions.join(" · "));
                            d.child(div().text_xs().text_color(rgb(MUTED)).truncate().child(text))
                        })
                        .when_some(problem, |d, text| {
                            d.child(div().text_xs().text_color(rgb(ERROR)).truncate().child(text))
                        }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("rm-{key}")))
                        .px_2()
                        .rounded_sm()
                        .text_color(rgb(MUTED))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(ERROR)))
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_rule(key.clone(), cx)))
                        .child("✕"),
                )
        }))
    }

    fn render_rules(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count: usize = self.config.rule_sets().map(|(_, rules)| rules.len()).sum();
        let hint = (count == 0).then(|| {
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .child("“Apply & remember” saves a rule. Rules are re-applied whenever that program starts.")
        });
        let body = if self.config.profiles.is_empty() {
            self.render_rule_rows(DEFAULT_PROFILE, &self.config.rules, cx)
        } else {
            self.render_profile_list(cx)
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("SAVED RULES ({count})")),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(checkbox(
                        "notify-rules",
                        "Notify",
                        self.config.notify_rules,
                        cx.listener(|this, _, _, cx| this.toggle_notify(cx)),
                    ))
                    .child(checkbox(
                        "rules-enabled",
                        "Apply rules",
                        self.config.rules_enabled,
                        cx.listener(|this, _, _, cx| this.set_rules_enabled(!this.config.rules_enabled, cx)),
                    )),
            );
        div().flex().flex_col().gap_2().child(header).children(hint).child(body).child(
            div().flex().child(
                button("new-profile", "+ New profile", false, cx.listener(|this, _, _, cx| this.add_profile(cx)))
                    .px_2()
                    .py_1()
                    .text_xs(),
            ),
        )
    }
}

impl EntityInputHandler for AffinityApp {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.bytes_from_utf16(&range);
        *adjusted_range = Some(self.byte_to_utf16(bytes.start)..self.byte_to_utf16(bytes.end));
        Some(self.typed()[bytes].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.byte_to_utf16(self.typed().len());
        Some(UTF16Selection { range: end..end, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|r| self.byte_to_utf16(r.start)..self.byte_to_utf16(r.end))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target_range(range);
        self.marked = None;
        self.set_typed_range(range, text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target_range(range);
        let start = range.start;
        self.set_typed_range(range, new_text, cx);
        let end = start + new_text.chars().filter(|c| !c.is_control()).map(char::len_utf8).sum::<usize>();
        self.marked = (end > start).then_some(start..end);
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Good enough to place the IME candidate window under the box.
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.byte_to_utf16(self.typed().len()))
    }
}

impl Render for AffinityApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_move(cx.listener(Self::drag_scrollbar))
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                // Core buttons handle the move first; if none did, the
                // pointer isn't over a core any more.
                if !this.core_hover_seen && this.core_hover.take().is_some() {
                    let shown = this.core_tip_since.is_some_and(|t| t.elapsed() >= CORE_TIP_DELAY);
                    this.core_tip_left = shown.then(Instant::now);
                    this.core_tip_since = None;
                    cx.notify();
                }
                this.core_hover_seen = false;
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.scroll_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font_family("Segoe UI")
            .relative()
            .child(self.render_toolbar(cx))
            .when_some(self.render_update_bar(cx), |root, bar| root.child(bar))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h(px(0.))
                    .child(self.render_list(cx))
                    .child(self.render_detail(cx)),
            )
            .when(self.menu_open, |root| {
                root.child(
                    // Invisible backdrop: any click outside the menu closes it
                    // (including on the hamburger button, so it toggles).
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.menu_open = false;
                                cx.notify();
                            }),
                        ),
                )
                .child(self.render_menu(cx))
            })
            .when_some(self.about, |root, tab| root.child(self.render_about(tab, cx)))
            .when_some(self.import.as_ref(), |root, import| root.child(self.render_import(import, cx)))
            .when_some(self.render_rule_menu(window, cx), |root, menu| root.child(menu))
            .when_some(self.render_core_tip(window), |root, tip| root.child(tip))
    }
}

/// Keeps rule notifications from flooding the notification centre when a
/// program restarts in a loop: each program at most once a minute, and at
/// most `PER_MINUTE` in all. Held-back ones are counted into the next.
#[derive(Default)]
struct Notes {
    per_exe: HashMap<String, std::time::Instant>,
    recent: std::collections::VecDeque<std::time::Instant>,
    held_back: u32,
}

impl Notes {
    const PER_EXE: Duration = Duration::from_secs(60);
    const PER_MINUTE: usize = 3;

    /// Whether to show a notification for `exe` now.
    fn allow(&mut self, exe: &str, now: std::time::Instant) -> bool {
        let minute = Duration::from_secs(60);
        self.recent.retain(|t| now.duration_since(*t) < minute);
        self.per_exe.retain(|_, t| now.duration_since(*t) < Self::PER_EXE);
        let key = exe.to_lowercase();
        if self.per_exe.contains_key(&key) || self.recent.len() >= Self::PER_MINUTE {
            self.held_back += 1;
            return false;
        }
        self.per_exe.insert(key, now);
        self.recent.push_back(now);
        true
    }
}

/// "cores 0-3, High", for logs and notifications.
fn key_of(p: &ProcInfo) -> ProcKey {
    ProcKey { pid: p.pid, started: p.started }
}

fn describe(mask: Option<usize>, priority: Option<Priority>, system: usize) -> String {
    let mut parts = Vec::new();
    if let Some(m) = mask {
        parts.push(format!("cores {}", proc::format_mask(m, system)));
    }
    if let Some(p) = priority {
        parts.push(p.label().to_string());
    }
    if parts.is_empty() { "no change".into() } else { parts.join(", ") }
}

/// A rule's normal settings, for its summaries: "Cores 0-7 · High".
fn rule_summary(rule: &Rule, system: usize) -> String {
    let cores = rule.affinity.map(|m| format!("Cores {}", format_mask(m as usize, system)));
    cores.into_iter().chain(rule.priority.map(|p| p.label().to_string())).collect::<Vec<_>>().join(" · ")
}

/// A rule's conditions, for its summaries: "in front: cores 0-7, High",
/// "on battery only", "children too".
fn conditions(rule: &Rule, system: usize) -> Vec<String> {
    let front = rule.front.map(|f| {
        format!("in front: {}", describe(f.affinity.map(|m| m as usize & system), f.priority, system))
    });
    let children = rule.children.then(|| "children too".to_string());
    front.into_iter().chain(rule.power.summary().map(str::to_string)).chain(children).collect()
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// System rules have no Realtime (see `affinity_helper::Priority`).
fn to_system_priority(p: Priority) -> Option<sys::Priority> {
    Some(match p {
        Priority::Idle => sys::Priority::Idle,
        Priority::BelowNormal => sys::Priority::BelowNormal,
        Priority::Normal => sys::Priority::Normal,
        Priority::AboveNormal => sys::Priority::AboveNormal,
        Priority::High => sys::Priority::High,
        Priority::Realtime => return None,
    })
}

fn from_system_priority(p: sys::Priority) -> Priority {
    match p {
        sys::Priority::Idle => Priority::Idle,
        sys::Priority::BelowNormal => Priority::BelowNormal,
        sys::Priority::Normal => Priority::Normal,
        sys::Priority::AboveNormal => Priority::AboveNormal,
        sys::Priority::High => Priority::High,
    }
}

// ---------- small widgets ----------

fn section(title: String, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_xs().text_color(rgb(MUTED)).child(title.to_uppercase()))
        .child(body)
}

fn chip(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .text_xs()
        .cursor_pointer()
        .border_1()
        .when(active, |d| d.bg(rgb(SELECTED)).border_color(rgb(ACCENT)).text_color(rgb(TEXT)))
        .when(!active, |d| {
            d.bg(rgb(SURFACE))
                .border_color(rgb(BORDER))
                .text_color(rgb(MUTED))
                .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(TEXT)))
        })
        .on_click(on_click)
        .child(label.into())
}

fn button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (bg, hover): (Hsla, Hsla) = if primary {
        (rgb(ACCENT).into(), rgb(0x6aa2ff).into())
    } else {
        (rgb(SURFACE).into(), rgb(HOVER).into())
    };
    div()
        .id(id)
        .px_4()
        .py_2()
        .rounded_md()
        .text_sm()
        .cursor_pointer()
        .bg(bg)
        .when(!primary, |d| d.border_1().border_color(rgb(BORDER)))
        .text_color(rgb(0xffffff))
        .hover(move |s| s.bg(hover))
        .on_click(on_click)
        .child(label)
}

fn checkbox(
    id: &'static str,
    label: &'static str,
    checked: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .size(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .border_1()
                .text_xs()
                .when(checked, |d| d.bg(rgb(ACCENT)).border_color(rgb(ACCENT)).child("✓"))
                .when(!checked, |d| d.border_color(rgb(MUTED))),
        )
        .child(label)
}

fn main() {
    // Before anything else, the log included: an elevated Affinity would
    // write its log and settings in folders any program of this user can
    // redirect, so those writes could be steered into protected files.
    if win::run_as_administrator() {
        win::show_message(
            "Affinity doesn't run as administrator, so that other programs can't misuse its rights.\n\n\
             Start it normally instead. For services and other protected programs, turn on the system helper \
             in Affinity.",
        );
        return;
    }
    // Least privilege: keep only what changing priorities needs. Matters
    // with UAC off, where every program is elevated and the token carries
    // SeDebugPrivilege and friends. (Services are the helper's job.)
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        sys::log::set_file(PathBuf::from(dir).join("AffinityTool").join("app.log"));
    }
    // Tells a system helper set to run only while Affinity runs that we do.
    if let Err(e) = sys::presence::hold() {
        sys::log::write(&format!("couldn't create the running marker: {e}"));
    }
    if let Err(e) = win::drop_unneeded_privileges() {
        sys::log::write(&format!("couldn't drop privileges: {e}"));
    }
    let elevated = win::is_elevated();
    sys::log::write(&format!("Affinity v{} started, elevated: {elevated}", env!("CARGO_PKG_VERSION")));
    if let Err(e) = sys::elevation() {
        sys::log::write(&format!("couldn't check for administrator rights: {}", e.message()));
    }

    // A second launch just asks the running instance to show its window.
    let win::Instance::First(show_signal) = win::claim_single_instance() else {
        sys::log::write("Affinity is already running; asked it to show its window, exiting");
        return;
    };
    // Launched at login: start hidden in the tray.
    let start_hidden = std::env::args().any(|a| a == config::MINIMIZED_ARG);
    if start_hidden {
        sys::log::write("started hidden in the tray (launched at logon)");
    }

    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1040.), px(640.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(win::WINDOW_TITLE.into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(820.), px(460.))),
                app_id: Some("AffinityTool".into()),
                show: !start_hidden,
                focus: !start_hidden,
                ..Default::default()
            },
            move |window, cx| {
                let hwnd = Hwnd::of(window);
                // The close button hides to the tray; "Quit" in the tray exits.
                window.on_window_should_close(cx, move |_, _| {
                    if let Some(h) = hwnd {
                        h.hide();
                        return false;
                    }
                    true
                });
                let handle = window.window_handle();
                cx.new(|cx| {
                    let mut app = AffinityApp::new(show_signal, elevated, cx);
                    app.hwnd = hwnd;
                    app.window = Some(handle);
                    app.placed = !start_hidden;
                    window.focus(&app.focus, cx);
                    app
                })
            },
        )
        .detach_and_log_err(cx);
        if !start_hidden {
            cx.activate(true);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollbar_thumb_follows_the_scroll_position() {
        // Everything fits: no scrollbar.
        assert_eq!(thumb_geometry(400., 0., 0.), None);
        // Twice the view's height: a half-height thumb at the top, then the bottom.
        assert_eq!(thumb_geometry(400., 400., 0.), Some((0., 200.)));
        assert_eq!(thumb_geometry(400., 400., -400.), Some((200., 200.)));
        // A very long list still gets a thumb big enough to grab.
        let (_, h) = thumb_geometry(400., 100_000., 0.).unwrap();
        assert_eq!(h, 24.);
        // Dragging the thumb is the inverse, and stops at both ends.
        assert_eq!(offset_for_thumb(400., 400., 200., 100.), -200.);
        assert_eq!(offset_for_thumb(400., 400., 200., -50.), 0.);
        assert_eq!(offset_for_thumb(400., 400., 200., 999.), -400.);
    }

    #[test]
    fn cpu_percent_is_a_share_of_the_machine() {
        // One full core for one second on an 8-core machine: 12.5%.
        assert_eq!(cpu_percent(10_000_000, Duration::from_secs(1), 8), Some(12.5));
        // Every core busy: 100%, and rounding past it is capped.
        assert_eq!(cpu_percent(80_000_000, Duration::from_secs(1), 8), Some(100.0));
        assert_eq!(cpu_percent(90_000_000, Duration::from_secs(1), 8), Some(100.0));
        assert_eq!(cpu_percent(0, Duration::from_secs(2), 8), Some(0.0));
        assert_eq!(cpu_percent(5, Duration::ZERO, 8), None);
    }

    #[test]
    fn formats_cpu_and_memory() {
        assert_eq!(format_cpu(0.01), "0%");
        assert_eq!(format_cpu(0.44), "0.4%");
        assert_eq!(format_cpu(12.4), "12%");
        assert_eq!(format_bytes(840 * 1024), "840 KB");
        assert_eq!(format_bytes(12 * 1024 * 1024 + 512 * 1024), "12.5 MB");
        assert_eq!(format_bytes(310 * 1024 * 1024), "310 MB");
        assert_eq!(format_bytes(1_331_439_861), "1.24 GB");
    }

    #[test]
    fn notifications_are_rate_limited() {
        let mut n = Notes::default();
        let t = Instant::now();
        // Each program at most once a minute.
        assert!(n.allow("game.exe", t));
        assert!(!n.allow("GAME.EXE", t + Duration::from_secs(10)));
        assert!(n.allow("game.exe", t + Duration::from_secs(61)));
        // At most three a minute in all; held-back ones are counted.
        let mut n = Notes::default();
        assert!(n.allow("a.exe", t));
        assert!(n.allow("b.exe", t));
        assert!(n.allow("c.exe", t));
        assert!(!n.allow("d.exe", t));
        assert_eq!(n.held_back, 1);
        assert!(n.allow("d.exe", t + Duration::from_secs(61)));
    }

    #[test]
    fn describes_cores_and_priority() {
        assert_eq!(describe(Some(0b1111), Some(Priority::High), 0xffff), "cores 0-3, High");
        assert_eq!(describe(None, None, 0xffff), "no change");
    }
}
