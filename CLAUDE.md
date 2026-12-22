# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Affinity is a Windows-only tray utility (Rust 2024, GPUI 0.3 for the UI, the `windows` crate for Win32) that sets CPU affinity and priority on processes, with saved rules. An optional SYSTEM "helper" extends rules to services. `README.md` has the feature list and a per-file project layout; `todo.md` is the pool of planned work.

## Commands

Cargo isn't on PATH in a fresh shell; add `$env:USERPROFILE\.cargo\bin` first.

Build and test exactly as CI does (warnings are errors, lock file must not change):

```powershell
$env:RUSTFLAGS = "-D warnings -C target-feature=+crt-static -C control-flow-guard"
cargo test  --release --locked --workspace --target-dir target\static
cargo build --release --locked --workspace --target-dir target\static
```

- `RUSTFLAGS` replaces `.cargo/config.toml`'s flags, so it repeats them. Change them in both places and in `ci.yml`. The separate `--target-dir` keeps this build's cache apart from plain `cargo build` runs. Outputs: `target\static\release\affinity_tool.exe` and `affinity-helper.exe`.
- A single test, with the same `RUSTFLAGS` set (otherwise the cache is rebuilt): `cargo test --release --target-dir target\static -p affinity_tool <name>`. The packages are `affinity_tool` (the app) and `affinity-helper` (lib `affinity_helper` plus the helper binary).
- Network tests are `#[ignore]`d: `cargo test --release --target-dir target\static --workspace live_check -- --ignored`. They fetch from GitHub through the pinned TLS (see Updates).
- The release profile has `panic = "abort"` to keep the exes small. That's why `cargo test` rebuilds every dependency (with unwinding) instead of reusing the build. Keep it.
- The building of the installer (`installer/affinity.iss`, Inno Setup 6) and the icon regeneration (`tools/icongen`, its own workspace) are in the README.
- After changing dependencies **or the version**, regenerate the license list the About panel embeds. It names the workspace crates with their version, and CI fails when it's stale (the *Third-party licenses* job, within about a minute):

  ```powershell
  cargo about generate about.hbs -o assets/THIRD_PARTY_LICENSES.txt
  ```

## Architecture

### Two processes and a trust boundary

- **The app** (`src/`) always runs **unelevated**: started as administrator, it refuses (`win::run_as_administrator`), before it touches its log or config, because those are in folders the user's other programs can redirect. (With UAC off everything is elevated, so it runs.) At startup it removes every privilege except `SeIncreaseBasePriorityPrivilege` and `SeChangeNotifyPrivilege` (`win.rs`).
- **The helper** (`helper/`) is optional. It's installed into `C:\Program Files\AffinityTool\` and runs as SYSTEM as the Windows service `AffinityToolHelper` (before 0.5.0, a scheduled task, which `task.rs` now only removes).
  - **Privileges:** the service is only given `SeDebugPrivilege` and `SeChangeNotifyPrivilege` (`service.rs`). The debug privilege is switched on only around the `OpenProcess` call that needs it (`sec.rs`).
  - **What it reads:** rules only from `HKLM\SOFTWARE\AffinityTool`, which only administrators can change. It never reads user-writable input. It rechecks that key's and its folder's permissions each time it starts.
  - **What it can write:** only the `log` folder and the `State` subkey. The service SID is *restricted*, so Windows also checks each write against `NT SERVICE\AffinityToolHelper`, which only those two grant. Anything new it has to write needs such a grant. The same check makes a normal `OpenProcess` for changing settings fail, so nearly every target is opened through the debug privilege.
  - **Lockdown:** `sec::lock_down` stops the service starting programs, generating code or loading non-Microsoft DLLs. The elevated commands don't call it (`update` has to start Setup).
  - **Where it runs from:** `install`, `set-mode` and `update` refuse unless they run from the copy the installer put in Program Files (`installed_exe`). Never bring back copying from elsewhere: a running exe's file can be renamed and replaced, so whatever is at that path after the UAC prompt can be malware. The portable zip has no helper for the same reason.
- **App → helper:** the app never writes HKLM itself. It runs the helper exe in Program Files, never another copy, through UAC (`win::run_elevated`) with one of the commands `install`, `uninstall`, `set-rules`, `set-mode`, `update`.
- **Rule approval:** `set-rules` takes the whole list but allows one change per call, and asks about it in a window of its own (`confirm.rs`), because a UAC prompt doesn't say what it's for. Keep any new rule field in that text, or it could be changed unseen.
- **Helper → app:** the service writes `Status` and `Heartbeat` to the `State` subkey, and the app reads them with `HelperState::read()`. `reg::prepare` sets both keys' permissions.
- **Shared code:** the helper's library crate (`helper/src/lib.rs`, `reg.rs`, `service.rs`, `task.rs`, `presence.rs`, `log.rs`, `download.rs`) is shared by both exes, imported in the app as `sys`. It holds the rule format (a disabled system rule ends in `|off`), the limits (the `DENIED_EXES` denylist, and no Realtime for system rules), `restore_value` (how a removed or disabled rule puts a setting back, used by both exes), the registry layout and the service definition. Change shared contracts there, not in copies.
- **Helper modes** (registry value `Mode`):
  - `with-app` (the default): the service starts on demand. Its descriptor lets people logged on at the PC (`IU`) query and start it only, so the app can start it without a prompt.
  - **Presence marker:** the app holds the named event `Global\AffinityTool.Running` (`presence.rs`). The helper exits `WITH_APP_GRACE_SECS` after the marker disappears. Any program can take that name, so anything but "not found" counts as running, and the app keeps trying to hold it.
  - `always`: the service starts at boot, and only administrators can start it.
- **Security work:** treat any change that widens the helper's privileges or its input surface as a security change. The design came out of a least-privilege review. The owner's requirement is that privileges stay "the absolute minimal possible to get the job done".

### The app

- **State:** one GPUI view in `src/main.rs` holds all of it.
- **The 2-second loop:** a timer (`REFRESH`) enumerates processes (`proc.rs`), then `ingest` refreshes the helper's state, runs `enforce` on every process and drives notifications.
- **Rules are desired state:** `rules.rs` holds pure functions (which rule matches, a path rule winning over a name rule; the `Target` it wants; `drift`), unit-tested without real processes. `enforce` applies a target to a new process, re-applies after drift (giving up through `affinity_helper::drift`, the limit the helper also uses), and restores the process once no rule matches or its rule is disabled (`Rule::enabled`; a disabled rule still matches, so precedence holds). Processes are keyed by PID plus start time (`ProcKey`).
- **Rule conditions:** `Rule::front` (settings while the program's window is in the foreground) and `Rule::power` (battery or mains only). `enforce_on` matches every process first, then reads the foreground window and power source, then enforces, because "in front" belongs to the rule (all its processes), not to one PID. A foreground event hook (`win::watch_foreground`) runs `foreground_changed` between passes. A switch isn't drift: `Managed::changed` against `poll_started` skips snapshots taken before it. A rule waiting for its power source restores its processes but keeps the ones it leaves alone (`Paused`, `Failed`, `GaveUp`).
- **Child processes:** `Rule::children` extends a rule to what the program starts. `family.rs` (pure, tested without real processes) links each process to its parent when it's first seen, by PID plus start time, and remembers exited ancestors while a descendant runs. `enforce_on` asks it only for processes with no rule of their own, and lists those in `from_parent`; everything else treats them like any other match. Windows starts a child with its parent's cores, so `rules::before` doesn't take a value the rule itself sets for the process's original one.
- **Profiles:** `Config::rules` is the Default profile (always on, weakest), so older configs load unchanged; `Config::profiles` are the others, strongest first, and the position is the precedence. `profiles::Activity` (pure) decides which are on, with the 10-second grace. `rules::Sets` holds the rules of those that are on and picks the winner for a process: the strongest profile whose rule applies right now. Outside `config.rs`, a rule is identified by `rule_key(profile, rule)`, never by `Rule::key`, because two profiles can have a rule for the same program. Profiles hold user rules only; the helper knows nothing about them. The window part is `profile_ui.rs`.
- **Import and export:** `transfer.rs` (pure) holds the file format and `merge`, which gives both the preview and the result, so they can't differ. The file has a version of its own: raise `VERSION` when an older Affinity would misread a new rule field (it drops fields it doesn't know, so a new condition would apply too widely). `parse` checks everything in the file before it's used.
- **`managed`:** each process a rule applies to, with its original settings (restored when rules are turned off or the rule is removed) and a `Hold` state. Only `Applied` is re-applied; `Failed`, `GaveUp` and `Paused` (a manual Apply) are left alone until the process restarts or the rule changes.
- **Tray:** tray-icon events arrive on the Win32 message loop and are forwarded into the view through an `async_channel` as `TrayCmd` (`tray.rs`). `sync_tray()` pushes check states and the rules submenu back.
- **Single instance:** a second launch signals the first through a named event (`win.rs`, `ShowSignal`) and exits.
- **Closing the window** hides it to the tray. Only *Quit* exits.
- **Text input:** the filter and a profile's name (`AffinityApp::typing` says which) use GPUI's `EntityInputHandler`, so IME and Unicode text arrive through `replace_text_in_range`, not key events.
- **`build.rs`:** fills `assets/app.rc` (version resource and icon) from `Cargo.toml`'s version. It also records the rustc version, the target and the GPUI version (from `Cargo.lock`) for the About panel.

### Updates (`src/update.rs`, `helper/src/download.rs`, `helper/src/update.rs`)

- **Off by default:** the first start saves `update_check: false` and asks once.
- **Transport:** WinHTTP with redirects followed by hand, only to `HOSTS`.
- **Pinning:** each connection's chain must contain a CA key in `PINS` (SHA-256 of the SubjectPublicKeyInfo key bits). If GitHub changes certificate authority, the pins need updating. The ignored live tests show whether they still pass.
- **Installing:** the app only finds the version. The helper's `update <version>` command, elevated through UAC, builds the addresses itself, accepts only a newer version, checks the installer against the release's `SHA256SUMS.txt` in memory, writes it to the admin-only `update` folder next to it and runs it with `TEMP` set there too. Don't pass it a path, address or hash: those would come from the unelevated side.

### Files at runtime

| What | Where |
|---|---|
| Config (rules, settings) | `%APPDATA%\AffinityTool\config.json` |
| App log | `%LOCALAPPDATA%\AffinityTool\app.log` |
| Helper exe | `C:\Program Files\AffinityTool\` |
| Service log | `C:\Program Files\AffinityTool\log\helper.log` |
| Log of the elevated commands (the service can't write it) | `C:\Program Files\AffinityTool\commands.log` |
| Helper rules and settings | `HKLM\SOFTWARE\AffinityTool` |
| Helper status | `HKLM\SOFTWARE\AffinityTool\State` |
| Start with Windows | `HKCU\...\CurrentVersion\Run` |

Paths, registry keys and the service all use **AffinityTool**, never "Affinity": `C:\Program Files\Affinity` belongs to Serif's Affinity Photo.

## Testing by hand

- **Launch from the user's Terminal panel** (`run_in_terminal`), not from Claude's own shell. Programs started from Claude's shell get a private copy of AppData and HKCU, so config, logs and the Run key land where Explorer and Windows never see them.
- **Read the logs:** `app.log`, `helper.log` and `commands.log` record rule results, helper commands, UAC outcomes and privilege use. In the service, use `log::limited` for lines other programs can cause. They're the first thing to read when something doesn't apply.
- **Anything elevated needs the user** to approve the UAC prompt. That covers installing or updating the helper and saving system rules. A freshly built helper only sets itself up from Program Files: quit Affinity, wait for the helper to stop (10 seconds), then in an elevated PowerShell copy `target\static\release\affinity-helper.exe` over the one in `C:\Program Files\AffinityTool\` and run that copy with `install`.

## Repository workflow

- **GitHub:** `ejpo/Affinity`. The repo uses Git's **SHA-256** object format.
- **`main` is protected:** changes go through PRs, and the *Build and test* check must pass on a branch that's up to date with `main`.
- **Releases:** every push to `main` publishes a release tagged `v<version>`, but only if that version doesn't exist yet. Bump `[workspace.package] version` in `Cargo.toml` in the PR, then refresh `Cargo.lock` (`cargo update --workspace --offline`) and the license list. Dependabot PRs never bump it, and releases stay manual.
- **`windows` is pinned to GPUI's line:** `dependabot.yml` ignores minor and major `windows` bumps, because GPUI pulls in its own copy and a newer line only adds another (PR #4). Move it by hand when a GPUI update moves to a new `windows` line.
- **Docs-only changes skip the build:** CI's *Detect changes* job skips *Build and test* (which then counts as passed) when only files on its skip list changed: `*.md`, `.gitignore`, `dependabot.yml`, `assets/icon.svg`, `tools/`. `LICENSE` and the third-party license list are compiled in, so they always build. A new kind of non-build file has to be added to that list in `ci.yml`.
- **Commit signing:** commits are SSH-signed through 1Password, set up in this repo's config only. Each commit brings up a 1Password approval prompt for the user.
- **Pushing:** the user pushes branches. A push that changes `.github/workflows/` over HTTPS needs `gh` to have the `workflow` scope.
