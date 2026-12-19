# To do

## Now: fix the system helper (branch `feature/elevated-startup`)

Turning on the system helper fails with "the helper needs administrator
rights for this", even after the UAC prompt is approved.

- [x] **Fix the helper's elevation check.** `helper/src/sec.rs` `is_elevated()`
  asks for `TokenElevation` with a 4096-byte buffer. Windows only accepts the
  exact size (4 bytes) and fails with error 24 (`ERROR_BAD_LENGTH`), so the
  helper always concludes it isn't elevated and exits with `Exit::NotAdmin`
  before changing anything.
- [x] **Add a test that the helper's and the app's elevation checks agree**
  (`affinity_helper` vs `src/win.rs` `is_elevated`), so a wrong answer can't
  hide behind both being "false" in an unelevated test run.
- [x] **Rename everything from "Affinity" to "AffinityTool" in shared
  locations.** `C:\Program Files\Affinity` belongs to Serif's Affinity Photo.
  - Helper install folder: `C:\Program Files\AffinityTool`.
  - Installer `DefaultDirName`.
  - Registry key: `HKLM\SOFTWARE\AffinityTool`.
  - Task name.
  - The installer's helper check (`HelperIsSetUp`) and its `schtasks` calls.

  Also worth deciding: whether the app itself needs a more distinct name than
  "Affinity" before release.
- [x] **Helper log file** in its Program Files folder. Only admins can write
  there and users can read it, and the install check has already verified the
  folder. Size-capped. Log:
  - each command, with its outcome and the underlying error (copy, ACL check
    reason, task registration);
  - the privileges kept at startup;
  - rule changes;
  - per-process outcomes;
  - whether SeDebugPrivilege could be enabled.
- [x] **App log** in `%LOCALAPPDATA%\AffinityTool`: each helper command run
  through UAC, whether the prompt was approved or cancelled, and the exit code.
- [x] **Rebuild and retest with Ethan:** turn on the helper, add the
  `audiodg.exe` system rule, check that it's applied. Works: the helper,
  running as SYSTEM with only SeDebugPrivilege (off) and SeChangeNotify,
  pins audiodg to core 14. Turning the helper off is still untested.
- [x] **Review the logs.** They showed the helper applying the rule, then a
  leftover Process Lasso process changing audiodg back. That exposed the gap
  below.
- [x] **Re-apply rules when a process drifts.** The helper applies a rule
  once per process and never checks again, so another tool (or Task
  Manager) can undo it, and saving the same rule again does nothing.
  - Each pass, compare each matched process's affinity and priority with
    its rule (query-limited access is enough) and re-apply if they differ,
    with SeDebugPrivilege on only for that call.
  - Log each re-apply, with the old and new values.
  - If a process keeps drifting (more than ~5 times a minute), stop and mark
    the rule Failed: "something else keeps changing it", so two tools can't
    fight forever.
  - Side effect to document: while a system rule exists, manual changes in
    Task Manager are undone within 2 seconds.
- [ ] **Reboot check.** After a restart and logon: no UAC prompt, Affinity
  in the tray, and `helper.log` shows `run started` at boot and audiodg
  applied. The code paths say so (every UAC prompt is behind a click; the
  helper task has a boot trigger), but it hasn't been seen on a real boot.
- [ ] **Updating the helper in place.** The app only offers to reinstall
  the helper when the versions differ, so a rebuilt helper with the same
  version needs `affinity-helper.exe install` run by hand (it keeps the
  rules). Turning the helper off and on also works but deletes the rules.
  Consider comparing a build hash instead of the version.
- [ ] **Commit and push.** Pushing over HTTPS needs `gh` to have the
  `workflow` scope (`gh auth refresh -h github.com -s workflow`), because the
  branch changes `ci.yml`. SSH pushes currently fail at the 1Password agent.

Still untested on this branch:
- the installer script (CI compiles it once a PR is open);
- the "System rules" UI;
- the version-mismatch notice.

## Later: pool of tasks

- [ ] **Dependabot.** Keep dependencies current so releases are rebuilt
  with the latest library versions. Options:
  - **Cargo and GitHub Actions version updates:** weekly PRs that bump
    dependencies, each built and tested by CI before merging.
  - **Security updates only:** Dependabot opens PRs only for crates with a
    published advisory (RustSec / GitHub Advisory Database). Fewer PRs, but
    libraries drift further behind.
  - Group the updates (for example all `gpui*` or all `windows*` crates in one
    PR) to keep the PR count down.
  - Regenerate `assets/THIRD_PARTY_LICENSES.txt` when dependencies change
    (could be a CI check).
- [ ] **Update check.** Compare the running version with the latest GitHub
  release (`api.github.com/repos/ejpo/Affinity/releases/latest`) and show a
  notice with a link. Details:
  - Check at startup and then daily.
  - Make it possible to turn off.
  - Respect rate limits.
  - Send no personal data.
- [ ] **Optional toasts when a rule is applied** (off by default). A Windows
  notification such as "Applied rule to game.exe: cores 0-3, High". Details:
  - A setting in the window and the tray menu.
  - Rate-limit so a program restarting in a loop doesn't flood the
    notification centre.
  - Cover system rules too (the app sees the helper's status change).
- [ ] **Auto-update.** Builds on the update check:
  - **Installer installs:** download the new setup exe, verify it against
    `SHA256SUMS.txt`, ideally with a signature as well, and run it silently
    (UAC prompt).
  - **Portable copies:** replace the exe in place.
  - **System helper:** must be re-registered after an update (the installer
    already runs `affinity-helper install` when the helper is on).
  - **Code signing:** without signed releases, an auto-updater is only as
    trustworthy as the GitHub account and the hash file. Consider signing
    releases first, at least with a key checked by the app.
  - **Pin TLS to GitHub's root certificates.** Both the API call
    (`api.github.com`) and the release downloads (`github.com`, which
    redirects to `objects.githubusercontent.com` / `release-assets...`)
    should only trust the root CAs those hosts chain to, not every root in
    the Windows store. That blocks a locally installed or mis-issued
    certificate (corporate TLS inspection, malware adding a root) from
    serving a fake update.
    - Accept a **small set of roots**, not one: GitHub has changed CAs
      before, and a single pin would break updates when it does again. Check
      the current chains for every host in the download path before choosing
      the set.
    - **Fail closed:** if the pin doesn't match, refuse to update and say
      why. Never fall back to an unpinned connection.
    - Ship the pins in the app, so updating the pin set needs a normal
      release (installed by hand if a CA change has already broken the
      pinned updater).
    - Pins only protect the connection; the downloaded file still needs its
      SHA-256 checked, and ideally a signature.
- [ ] **Logging across the app** (beyond the helper diagnostics above):
  - rules applied and failed;
  - startup, tray and single-instance events;
  - errors that today only show briefly in the status line.

  Rotate the log files. Add "Open log folder" to the ☰ menu.
