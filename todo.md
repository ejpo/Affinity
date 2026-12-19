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
- [ ] **Logging across the app** (beyond the helper diagnostics):
  - rules applied and failed;
  - startup, tray and single-instance events;
  - errors that today only show briefly in the status line.

  Logs already rotate at 512 KB. Add "Open log folder" to the ☰ menu.
- [ ] **Optional toasts when a rule is applied** (off by default). A Windows
  notification such as "Applied rule to game.exe: cores 0-3, High".
  - A setting in the window and the tray menu.
  - Rate-limit, so a program restarting in a loop doesn't flood the
    notification centre.
  - Cover system rules too (the app sees the helper's status change).
- [ ] **Update check and one-click update** (off by default; asked once on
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
