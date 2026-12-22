//! Which profiles are on. A profile is a named set of rules that can turn
//! itself on while certain programs run. Pure, so it's tested without real
//! processes; `rules::Sets` then decides which profile's rule wins.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::config::{DEFAULT_PROFILE, Mode, Profile, Trigger};

/// How long an automatic profile stays on after its last program closes, so
/// a launcher that restarts its game doesn't switch it off and on.
pub const GRACE: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Activity {
    on: HashSet<u32>,
    /// When one of the profile's programs was last seen running.
    seen: HashMap<u32, Instant>,
}

impl Activity {
    /// The Default profile is always on.
    pub fn is_on(&self, profile: u32) -> bool {
        profile == DEFAULT_PROFILE || self.on.contains(&profile)
    }

    /// Work out which profiles are on, given whether a trigger's program is
    /// running. Returns the profiles that went on (`true`) or off.
    pub fn update(
        &mut self,
        profiles: &[Profile],
        running: impl Fn(&Trigger) -> bool,
        now: Instant,
    ) -> Vec<(u32, bool)> {
        let mut changes = Vec::new();
        for p in profiles {
            if p.triggers.iter().any(&running) {
                self.seen.insert(p.id, now);
            } else if p.triggers.is_empty() {
                self.seen.remove(&p.id);
            }
            let on = match p.mode {
                Mode::On => true,
                Mode::Off => false,
                Mode::Auto => self.seen.get(&p.id).is_some_and(|t| now.duration_since(*t) < GRACE),
            };
            if on != self.on.contains(&p.id) {
                changes.push((p.id, on));
                if on { self.on.insert(p.id) } else { self.on.remove(&p.id) };
            }
        }
        let exists = |id: &u32| profiles.iter().any(|p| p.id == *id);
        self.on.retain(exists);
        self.seen.retain(|id, _| exists(id));
        changes
    }
}

/// Move the profile `from` to the place of `to` in the list, strongest
/// first. `DEFAULT_PROFILE` as `to` means the end: Default is always last.
pub fn reorder(profiles: &mut Vec<Profile>, from: u32, to: u32) -> bool {
    let at = |id: u32| profiles.iter().position(|p| p.id == id);
    let Some(old) = at(from) else { return false };
    let new = if to == DEFAULT_PROFILE { profiles.len() - 1 } else { at(to).unwrap_or(old) };
    if new == old {
        return false;
    }
    let p = profiles.remove(old);
    profiles.insert(new, p);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: u32, mode: Mode, exe: &str) -> Profile {
        let triggers = if exe.is_empty() { vec![] } else { vec![Trigger { exe: exe.into(), path: None }] };
        Profile { id, name: format!("P{id}"), mode, triggers, rules: vec![] }
    }

    #[test]
    fn follows_its_programs_with_a_grace_period() {
        let ps = [profile(1, Mode::Auto, "game.exe")];
        let mut a = Activity::default();
        let t = Instant::now();
        assert!(a.update(&ps, |_| false, t).is_empty());
        assert_eq!(a.update(&ps, |t| t.exe == "game.exe", t), [(1, true)]);
        // The game restarts within the grace period: nothing changes.
        assert!(a.update(&ps, |_| false, t + GRACE / 2).is_empty());
        assert!(a.is_on(1));
        assert!(a.update(&ps, |_| true, t + GRACE).is_empty());
        assert!(a.update(&ps, |_| false, t + GRACE + GRACE / 2).is_empty());
        assert_eq!(a.update(&ps, |_| false, t + GRACE * 2), [(1, false)]);
        assert!(!a.is_on(1));
    }

    #[test]
    fn on_and_off_ignore_the_programs() {
        let mut a = Activity::default();
        let t = Instant::now();
        assert_eq!(a.update(&[profile(1, Mode::On, "")], |_| false, t), [(1, true)]);
        // Straight off, with no grace period, though the program runs.
        assert_eq!(a.update(&[profile(1, Mode::Off, "game.exe")], |_| true, t), [(1, false)]);
        // Automatic without a program to look for never turns on.
        assert!(a.update(&[profile(1, Mode::Auto, "")], |_| true, t).is_empty());
        assert!(a.is_on(DEFAULT_PROFILE));
        // A deleted profile is forgotten.
        a.update(&[profile(1, Mode::On, "")], |_| false, t);
        a.update(&[], |_| false, t);
        assert!(!a.is_on(1));
    }

    #[test]
    fn reorders_by_dropping_onto_another() {
        let ids = |ps: &[Profile]| ps.iter().map(|p| p.id).collect::<Vec<_>>();
        let mut ps: Vec<_> = (1..=4).map(|id| profile(id, Mode::Off, "")).collect();
        assert!(reorder(&mut ps, 4, 1));
        assert_eq!(ids(&ps), [4, 1, 2, 3]);
        assert!(reorder(&mut ps, 4, 2));
        assert_eq!(ids(&ps), [1, 2, 4, 3]);
        assert!(reorder(&mut ps, 1, DEFAULT_PROFILE));
        assert_eq!(ids(&ps), [2, 4, 3, 1]);
        assert!(!reorder(&mut ps, 1, 1) && !reorder(&mut ps, 9, 1) && !reorder(&mut ps, 1, DEFAULT_PROFILE));
    }
}
