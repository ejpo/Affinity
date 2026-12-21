# To do

## Now: code items (branch `feature/todo-items`)

Decisions (Ethan, 2026-12-19):
- **Dependabot:** weekly version updates, grouped, plus security PRs as soon
  as an advisory is published.
- **Auto-update:** the app finds a new release and you click Install. It's
  **off by default**, and Affinity asks once, on first launch, whether to
  turn it on.
- **Verifying updates:** the downloaded file must match its hash in the
  release's `SHA256SUMS.txt`. Both are fetched over TLS pinned to GitHub's
  roots, as the update check is. No signing key.
- **CI speed-ups:** yes, except trading exe size for test speed:
  `panic = "abort"` stays, and tests keep running against the optimized
  release build.

- [x] **CI speed-ups.**
  - The Release job reuses the build job's tested exes instead of
    compiling again.
  - Save the build cache only from `main` (PRs restore it but don't
    save their own).
  - `cache-on-failure`, so a build that fails its tests still saves its
    compiled dependencies.
  - Try `rust-lld`; keep it only if it's faster and the exes don't grow.
- [x] **Dependabot.** `.github/dependabot.yml` for Cargo and GitHub
  Actions, weekly, grouped (`gpui*`, `windows*`, the rest; Actions
  together). Also regenerate `assets/THIRD_PARTY_LICENSES.txt` when
  dependencies change: a CI check that fails if it's out of date.
- [x] **Updating the helper in place.** The app only offers to reinstall
  the helper when the versions differ, so a rebuilt helper with the same
  version needs `affinity-helper.exe install` run by hand (it keeps the
  rules). Turning the helper off and on also works but deletes the rules.
  Compare a hash of the exe instead of the version.
- [x] **Stop the system helper when Affinity quits** (a setting, on by
  default). Today the helper runs from boot whether or not Affinity is
  open. With this on, quitting Affinity (Quit, not closing to the tray)
  stops the helper, and starting Affinity starts it again, so the SYSTEM
  process with SeDebugPrivilege only exists while you're using Affinity.
  - **Starting and stopping without UAC.** A standard user can't start or
    stop a SYSTEM task by default.
    - **Starting:** grant Authenticated Users only *read and run* on the
      task (its security descriptor), so the app can start it. That's
      safe: running it only ever starts the fixed exe in Program Files with
      `run`, which reads admin-only settings.
    - **Stopping:** the helper exits by itself when no Affinity is
      running, so users never get the right to stop it.
  - **Checking that Affinity is running.** Anyone can start a process
    called `affinity_tool.exe`. That only keeps the helper alive, which is
    today's behaviour anyway, so name plus path is enough; don't trust it
    for anything more.
  - **Boot.** With the setting on, there's no boot trigger, so system rules
    apply only after logon, once Affinity starts. Say so next to the
    setting.
  - **Processes the helper changed** keep the cores it set when it stops.
    Say so next to the setting.
  - **Several users logged on:** keep the helper while any session has
    Affinity running.
  - **Status in the app:** "Helper stopped (starts with Affinity)" rather
    than looking broken.
- [x] **Logging across the app** (beyond the helper diagnostics):
  - rules applied and failed;
  - startup, tray and single-instance events;
  - errors that today only show briefly in the status line.

  Logs already rotate at 512 KB. Add "Open log folder" to the ☰ menu.
- [x] **Optional toasts when a rule is applied** (off by default). A Windows
  notification such as "Applied rule to game.exe: cores 0-3, High".
  - A setting in the window and the tray menu.
  - Rate-limit, so a program restarting in a loop doesn't flood the
    notification centre.
  - Cover system rules too (the app sees the helper's status change).
- [x] **Update check and one-click update** (off by default; asked once on
  first launch).
  - **Check:** at startup and then daily, compare the running version with
    the latest GitHub release (`api.github.com/repos/ejpo/Affinity/releases/latest`).
    Send no personal data, and respect GitHub's rate limits.
  - **Install:** a notice offers **Install**. Installed copies download
    the new setup exe and verify it against the release's `SHA256SUMS.txt`,
    then run it (one UAC prompt). Portable copies get a link to the
    release instead.
  - **System helper:** the installer already runs `affinity-helper install`
    when the helper is on, so it's re-registered with the new version.
  - **Pin TLS to GitHub's root certificates** for every host in the path
    (`api.github.com`, `github.com`, and wherever release downloads
    redirect). That stops a certificate from a locally added or
    mis-issued root (corporate TLS inspection, malware) from serving a
    fake update.
    - Accept a **small set of roots**, not one: GitHub has changed CAs
      before. Check the current chains for every host first.
    - **Fail closed:** if the pin doesn't match, refuse and say why. Never
      fall back to an unpinned connection.
    - The pins ship in the app, so changing them needs a normal release,
      installed by hand if a CA change has already broken the updater.

Checked by Ethan:
- [x] **Reboot check.** Rules apply after a restart and logon, with no UAC
  prompt (checked 2026-12-20).
- [x] **Turn the helper off once** (uninstall path). The task and
  `HKLM\SOFTWARE\AffinityTool` are gone and the helper stopped itself. With
  the installer, `Program Files\AffinityTool` stays (it holds the installed
  app) and the helper correctly leaves its exe there (2026-12-20).
- [x] **Name:** it stays "Affinity". Paths, the registry key and the task
  keep using "AffinityTool" so they don't clash with Serif's Affinity apps.
- [x] **Auto-update end to end:** v0.3.0 found v0.4.0, downloaded and
  verified it, and installed it with one UAC prompt (2026-12-20). The one
  problem is the relaunch, below.

Open:
- [ ] **Relaunch Affinity as the user after an auto-update, not as
  administrator.** Today the restarted Affinity runs elevated.
  - **Why:** `run_installer` (`src/update.rs`) starts Setup through a UAC
    prompt (`win::run_elevated_nowait`, verb `runas`), so Setup is
    elevated from its first instant. The installer's `[Run]` entry already
    has `runasoriginaluser`, but Inno Setup can only honour that when
    Setup elevated itself: then it keeps the unelevated original process
    to start programs as the user. Started elevated, the "original user"
    is the elevated one.
  - **Likely fix:** start the installer without `runas` and let Inno Setup
    elevate itself (`PrivilegesRequired=admin` already makes it ask), so
    `runasoriginaluser` works. Still one UAC prompt.
  - **Check before changing:** the hash check locks the file only until
    Setup starts. Self-elevating, Setup's unelevated stub unpacks its
    elevated part to the user's temp folder first; confirm that doesn't
    widen what a same-user process could tamper with before it runs
    elevated, compared with today.
  - **Alternative:** the installer doesn't start Affinity, and something
    running as the user does (the Run-key entry at next logon, or a small
    unelevated waiter Affinity leaves behind before it exits for the
    update).
  - **Test:** after an auto-update, Affinity runs unelevated (no
    Administrator badge, the About panel's privilege list as normal), and
    the helper still starts without a prompt.

## Features to evaluate

None of these needs a new privilege or a wider access right. The app keeps
`SeIncreaseBasePriorityPrivilege`. The helper opens processes with the same
set-information access it uses for affinity and priority, with
`SeDebugPrivilege` on only for that call. For system rules, each new
setting is a new field in the admin-only rule format; the helper's limits
(denylist, no Realtime) should get matching ones.

Deliberately left out: suspending or killing processes, and per-thread
settings. They need access rights the helper doesn't have, and adding them
would widen the SYSTEM helper's attack surface.

Picks to start with: the plan below (smarter rules and seeing what to tame), then Efficiency mode and CPU sets.

### Core picker
- [x] **"None" and "Odd" preset chips** next to All, First half, Second
  half and Even (`render_pickers` in `src/main.rs`).
  - **None** clears every core, as a starting point for picking a few by
    hand. Apply and Save stay refused with "Pick at least one CPU core"
    until one is picked, as today.
  - **Odd** picks cores 1, 3, 5…, the complement of Even within the PC's
    cores. On CPUs with SMT, Even and Odd roughly split the two threads of
    each physical core.

### More process controls
- [ ] **Efficiency mode (EcoQoS).** The power-throttling setting Task
  Manager calls "Efficiency mode" (`SetProcessInformation`,
  `ProcessPowerThrottling`): background apps run on efficient cores at low
  clocks. Most useful on hybrid Intel CPUs.
- [ ] **Memory priority.** Pages from a low-priority process are dropped
  first when RAM is short (`SetProcessInformation`,
  `ProcessMemoryPriority`). Pairs with "Below normal" rules.
- [ ] **I/O priority** (Very low, Low, Normal). Stops a backup or indexer
  hogging the disk. Set through `ntdll` (`NtSetInformationProcess`), which
  is less officially documented. "High" needs
  `SeIncreaseBasePriorityPrivilege`: the app keeps it, the helper doesn't,
  so system rules stop at Normal (as with Realtime today).
- [ ] **Disable priority boost** (`SetProcessPriorityBoost`). Stops Windows
  temporarily raising thread priorities. Niche, but audio users sometimes
  want it (maybe relevant to audiodg).
- [ ] **CPU sets (soft affinity)** (`SetProcessDefaultCpuSets`). Windows
  prefers the chosen cores instead of being hard-limited to them; often
  better for games and audio. CPU sets span processor groups, so this
  would partly lift the 64-core limit.

### Plan: smarter rules and seeing what to tame

Agreed 2026-12-20. One PR per phase. Nothing here changes the helper, its
privileges or what it reads.

**Decisions**
- Profiles: precedence is **per rule**. The higher profile in the list
  wins only for programs it has rules for; lower active profiles still
  apply to everything else.
- Profiles hold **user rules only** in v1. System rules keep applying as
  today, and the helper is unchanged.
- **Drift re-apply for user rules is on by default,** with the same give-up
  limit as system rules (5 times a minute), shown as a failed rule.
- Start with phase 1.

**Phase 1: Seeing what to tame** (independent of the rule changes)
- [x] **CPU % and memory columns** with sortable headers (name, PID, CPU,
  memory, priority). CPU % from the change in `GetProcessTimes` between passes,
  memory from the private working set (`GetProcessMemoryInfo`); both work
  with the app's existing query access. Processes it can't open show "—".
  Sort by CPU uses a smoothed value so the list doesn't jump every pass.
- [x] **Per-core load** drawn as bars in the core-picker grid (PDH,
  `\Processor Information(*)\% Processor Utility`), so isolation is checked
  where cores are picked. System-wide only: which cores one process runs
  on needs ETW kernel tracing (admin rights), so a per-process view is
  left out: the app can't trace, and the SYSTEM helper would
  need an extra privilege and a tracing session.
- [x] Sample CPU, memory and per-core load **only while the window is
  visible**, so the tray footprint in the README stays true.

**Phase 2: Desired-state resolver**
- [x] Replace apply-once (`enforced`) with a pure resolver: processes +
  rules + context (profiles, foreground window, power source) → the
  affinity and priority each process should have. Apply only on change;
  restore the original when nothing matches any more. Unit-test it.
- [x] Key processes by PID plus start time, so a reused PID can't inherit
  another program's state.
- [x] **Drift re-apply for user rules,** with the helper's drift logic and
  give-up limit moved into the shared library.
- [x] **Match by path** as well as exe name (path looked up once per
  process, cached). Old `config.json` files keep loading.
- [x] A **rule details panel** for editing a rule's settings (today rules
  are only made from a selected process). Also: a manual Apply pauses
  the rule for that process until it restarts, and removing a rule
  restores the processes it changed.

**Phase 3: Conditions**
- [x] **Foreground boost:** optional "while in front" settings that replace
  a rule's normal ones while its window is in the foreground. A
  foreground-window event hook (`SetWinEventHook`) so it reacts at once.
  They cover every process the rule matches, not only the one that owns the
  window, so multi-process programs such as browsers are boosted whole.
- [x] **Power condition:** Always, On battery or On mains
  (`GetSystemPowerStatus`).

**Phase 4: Child processes**
- [ ] Optionally apply a rule to a program's children, found through the
  snapshot's parent PID. A child must have started after its parent (PID
  reuse guard), and a child's own rule wins.

**Phase 5: Profiles**
- [ ] Profiles with their own rules, optional trigger processes (exe name
  or path), and a tray state of Auto / On / Off. Existing rules become the
  lowest-precedence "Default" profile.
- [ ] Drag-and-drop list for precedence (GPUI `on_drag`/`on_drop`); the
  weight is the position.
- [ ] About 10 seconds before an automatic profile turns off, so a
  launcher restarting its game doesn't flip it.

**Phase 6: Import and export**
- [ ] Rules and profiles as a versioned JSON file, through the native
  open/save dialogs. Import shows what it will add or replace first.
  System rules aren't imported (they need the helper and UAC).

Suggested releases: 0.4.0 after phases 1 and 2, 0.5.0 after 3 to 6.

## Done

- **System helper fixes** ([PR #2](https://github.com/ejpo/Affinity/pull/2),
  released as v0.2.0):
  - the elevation check now asks for `TokenElevation` with the exact buffer
    size, and is shared by the app and the helper;
  - renamed to AffinityTool (folder, registry key, task) to stay out of
    Affinity Photo's folder;
  - `helper.log` and `app.log`;
  - drift re-apply, with a limit of 5 corrections a minute;
  - the admin-only ACL test no longer assumes a user-writable build folder.

  Tested by hand: helper install, audiodg rule applied as SYSTEM, and drift
  corrected.
