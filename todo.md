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

Needs Ethan:
- [ ] **Reboot check.** After a restart and logon: no UAC prompt, Affinity
  in the tray, and `helper.log` shows `run started` at boot and audiodg
  applied. The code paths say so (every UAC prompt is behind a click; the
  helper task has a boot trigger), but it hasn't been seen on a real boot.
- [ ] **Turn the helper off once** (uninstall path), and check the task,
  `HKLM\SOFTWARE\AffinityTool` and `Program Files\AffinityTool` are gone.
- [ ] **Decide** whether the app needs a more distinct name than
  "Affinity" before wider release (Serif's apps are also called Affinity).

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

Picks to start with: Efficiency mode, CPU sets and foreground boost.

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

### Smarter rules (no privileges involved)
- [ ] **Foreground boost.** Raise a program's priority only while its
  window is in front; lower it in the background.
- [ ] **Power-source conditions.** Rules that apply only on battery, or
  only on mains power.
- [ ] **Profiles.** Named sets of rules ("Gaming", "Recording") switched
  from the tray.
  - **Automatic activation (optional, per profile):** turn a profile on
    while a chosen process is running, such as "Gaming" while `game.exe`
    runs, and off again when the last copy exits. Rules the profile
    changed are restored, like turning rules off today. Several trigger
    processes per profile; match by exe name or full path.
  - **Precedence:** profiles are kept in an ordered list, and the user
    drags them to reorder it, with higher meaning stronger. When two
    active profiles have rules for the same program, the higher one wins.
    Under the hood each profile gets a weight from its position; the UI
    shows only the order.
  - **To decide:**
    - whether precedence works per rule (the higher profile wins for the
      programs it covers, and lower profiles still apply to the rest) or
      per profile (only the top active profile applies). Per rule seems
      more useful;
    - where manual activation from the tray sits relative to automatic
      activation;
    - whether profiles can carry system rules. If so, switching one needs
      the helper and a UAC prompt, unless the helper holds every
      profile's rules in its admin-only key and switches between them
      itself.
    - a short delay before deactivating, so a launcher restarting its
      game doesn't flip profiles back and forth.
- [ ] **Child processes.** Optionally apply a rule to a program's child
  processes too (browsers, game launchers).
- [ ] **Match by path** for user rules too, not just exe name (system
  rules already match by full path).
- [ ] **Drift re-apply for user rules.** The helper already puts system
  rules back when something changes them; the app could do the same for
  its own rules.
- [ ] **Import and export rules** as JSON, for backups or moving to
  another PC.

### Seeing what to tame
- [ ] **CPU and memory columns** in the process list, with sorting, to
  show what deserves a rule.
- [ ] **Per-core load view,** to check a rule like "audiodg on core 14" is
  really isolating it.
- [ ] **Global hotkeys** to show the window or toggle rules from anywhere
  (`RegisterHotKey`).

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
