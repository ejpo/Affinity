<p align="center">
  <img src="assets/icon.png" width="96" alt="Affinity icon">
</p>

<h1 align="center">Affinity</h1>

<p align="center">
  A small Windows utility for pinning processes to CPU cores and setting their priority,<br>
  with saved rules that are re-applied automatically. Written in Rust, UI drawn with
  <a href="https://github.com/zed-industries/gpui">GPUI</a>.
</p>

---

## Features

### Process control
- **Live process list** of every running process with its PID, CPU use, memory, priority class and CPU affinity, refreshed every 2 seconds. Processes you don't have rights to open (system and protected processes) are shown greyed out, with "—" for what can't be read.
  - **CPU** is the share of the whole machine over the last 2 seconds, as in Task Manager. **Memory** is the private working set (Task Manager's *Memory* column).
  - **Sorting:** click a column header (Process, PID, CPU, Memory or Priority). CPU sorting uses a smoothed value, so the order doesn't jump every refresh.
  - CPU, memory and core load are only sampled while the window is open.
- **Type to filter** by name or PID. Typing anywhere in the window filters the list, including Unicode, IME input and paste (Ctrl+V). Backspace deletes a character, Ctrl+Backspace or Esc clears the filter, and Enter selects the only match.
- **Rules only** next to the filter shows just the running processes that a saved rule or a system rule matches.
- **Pills on each row:** blue *rule* for a saved rule; green *system rule* when the system helper reports its rule applied, amber *system rule · not applied* when it isn't (helper stopped, waiting, or failed); grey *· disabled* for a disabled rule of either kind. A saved rule's pill also shows when its *While in front* settings are in use, or that it's waiting for battery or mains power.
- **CPU affinity editor** with one toggle per logical processor, plus presets: *All*, *First half*, *Second half*, *Even*, *Odd* and *None*. *None* clears the grid so you can pick a few cores by hand; Apply needs at least one. Each toggle fills from the bottom with that core's current load, so you can check that a pinned core is really kept clear. The load is system-wide: Windows doesn't record which cores one process ran on without administrator-level tracing.
- **Priority classes:** Idle, Below normal, Normal, Above normal, High and Realtime, plus **Don't change**, which leaves the priority as it is. Don't change is selected by default for a process without a rule, so a new rule only sets cores unless you pick a priority; the section title shows the process's current priority. Realtime needs administrator rights; without them Windows silently uses High.

### Saved rules
- **Apply & remember** saves a rule keyed on the executable name (e.g. `game.exe`). Tick **Remember for this path only** to save it for that exe's full path instead, so a copy elsewhere (another install, a beta) isn't affected. A path rule wins over a name rule for the same exe.
- Rules are applied automatically to every matching process, including ones started later. Affinity checks for new processes every 2 seconds.
- **Rules are kept in force:** if something else changes a ruled process (Task Manager, another tool), Affinity puts it back within 2 seconds. If it keeps being changed, more than 5 times a minute, Affinity stops re-applying the rule to that process and shows why under the rule. The system helper does the same for system rules.
- **Apply** without remembering changes a process once. If a rule covers it, the rule leaves that process alone until it restarts, so your change isn't undone.
- **Editing a rule:** click a saved rule to open it in the detail panel, change its cores or priority (or set the priority to *Don't change*) or its conditions (below), and press **Save rule**. Running processes pick up the change straight away.
- **While in front:** a rule can have a second set of cores and priority, used while the program's window is the active one, e.g. High in front and Below normal behind. Set it in the rule editor under **While in front**. It covers every process the rule matches, so a browser's background processes are included, and switches the moment you change windows. Anything left *Same as normal* follows the rule's normal settings. Matching processes show a "rule · in front" pill meanwhile. Opening Affinity makes Affinity the active window, so the program goes back to its normal settings.
- **On battery or on mains:** a rule can apply only on battery or only on mains power (**Applies** in the rule editor). While it's waiting for the other power source, its processes are put back as if it were disabled, with a grey "rule · on battery only" (or "on mains only") pill. Plugging in or unplugging takes effect within 2 seconds. A PC without a battery always counts as on mains.
- **Child processes:** tick **Also apply to child processes** in the rule editor to cover everything the program starts, and everything those programs start, e.g. a launcher and its games. Off by default. Right-click a covered process and choose **Go to** to jump to the process its rule comes from.
  - A program with a rule of its own keeps that one, even while it's disabled. If several programs above a process have rules covering child processes, the closest one applies.
  - Children keep the rule after the program that started them closes. They show a "rule · via launcher.exe" pill, and count as one program with it for *While in front*. They aren't announced as notifications.
  - Affinity has to see the parent running at one of its 2-second checks, so a child whose parent starts and exits in between is missed.
  - Even without this, Windows starts every process with the cores of the program that started it. The setting keeps them in force and adds the rule's priority and conditions.
- **Profiles:** named sets of rules with a switch of their own, such as "Gaming" or "Recording". Press **+ New profile** under *Saved rules*. Your existing rules are the *Default* profile, which is always on.
  - **Auto, On or Off:** with *Auto*, a profile is on while one of the programs you pick for it is running, by name (*Pick from the list*) or by full path (*Browse…*). It turns off about 10 seconds after the last one closes, so a launcher restarting its game doesn't switch it off and on. Processes then go back to what the remaining rules say, or to what they had before.
  - **Which one wins:** the list is in order of strength; drag a profile to move it. If several profiles that are on have a rule for the same program, the highest one's applies. Lower profiles still cover everything else. A rule that's disabled, or waiting for its power source, leaves the program to the profiles below it.
  - **Adding rules:** choose the profile under **Remember in profile** before **Apply & remember**, or move a saved rule with **Profile** in its editor. Rules from a profile show its name in their pill.
  - Profiles hold saved rules only. System rules always apply.
- **Import and export:** ☰ → **Export rules…** saves your rules and profiles to a JSON file, for a backup or another PC. **Import rules…** first shows what a file would add or replace, and changes nothing until you confirm. An import never removes anything. Profiles are matched by name: one you already have keeps its switch and its place, and new ones go below yours. System rules and Affinity's other settings aren't included.
- **Removing or disabling a rule** puts back the processes it changed, as turning rules off does. Each setting the rule set goes back to what the process had before; if it already had the rule's value then (usually left over from an earlier Affinity session), it's reset to all cores and Normal priority instead. A disabled rule is kept but not applied. Disabled rules show dimmed, with a grey "rule · disabled" pill on matching processes, and still take precedence (a disabled path rule doesn't hand its processes to a name rule).
- **Managing rules:** right-click a process, a saved rule or a system rule for **Edit rule**, **Disable rule** (or **Enable rule**) and **Remove rule**. The details pane has the same buttons for the selected process's rules, and the rule editor has Disable and Remove next to Save.
- **Apply rules** is a master on/off switch. Turning it off **restores the original affinity and priority** of every process a rule changed, and turning it back on re-applies the rules.
- **Notify** (off by default) shows a Windows notification when a rule is applied to a newly started process, such as "game.exe: cores 0-3, High". System rules are included. To avoid floods from a program restarting in a loop, each program is announced at most once a minute and at most three a minute in all; the next notification says how many were held back. Rules applied to processes that were already running (when Affinity starts, or when a power condition starts to apply) aren't announced. Do Not Disturb holds them back as usual.
- Rules are stored in `%APPDATA%\AffinityTool\config.json`.

### Tray and startup
- **Closing the window hides it to the system tray.** The app keeps enforcing rules in the background.
- Left-click the tray icon to open the window. Right-click it for a menu:
  - **Open Affinity**
  - **Apply saved rules:** the on/off switch
  - **Saved rules:** every rule with its cores, priority and how many matching processes are running. Click one to open the window filtered to that program.
  - **Profiles:** each profile, whether it's on, and its Automatic / On / Off switch
  - **Notify when rules apply**
  - **Check for updates daily**
  - **Start with Windows**
  - **Quit**
- **Start with Windows** adds an entry under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. It needs no admin rights. Launched that way, Affinity starts hidden in the tray, as a standard (unelevated) program.
- **Single instance:** launching the exe again brings up the copy that's already running instead of starting a second one.

### System helper (optional, off by default)
Services such as `audiodg.exe` (the Windows audio engine, run by LOCAL SERVICE) refuse changes from other programs, even ones run as administrator. Windows only lets a process with `SeDebugPrivilege` change them. Affinity itself never runs elevated, so for those processes there's an optional helper. It needs the installed version of Affinity; the portable one doesn't include it.

- **Turning it on:** tick **System helper** under *System rules*. A UAC prompt asks for administrator approval. On approval, a Windows service, *AffinityTool system helper*, is registered to run `C:\Program Files\AffinityTool\affinity-helper.exe` as SYSTEM.
- **Using it:** select a process Affinity can't change and press **Apply as system rule**. Each change to a system rule asks for administrator approval, and then the helper asks its own question, saying in plain words which program's rule changes and how. The helper applies it within a few seconds, and again every time that program starts, before anyone logs on.
- **Disabling or removing a system rule** (right-click, the details pane, or ✕) also asks for administrator approval. The helper then puts back the processes the rule changed, with the same reset as saved rules; a Realtime original goes back as Normal, since the helper never sets Realtime. A disabled system rule stays in the list, marked *Disabled*.
- **Keeping it applied:** every 2 seconds the helper checks that each process it changed still matches its rule, and puts it back if something else (another tool, Task Manager) has changed it. Each correction is logged. If a process is changed back more than 5 times in a minute, the helper stops correcting it and marks the rule *Failed: something else keeps changing it*, so two tools never fight forever. While a system rule exists, changing that process by hand is undone within 2 seconds; edit or remove the rule instead.
- **When it runs:** by default, **only while Affinity is running** (including in the tray). Affinity starts the helper's service when it opens, and the helper stops a few seconds after the last Affinity quits, so the SYSTEM process exists only while you use Affinity. Processes keep the cores it set. To apply system rules from boot instead, before anyone logs on, untick *Run the helper only while Affinity runs* (a UAC prompt, like a rule change).
  - Starting the service needs no UAC prompt: in this mode it lets people logged on at this PC *start* it, and nothing more. They can't stop or change it, and other services and network logons can't start it. Starting it only ever runs the fixed helper in Program Files, which applies the rules administrators approved.
  - Affinity tells the helper it's running by holding `Global\AffinityTool.Running` open. Any program could create that object, but that only keeps the helper running. It can't stop the helper or make it do anything else.
- **At startup:** no UAC prompt in either mode. *Start with Windows* starts Affinity as a standard program, which starts the helper (or it's already running from boot). Administrator approval is only needed to turn the helper on or off, change when it runs, or add, change or remove a system rule.
- **Turning it off:** untick the box (one more UAC prompt). This removes the service and the system rules.
- **Status:** the *System rules* list shows whether the helper is running, and for each rule whether it was applied, is waiting for the program to start, or failed and why.

### Logs
- **`C:\Program Files\AffinityTool\log\helper.log`:** what the system helper did: the privileges it kept, and the result for every process a system rule matched, with the reason when something failed. Only administrators and the helper's service can change it; anyone can read it. The helper only writes there after checking that nobody else can change the folder. Lines that repeat, such as one for each new process, stop after 20 an hour, so nothing can flood the log.
- **`C:\Program Files\AffinityTool\commands.log`:** what was approved at a UAC prompt: each install, uninstall, update and rule change. Only administrators can change it, not even the helper's service; anyone can read it.
- **`%LOCALAPPDATA%\AffinityTool\app.log`:** the app's side: startup (including starts hidden at logon and second launches), each saved rule applied or failed with the cores and priority, changes made by hand, rules saved and removed, saved rules turned on or off, tray menu commands, the startup setting, each helper command it ran through a UAC prompt with how the prompt was answered and the exit code, and any error shown in the window. **☰ → Open log folder** opens it.

Each log is moved to `*.old.log` once it passes 512 KB, so together they never take more than about 3 MB.

How it's kept small and hard to misuse:
- **A separate, tiny program.** The helper is a ~500 KB exe with no user interface and no third-party code beyond Microsoft's `windows` crate. The GPUI app is never elevated.
- **Fewest privileges.** Windows starts the service with only two privileges: `SeDebugPrivilege`, which the helper switches on only for the single call that opens a target process and off again straight after, and `SeChangeNotifyPrivilege`, which Windows requires. The helper then removes any others itself as well, and exits if that fails.
- **Can't change the PC.** The service runs with a write-restricted token: although it's SYSTEM, Windows only lets it write to its own log folder and its status key. It can't change its own exe, its rules, or other files and settings.
- **Locked down.** At startup it permanently gives up starting programs, generating code, and loading DLLs that aren't Microsoft's or come from the network. Both exes are built with Control Flow Guard.
- **Limited access to targets.** Opened processes only ever get the right to set and query affinity and priority, never to read or write memory, inject code or start threads.
- **Input only administrators can change.** Rules live in `HKLM\SOFTWARE\AffinityTool`, which standard users can read but not write. Each time it starts, the helper checks that this is still so, for that key and for its own folder, and exits if it isn't. Nothing a standard program writes (`%APPDATA%`, files, the clipboard) can steer the helper, and there's no pipe or socket to talk to it.
- **Where it may act:**
  - Rules match a program's **full path**, not just its name.
  - The helper only acts on processes running at **high or system integrity** (services and programs run as administrator). A standard user can't start such a process, so they can't get the helper to act on a program of their choosing. Standard processes are left to Affinity's own rules.
- **Asks for itself.** A UAC prompt only says that the helper wants to run, so another program could put one up just when you expect Affinity's. Before changing a rule, the elevated helper therefore shows what will change. Ordinary programs can't click in that window, *No* is the default, and it refuses more than one change at a time. Paths with invisible characters, or folder names ending in a space or dot, are refused, since they can pass for another path.
- **Built-in limits:**
  - **No Realtime priority:** it can freeze Windows.
  - **At least one CPU core.**
  - **Never touches core Windows processes:** `csrss`, `lsass`, `wininit`, `winlogon`, `services`, `smss`, `dwm` and similar, nor the helper itself.
  - **Protected processes:** Windows blocks protected processes (PPL, such as Defender) anyway.
- **Install location checks.** The helper only sets itself up from the copy the installer put in Program Files, found through Windows' known-folder API rather than environment variables. It never copies itself there from anywhere else: a file in a folder you can write to could be swapped by malware while the UAC prompt is open. It also refuses to register the service if anyone but SYSTEM, Administrators or TrustedInstaller could change the exe, its folder or Program Files itself.
- **DLL hijacking blocked.** Its DLL imports resolve from System32 only (`/DEPENDENTLOADFLAG`, plus `SetDefaultDllDirectories`), so DLLs placed next to it are never loaded.

Affinity itself also removes every privilege except `SeIncreaseBasePriorityPrivilege` (Realtime priority) and `SeChangeNotifyPrivilege` at startup. *About Affinity* lists the privileges it holds.

**Affinity doesn't run as administrator:** started that way, it says so and exits. It reads and writes its settings and log in your user folders, which any program of yours can redirect, so an elevated Affinity could be tricked into writing to protected files. With UAC turned off, every program is elevated, so it runs anyway.

### Updates (off until you say yes)
- **Asked once:** the first time Affinity opens, a bar asks whether to check for updates once a day. The setting is saved as off straight away (`update_check` in `config.json`), so the question doesn't come back even if you ignore it, and Affinity never contacts GitHub by itself unless you turn it on. **Check for updates daily**, in the ☰ menu and the tray menu, changes it; **☰ → Check for updates** checks once, now.
- **The check** asks GitHub's API for the latest release of this repository. It sends a plain request with a generic `AffinityTool-updater/<version>` user agent, and nothing about you or the PC.
- **Installing:** when a newer version is out, a bar offers **Install update**. After one UAC prompt, the helper in Program Files downloads the new installer, checks its SHA-256 against the release's `SHA256SUMS.txt`, saves it in a folder only administrators can change (`C:\Program Files\AffinityTool\update`) and runs it silently, and Affinity starts again. Affinity passes the helper only a version number, which must be newer than the installed one, so no other program can choose what gets installed or swap it along the way. This works whether or not the system helper is turned on. The system helper, if it's on, is set up again with the new version. Portable copies get a **Download** link to the release page instead.
- **Pinned TLS:** every connection (the API, the download link and the host it redirects to) must chain to one of a few certificate authority keys built into Affinity: Sectigo/USERTrust, Let's Encrypt (ISRG) and DigiCert, the CAs GitHub uses now or has used. A certificate from a root added on this PC, such as TLS inspection or malware, or from any other CA, is refused before anything is read or any redirect followed, with no fallback. If GitHub moves to a CA outside that set, updating stops working until you install a newer Affinity by hand.
- **Not code-signed:** releases aren't Authenticode-signed, so the checksum list comes from the same release as the installer. The pins make sure both come from GitHub.

### Window
- **☰ menu** with *About Affinity*, *Hide to tray*, *Open log folder*, *Check for updates*, *Check for updates daily* and *Quit*.
- **About panel** showing the version, author, license, the Rust compiler and target it was built with, the GPUI version, and the full license texts of all 269 third-party crates compiled into the app.

## Memory and CPU footprint

Measured on the release build (Windows 11, Ryzen 7 7800X3D, 16 logical cores, about 340 running processes), idle for 20 seconds in each state:

| State | Working set | Private memory | CPU |
|---|---|---|---|
| Window open | ~80 MB | ~79 MB | ~1.0% of one core |
| Hidden in tray | ~78 MB | ~92 MB | ~0.6% of one core |

- **Executable size:** 9.0 MB for `Affinity.exe`, self-contained (the C runtime is linked in, so no Visual C++ runtime is needed). The optional system helper is a separate 0.4 MB exe that uses no measurable CPU between its 2-second checks.
- **Where the memory goes:** most of it is GPUI's GPU renderer (Direct3D 11 and DirectComposition surfaces) and its text system. The process logic itself is small: a process snapshot is a few hundred short entries.
- **Where the CPU goes:** the 2-second process poll (one Toolhelp snapshot plus a priority and affinity query per process) runs on a background thread. While the window is open it also reads each process's CPU time and memory and the per-core load counters. When the window is hidden it skips those and doesn't repaint.
- **Variation:** your numbers will differ with GPU driver, display scaling and process count. For comparison, an Electron app typically starts at 150–300 MB.

## Requirements

- Windows 10 or 11, x64.
- A GPU with Direct3D 11 support (any GPU from the last decade).
- Administrator rights only to install and update Affinity, turn on the system helper and change system rules. Affinity itself runs without them, so Windows turns Realtime priority into High (unless UAC is off).

## Download

Prebuilt releases are on the [Releases page](https://github.com/ejpo/Affinity/releases), with SHA-256 checksums:

- **`Affinity-vX-setup.exe`:** an installer. It puts Affinity in `C:\Program Files\AffinityTool`, adds a Start menu entry and an uninstaller, and the uninstaller also removes the system helper if it's on. Installing needs administrator rights.
- **`Affinity-vX-windows-x64-portable.zip`:** nothing to install. Unzip anywhere and run `Affinity.exe`. It leaves out the system helper, which runs as SYSTEM and so has to come from Program Files; use the installer if you want it.

Neither is code-signed, so Windows SmartScreen may say "Windows protected your PC" the first time. Choose **More info → Run anyway**. To check a download first, compare its hash with `SHA256SUMS.txt`:

```powershell
(Get-FileHash .\Affinity-v0.5.0-setup.exe -Algorithm SHA256).Hash.ToLower()
```

## Building

Install Rust (MSVC toolchain) and the Visual Studio C++ build tools with a Windows SDK, then:

```powershell
cargo build --release --workspace
```

This writes `target\release\affinity_tool.exe` (the app) and `target\release\affinity-helper.exe` (the system helper). Both link the C runtime statically (see `.cargo/config.toml`), so they need no Visual C++ runtime. Release builds have no console window.

Run the tests with:

```powershell
cargo test --release --workspace
```

The installer is built with [Inno Setup 6](https://jrsoftware.org/isinfo.php) from [`installer/affinity.iss`](installer/affinity.iss):

```powershell
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" /DAppVersion=0.5.0 installer\affinity.iss
```

### CI and releases

GitHub Actions ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)) builds and tests every pull request on Windows, and builds the installer too. Compiler warnings count as errors. Each run keeps its build (both exes and the installer) as a downloadable artifact for 7 days. `main` is protected: changes land only through a pull request whose **Build and test** check passes.

Changes that never reach a build skip it: Markdown files, `.gitignore`, `.github/dependabot.yml`, `assets/icon.svg` and `tools/`. A first job compares the change with `main` and, for those, skips **Build and test**, which still counts as passed for the branch rule. Anything else builds, including `LICENSE` and `assets/THIRD_PARTY_LICENSES.txt` (both are compiled into the About panel) and any file not on that list.

Each push to `main` builds again and publishes a release tagged with the version in `Cargo.toml` (e.g. `v0.1.0`). If that version is already released, the run skips publishing and leaves a notice, so **bump `version` in `Cargo.toml` in the PR that should ship a new release.**

### Regenerating assets

- **Icon:** edit `assets/icon.svg`, then render the multi-size `.ico` and PNG with the bundled generator:

  ```powershell
  cargo run --release --manifest-path tools/icongen/Cargo.toml -- assets/icon.svg assets/icon.ico
  ```

- **Third-party licenses:** after adding or updating dependencies, regenerate the list shown in the About panel and commit it. CI fails when the committed list doesn't match the dependencies. This needs [`cargo-about`](https://github.com/EmbarkStudios/cargo-about), installed with `cargo install cargo-about --features cli`.

  ```powershell
  cargo about generate about.hbs -o assets/THIRD_PARTY_LICENSES.txt
  ```

  `about.toml` lists the licenses accepted for dependencies. Currently they're all permissive: MIT, Apache-2.0, BSD, ISC, Zlib, Unicode and similar.

## Project layout

| Path | What it is |
|---|---|
| `src/main.rs` | App state, rule enforcement, the main window UI, text input, ☰ menu |
| `src/proc.rs` | Win32 process layer: enumerate processes, read and set affinity and priority |
| `src/family.rs` | Which process started which, for rules that cover child processes |
| `src/profiles.rs` | Which profiles are on, and their order |
| `src/profile_ui.rs` | Profiles in the window: the list, drag and drop, the page to edit one |
| `src/transfer.rs` | Import and export: the file format, and what an import changes |
| `src/transfer_ui.rs` | The file dialogs and the panel that previews an import |
| `src/config.rs` | Saved rules (`config.json`) and the Start with Windows setting |
| `src/tray.rs` | Tray icon and its context menu |
| `src/win.rs` | Hide and show the window, single-instance guard, foreground window and power source, privileges, running the helper through UAC |
| `src/update.rs` | Update check: asks GitHub for the latest version |
| `src/about.rs` | About panel and the third-party license parser |
| `build.rs` | Embeds the icon and version resource, and records the rustc and GPUI versions for the About panel |
| `helper/src/lib.rs`, `helper/src/reg.rs` | Shared with the app: system-rule format and limits, registry layout, helper status |
| `helper/src/download.rs` | Shared with the app: downloads from GitHub over WinHTTP with pinned TLS, SHA-256 checks |
| `helper/src/main.rs` | The helper's commands: `run`, `install`, `uninstall`, `set-rules`, `set-mode`, `update` |
| `helper/src/update.rs` | The `update` command: download, check and run a newer installer |
| `helper/src/confirm.rs` | The question the helper asks before it changes a system rule |
| `helper/src/run.rs` | The helper's enforcement loop |
| `helper/src/sec.rs` | Privilege removal, the SeDebugPrivilege window, integrity and folder-permission checks |
| `helper/src/service.rs` | Shared with the app: the helper's Windows service, its restrictions and who may start it |
| `helper/src/svc.rs` | The service's own side: starting, stopping |
| `helper/src/task.rs` | Removes the scheduled task that ran the helper before 0.5.0 |
| `helper/src/presence.rs` | The marker that tells the helper Affinity is running |
| `installer/affinity.iss` | Inno Setup installer script |
| `assets/` | Icon sources, resource script, generated third-party licenses |
| `tools/icongen/` | Standalone SVG-to-ICO renderer, not part of the app |
| `.github/workflows/ci.yml` | CI build and test for pull requests, and releases from `main` |

## Limitations

- Supports up to 64 logical processors (one processor group).
- Closing the window doesn't quit the app; use *Quit* from the ☰ menu or the tray.
- Services and programs run as administrator can only be changed through the optional system helper; Affinity's own rules for them show "Can't change it directly: make it a system rule". Protected processes (PPL, such as anti-malware services) can't be changed at all.
- System rules have no Realtime priority. When the helper stops (Affinity closed in the default mode, or the helper turned off), processes keep the settings it set until they restart.
- Turning rules off restores processes to the settings they had before a rule touched them, but only for processes still running since Affinity applied the rule.

## License

Affinity is released under the [MIT License](LICENSE). Copyright © 2026 Ethan O'Donnell.

It's built with [GPUI](https://github.com/zed-industries/gpui) by Zed Industries (Apache-2.0) and 268 other open-source crates. Their licenses are listed in the app under ☰ → *About Affinity* → *Third-party licenses*, and in [`assets/THIRD_PARTY_LICENSES.txt`](assets/THIRD_PARTY_LICENSES.txt).
