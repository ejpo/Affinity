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
- **Live process list** of every running process with its PID, priority class and CPU affinity, refreshed every 2 seconds. Processes you don't have rights to open (system and protected processes) are shown greyed out.
- **Type to filter** by name or PID. Typing anywhere in the window filters the list, including Unicode, IME input and paste (Ctrl+V). Backspace deletes a character, Ctrl+Backspace or Esc clears the filter, and Enter selects the only match.
- **CPU affinity editor** with one toggle per logical processor, plus presets: *All*, *First half*, *Second half* and *Even*.
- **Priority classes:** Idle, Below normal, Normal, Above normal, High and Realtime. Realtime needs administrator rights; without them Windows silently uses High.

### Saved rules
- **Apply & remember** saves a rule keyed on the executable name (e.g. `game.exe`).
- Rules are applied automatically to every matching process, including ones started later. Affinity checks for new processes every 2 seconds.
- **Apply rules** is a master on/off switch. Turning it off **restores the original affinity and priority** of every process a rule changed, and turning it back on re-applies the rules.
- Rules are stored in `%APPDATA%\AffinityTool\config.json`.

### Tray and startup
- **Closing the window hides it to the system tray.** The app keeps enforcing rules in the background.
- Left-click the tray icon to open the window. Right-click it for a menu:
  - **Open Affinity**
  - **Apply saved rules:** the on/off switch
  - **Saved rules:** every rule with its cores, priority and how many matching processes are running. Click one to open the window filtered to that program.
  - **Start with Windows**
  - **Quit**
- **Start with Windows** adds an entry under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. It needs no admin rights. Launched that way, Affinity starts hidden in the tray, **without** administrator rights.
- **Start with Windows as administrator:** tick the box while Affinity runs as administrator and it creates a Task Scheduler logon task ("Affinity startup (*your user*)") set to run with highest privileges instead. Windows then starts it elevated at logon with no UAC prompt, so rules for service processes such as `audiodg.exe` keep working after a reboot. The checkbox reads "Start with Windows (as admin)". Turning it off again needs administrator rights too.
- **Single instance:** launching the exe again brings up the copy that's already running instead of starting a second one, including when that copy runs as administrator.

### Administrator rights and least privilege
- Some processes, such as `audiodg.exe` (run by LOCAL SERVICE) and other services, only accept changes from an administrator. A rule that hits one shows **Needs administrator** in the window and the tray menu.
- **☰ → Restart as administrator** relaunches Affinity elevated (UAC prompt). An **Administrator** badge in the toolbar shows when it runs that way.
- At startup Affinity permanently removes every privilege from its own token except the two it can use: `SeIncreaseBasePriorityPrivilege` (Realtime priority) and `SeChangeNotifyPrivilege` (required by Windows). Even elevated, it doesn't hold `SeDebugPrivilege`, `SeTakeOwnershipPrivilege`, `SeLoadDriverPrivilege` and the rest, so they can't be misused through it. *About Affinity* lists the privileges it holds.
- It only ever opens other processes for "set information" and "query limited information": enough to change affinity and priority, but never to read or write their memory.


### Window
- **☰ menu** with *About Affinity*, *Hide to tray*, *Restart as administrator* (when not elevated) and *Quit*.
- **About panel** showing the version, author, license, the Rust compiler and target it was built with, the GPUI version, and the full license texts of all 269 third-party crates compiled into the app.

## Memory and CPU footprint

Measured on the release build (Windows 11, Ryzen 7 7800X3D, 16 logical cores, about 340 running processes), idle for 20 seconds in each state:

| State | Working set | Private memory | CPU |
|---|---|---|---|
| Window open | ~79 MB | ~93 MB | ~1.3% of one core |
| Hidden in tray | ~78 MB | ~92 MB | ~0.6% of one core |

- **Executable size:** 8.8 MB, a single self-contained `.exe` with no runtime or installer.
- **Where the memory goes:** most of it is GPUI's GPU renderer (Direct3D 11 and DirectComposition surfaces) and its text system. The process logic itself is small: a process snapshot is a few hundred short entries.
- **Where the CPU goes:** the 2-second process poll (one Toolhelp snapshot plus a priority and affinity query per process) runs on a background thread. When the window is hidden it doesn't repaint.
- **Variation:** your numbers will differ with GPU driver, display scaling and process count. For comparison, an Electron app typically starts at 150–300 MB.

## Requirements

- Windows 10 or 11, x64.
- A GPU with Direct3D 11 support (any GPU from the last decade).
- Administrator rights only if you want to change system processes or use Realtime priority.

## Download

Prebuilt releases are on the [Releases page](https://github.com/ejpo/Affinity/releases): a single `.exe`, or a `.zip` that also contains the license files, with SHA-256 checksums. Nothing needs installing; run the exe.

The exe isn't code-signed, so the first time you run it Windows SmartScreen may say "Windows protected your PC". Choose **More info → Run anyway**. To check the download first, compare its hash with `SHA256SUMS.txt`:

```powershell
(Get-FileHash .\Affinity-v0.1.0-windows-x64.exe -Algorithm SHA256).Hash.ToLower()
```

## Building

Install Rust (MSVC toolchain) and the Visual Studio C++ build tools with a Windows SDK, then:

```powershell
cargo build --release
```

The exe is written to `target\release\affinity_tool.exe`. Release builds have no console window.

Run the tests with:

```powershell
cargo test
```

### CI and releases

GitHub Actions ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)) builds and tests every pull request on Windows. Compiler warnings count as errors. `main` is protected: changes land only through a pull request whose **Build and test** check passes.

Each push to `main` builds again and publishes a release tagged with the version in `Cargo.toml` (e.g. `v0.1.0`). If that version is already released, the run skips publishing and leaves a notice, so **bump `version` in `Cargo.toml` in the PR that should ship a new release.**

### Regenerating assets

- **Icon:** edit `assets/icon.svg`, then render the multi-size `.ico` and PNG with the bundled generator:

  ```powershell
  cargo run --release --manifest-path tools/icongen/Cargo.toml -- assets/icon.svg assets/icon.ico
  ```

- **Third-party licenses:** after adding or updating dependencies, regenerate the list shown in the About panel. This needs [`cargo-about`](https://github.com/EmbarkStudios/cargo-about), installed with `cargo install cargo-about --features cli`.

  ```powershell
  cargo about generate about.hbs -o assets/THIRD_PARTY_LICENSES.txt
  ```

  `about.toml` lists the licenses accepted for dependencies. Currently they're all permissive: MIT, Apache-2.0, BSD, ISC, Zlib, Unicode and similar.

## Project layout

| Path | What it is |
|---|---|
| `src/main.rs` | App state, rule enforcement, the main window UI, text input, ☰ menu |
| `src/proc.rs` | Win32 process layer: enumerate processes, read and set affinity and priority |
| `src/config.rs` | Saved rules (`config.json`) and the Start with Windows setting |
| `src/task.rs` | The elevated Start with Windows logon task (Task Scheduler) |
| `src/tray.rs` | Tray icon and its context menu |
| `src/win.rs` | Hide and show the window, single-instance guard, elevation and privilege handling |
| `src/about.rs` | About panel and the third-party license parser |
| `build.rs` | Embeds the icon and records the rustc and GPUI versions for the About panel |
| `assets/` | Icon sources, resource script, generated third-party licenses |
| `tools/icongen/` | Standalone SVG-to-ICO renderer, not part of the app |
| `.github/workflows/ci.yml` | CI build and test for pull requests, and releases from `main` |

## Limitations

- Supports up to 64 logical processors (one processor group).
- Closing the window doesn't quit the app; use *Quit* from the ☰ menu or the tray.
- Changing system, service or other users' processes needs Affinity to run as administrator; rules for them show "Needs administrator" otherwise. Protected processes (PPL, such as anti-malware services) can't be changed even then.
- Turning rules off restores processes to the settings they had before a rule touched them, but only for processes still running since Affinity applied the rule.

## License

Affinity is released under the [MIT License](LICENSE). Copyright © 2026 Ethan O'Donnell.

It's built with [GPUI](https://github.com/zed-industries/gpui) by Zed Industries (Apache-2.0) and 268 other open-source crates. Their licenses are listed in the app under ☰ → *About Affinity* → *Third-party licenses*, and in [`assets/THIRD_PARTY_LICENSES.txt`](assets/THIRD_PARTY_LICENSES.txt).
