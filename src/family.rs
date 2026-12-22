//! Which process started which, for rules that also cover a program's child
//! processes. Windows only gives a parent's PID, which may since have been
//! reused, so parents are told apart by start time. They're remembered after
//! they exit for as long as something they started is running, so a game
//! keeps its launcher's rule once the launcher has closed.

use std::collections::{HashMap, HashSet};

use crate::proc::ProcInfo;
use crate::rules::{Found, ProcKey, Sets};

/// More levels than any real process tree has.
const MAX_DEPTH: usize = 64;

struct Member {
    exe: String,
    /// Full path, known only if a path rule might match the exe name.
    path: Option<String>,
    parent: Option<ProcKey>,
    /// Running as of the last update.
    alive: bool,
}

#[derive(Default)]
pub struct Family {
    members: HashMap<ProcKey, Member>,
}

impl Family {
    /// Take in a new snapshot. A process whose start time can't be read is
    /// left out: it can't be told apart from another with the same PID, and
    /// Affinity couldn't change it anyway.
    pub fn update(&mut self, procs: &[ProcInfo]) {
        let mut live = HashSet::with_capacity(procs.len());
        let mut new = Vec::new();
        for p in procs.iter().filter(|p| p.started != 0) {
            let key = ProcKey { pid: p.pid, started: p.started };
            live.insert(key);
            self.members.entry(key).or_insert_with(|| {
                new.push((key, p.parent));
                Member { exe: p.name.clone(), path: None, parent: None, alive: true }
            });
        }
        for (key, parent_pid) in new {
            let parent = self.parent_of(key, parent_pid);
            if let Some(m) = self.members.get_mut(&key) {
                m.parent = parent;
            }
        }
        for (k, m) in &mut self.members {
            m.alive = live.contains(k);
        }
        // Forget exited processes that nothing running descends from.
        let mut keep = HashSet::with_capacity(self.members.len());
        for k in live {
            let mut next = Some(k);
            while let Some(k) = next.filter(|k| keep.insert(*k)) {
                next = self.members.get(&k).and_then(|m| m.parent);
            }
        }
        self.members.retain(|k, _| keep.contains(k));
    }

    /// The process with that PID that started `child`. It can't have started
    /// after the child, and it must have been running at this snapshot or the
    /// one before, because the child is new since then. An older process that
    /// had the same PID fails one of the two.
    fn parent_of(&self, child: ProcKey, pid: u32) -> Option<ProcKey> {
        self.members
            .iter()
            .filter(|(k, m)| k.pid == pid && m.alive && **k != child && k.started <= child.started)
            .map(|(k, _)| *k)
            .max_by_key(|k| k.started)
    }

    /// Records a process's full path, so a path rule still recognises it
    /// after it exits.
    pub fn set_path(&mut self, key: ProcKey, path: &str) {
        if let Some(m) = self.members.get_mut(&key).filter(|m| m.path.is_none()) {
            m.path = Some(path.to_string());
        }
    }

    /// The rule a process gets from what started it: that of the closest
    /// program above it whose rule covers child processes. Also returns that
    /// program's process, which may have exited.
    pub fn rule_from_parent<'a>(&self, key: ProcKey, rules: &Sets<'a>) -> Option<(ProcKey, Found<'a>)> {
        if !rules.any_children() {
            return None;
        }
        let parent = |k: &ProcKey| self.members.get(k).and_then(|m| m.parent);
        std::iter::successors(parent(&key), parent)
            .take(MAX_DEPTH)
            .filter_map(|k| Some((k, self.members.get(&k)?)))
            .find_map(|(k, m)| {
                rules.find(&m.exe, m.path.as_deref()).filter(|f| f.rule.children).map(|f| (k, f))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Power, Rule};

    fn proc(pid: u32, started: u64, parent: u32, name: &str) -> ProcInfo {
        ProcInfo { pid, name: name.into(), priority: None, affinity: None, started, parent, usage: None }
    }

    fn rule(exe: &str, path: Option<&str>, children: bool) -> Rule {
        Rule {
            exe: exe.into(),
            path: path.map(Into::into),
            affinity: Some(1),
            priority: None,
            front: None,
            power: Power::Always,
            children,
            enabled: true,
        }
    }

    fn covered_by(f: &Family, pid: u32, started: u64, rules: &[Rule]) -> Option<String> {
        f.rule_from_parent(ProcKey { pid, started }, &Sets::only(rules)).map(|(_, f)| f.rule.exe.clone())
    }

    #[test]
    fn covers_children_of_children() {
        let mut f = Family::default();
        // Listed in any order: the snapshot is sorted by name.
        f.update(&[proc(30, 300, 20, "game.exe"), proc(10, 100, 4, "launcher.exe"), proc(20, 200, 10, "helper.exe")]);
        let rules = [rule("launcher.exe", None, true)];
        assert_eq!(covered_by(&f, 20, 200, &rules).as_deref(), Some("launcher.exe"));
        assert_eq!(covered_by(&f, 30, 300, &rules).as_deref(), Some("launcher.exe"));
        let from = f.rule_from_parent(ProcKey { pid: 30, started: 300 }, &Sets::only(&rules)).map(|(k, _)| k);
        assert_eq!(from, Some(ProcKey { pid: 10, started: 100 }), "the ruled program, not the one in between");
        assert_eq!(covered_by(&f, 10, 100, &rules), None, "not its own child");
        assert_eq!(covered_by(&f, 30, 300, &[rule("launcher.exe", None, false)]), None, "off unless asked for");
    }

    #[test]
    fn the_closest_covering_rule_wins() {
        let mut f = Family::default();
        f.update(&[proc(10, 100, 4, "store.exe"), proc(20, 200, 10, "launcher.exe"), proc(30, 300, 20, "game.exe")]);
        let both = [rule("store.exe", None, true), rule("launcher.exe", None, true)];
        assert_eq!(covered_by(&f, 30, 300, &both).as_deref(), Some("launcher.exe"));
        // The launcher's own rule is only for the launcher.
        let own = [rule("store.exe", None, true), rule("launcher.exe", None, false)];
        assert_eq!(covered_by(&f, 30, 300, &own).as_deref(), Some("store.exe"));
    }

    #[test]
    fn children_keep_the_rule_after_the_parent_exits() {
        let rules = [rule("launcher.exe", Some(r"C:\L\launcher.exe"), true)];
        let mut f = Family::default();
        f.update(&[proc(10, 100, 4, "launcher.exe"), proc(20, 200, 10, "game.exe")]);
        f.set_path(ProcKey { pid: 10, started: 100 }, r"C:\L\launcher.exe");
        for _ in 0..3 {
            f.update(&[proc(20, 200, 10, "game.exe")]);
            assert!(covered_by(&f, 20, 200, &rules).is_some());
        }
        // Started just before the parent exited, seen only afterwards.
        f.update(&[proc(20, 200, 10, "game.exe"), proc(30, 300, 20, "crash.exe")]);
        f.update(&[proc(30, 300, 20, "crash.exe"), proc(40, 310, 20, "report.exe")]);
        assert!(covered_by(&f, 40, 310, &rules).is_some());

        f.update(&[]);
        assert!(f.members.is_empty(), "nothing left to remember them for");
    }

    #[test]
    fn a_reused_pid_is_not_a_parent() {
        let rules = [rule("launcher.exe", None, true)];
        // The PID now belongs to something that started after the child.
        let mut f = Family::default();
        f.update(&[proc(10, 500, 4, "launcher.exe"), proc(20, 200, 10, "game.exe")]);
        assert_eq!(covered_by(&f, 20, 200, &rules), None);

        // The launcher is long gone, though remembered for the game. A new
        // process naming its PID was started by something else.
        let mut f = Family::default();
        f.update(&[proc(10, 100, 4, "launcher.exe"), proc(20, 200, 10, "game.exe")]);
        f.update(&[proc(20, 200, 10, "game.exe")]);
        f.update(&[proc(20, 200, 10, "game.exe"), proc(30, 900, 10, "other.exe")]);
        assert!(covered_by(&f, 20, 200, &rules).is_some());
        assert_eq!(covered_by(&f, 30, 900, &rules), None);

        // Start times that can't be read prove nothing.
        let mut f = Family::default();
        f.update(&[proc(10, 0, 4, "launcher.exe"), proc(20, 200, 10, "game.exe")]);
        assert_eq!(covered_by(&f, 20, 200, &rules), None);
    }
}
