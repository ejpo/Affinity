//! Affinity's optional system helper.
//!
//! Commands:
//!   run                 what the SYSTEM task runs: apply the system rules
//!   install             (administrator) copy to Program Files, register and start the task
//!   uninstall           (administrator) stop and remove the task, settings and copy
//!   set-rules RULE...   (administrator) replace the system rules
//!   set-mode MODE       (administrator) with-app (only while Affinity runs) or always
//!
//! Affinity runs `install`, `uninstall` and `set-rules` through a UAC prompt
//! and reads the exit code (see `affinity_helper::Exit`). The UAC prompt's
//! details show the exact command, including every rule.
//!
//! Every command logs what it did, and why it failed, to `helper.log` in the
//! install folder (`Program Files\AffinityTool`): only administrators can
//! change that file, and anyone can read it.

#![windows_subsystem = "windows"]

mod run;
mod sec;


use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Storage::FileSystem::{DeleteFileW, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use windows::core::{HSTRING, PCWSTR};

use affinity_helper::{Exit, HELPER_EXE, HELPER_LOG, Mode, SystemRule, VERSION, log, reg, same_path, task};

fn main() {
    // Only ever load DLLs from System32, never from next to this exe.
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    log_to_install_dir();
    let me = std::env::current_exe().map(|p| path_str(&p)).unwrap_or_default();
    log::write(&format!(
        "{command} started: v{VERSION}, {me}, elevated: {}",
        match affinity_helper::elevation() {
            Ok(e) => if e { "yes" } else { "no" }.to_string(),
            Err(e) => format!("couldn't tell ({})", e.message()),
        }
    ));
    let exit = match command {
        "run" => run::run(),
        "install" => install(),
        "uninstall" => uninstall(),
        "set-rules" => set_rules(&args[1..]),
        "set-mode" => set_mode(args.get(1).map(String::as_str)),
        _ => Exit::Usage,
    };
    log::write(&format!("{command} finished: {} (exit {})", exit.message(), exit as i32));
    std::process::exit(exit as i32);
}

/// Log to `helper.log` in the install folder, but only if administrators
/// alone can change that folder: the helper may run as SYSTEM, and SYSTEM
/// writing into a folder others control could be steered into overwriting
/// other files. Until then (or if it never passes) lines stay in memory.
fn log_to_install_dir() {
    let Some(dir) = affinity_helper::install_dir() else { return };
    if dir.is_dir() && sec::check_admin_only(&dir).is_ok() {
        log::set_file(dir.join(HELPER_LOG));
    }
}

fn path_str(p: &Path) -> String {
    p.display().to_string()
}

/// Log `what` failed and why, and return `exit`.
fn fail(exit: Exit, what: &str, why: impl std::fmt::Display) -> Exit {
    log::write(&format!("{what}: {why}"));
    exit
}

fn install() -> Exit {
    if !sec::is_elevated() {
        return Exit::NotAdmin;
    }
    let Some(pf) = affinity_helper::program_files() else {
        return fail(Exit::Copy, "couldn't find Program Files", "SHGetKnownFolderPath failed");
    };
    let dir = pf.join(affinity_helper::INSTALL_DIR);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return fail(Exit::Copy, &format!("couldn't create {}", dir.display()), e);
    }
    // The task will run whatever is at this path as SYSTEM, so only
    // administrators may be able to change it, its folder or the parent.
    for checked in [&pf, &dir] {
        if let Err(e) = sec::check_admin_only(checked) {
            return fail(Exit::UnsafeLocation, "unsafe install location", e);
        }
    }
    if log::file().is_none() {
        log::set_file(dir.join(HELPER_LOG));
    }
    let dest = dir.join(HELPER_EXE);
    let src = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return fail(Exit::Copy, "couldn't find this exe", e),
    };

    // A running copy would keep the file locked.
    task::stop();
    if same_path(&path_str(&src), &path_str(&dest)) {
        log::write("already running from the install folder; not copying");
    } else {
        let tmp = dir.join(format!("{HELPER_EXE}.new"));
        let copied = retry(|| std::fs::copy(&src, &tmp).map(|_| ()).map_err(|e| e.to_string()))
            .and_then(|()| retry(|| std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())));
        if let Err(e) = copied {
            let _ = std::fs::remove_file(&tmp);
            return fail(Exit::Copy, &format!("couldn't copy {} to {}", src.display(), dest.display()), e);
        }
        log::write(&format!("copied to {}", dest.display()));
    }
    if let Err(e) = sec::check_admin_only(&dest) {
        return fail(Exit::UnsafeLocation, "unsafe installed exe", e);
    }

    // Keep the rules and the mode across updates; a first install, or a
    // helper from before modes existed, gets the default.
    let rules = reg::read_multi(reg::VALUE_RULES).unwrap_or_default();
    let mode = Mode::stored().unwrap_or_default();
    let wrote = reg::write_multi(reg::VALUE_RULES, &rules)
        .and_then(|_| reg::write_string(reg::VALUE_MODE, mode.as_str()))
        .and_then(|_| reg::write_string(reg::VALUE_VERSION, VERSION))
        .and_then(|_| reg::write_string(reg::VALUE_EXE, &path_str(&dest)));
    if let Err(e) = wrote {
        return fail(Exit::Registry, &format!("couldn't write HKLM\\{}", reg::KEY), e);
    }
    log::write(&format!(
        "settings written to HKLM\\{} ({} existing rules kept, mode {})",
        reg::KEY,
        rules.len(),
        mode.as_str()
    ));
    if let Err(e) = task::register(&dest, mode) {
        return fail(Exit::Task, "couldn't register the task", e);
    }
    // Started now either way. With-app: Affinity is open (it ran this
    // command), and the helper stops by itself once Affinity closes.
    if let Err(e) = task::start() {
        return fail(Exit::Task, "couldn't start the task", e);
    }
    log::write(&format!("task \"{}\" registered and started", affinity_helper::TASK_NAME));
    Exit::Ok
}

/// Switch between running only while Affinity runs and running from boot.
/// Re-registers the task with the matching trigger and permissions.
fn set_mode(arg: Option<&str>) -> Exit {
    if !sec::is_elevated() {
        return Exit::NotAdmin;
    }
    let Some(mode) = arg.and_then(Mode::parse) else {
        return fail(Exit::Usage, "set-mode needs with-app or always", arg.unwrap_or("nothing"));
    };
    let Some(exe) = reg::read_string(reg::VALUE_EXE) else {
        return fail(Exit::Usage, "can't set the mode", "the helper isn't installed");
    };
    if let Err(e) = reg::write_string(reg::VALUE_MODE, mode.as_str()) {
        return fail(Exit::Registry, "couldn't save the mode", e);
    }
    if let Err(e) = task::register(Path::new(&exe), mode) {
        return fail(Exit::Task, "couldn't re-register the task", e);
    }
    // Already running is fine (the task ignores a second start).
    if let Err(e) = task::start() {
        return fail(Exit::Task, "couldn't start the task", e);
    }
    log::write(&format!("mode set to {}", mode.as_str()));
    Exit::Ok
}

fn uninstall() -> Exit {
    if !sec::is_elevated() {
        return Exit::NotAdmin;
    }
    task::stop();
    if let Err(e) = task::delete() {
        return fail(Exit::Task, "couldn't delete the task", e);
    }
    let installed = reg::read_string(reg::VALUE_EXE).map(PathBuf::from);
    if let Err(e) = reg::delete_key() {
        return fail(Exit::Registry, &format!("couldn't delete HKLM\\{}", reg::KEY), e);
    }
    log::write("task and settings removed");
    // Remove the copy in Program Files, unless it belongs to an installed
    // Affinity (the installer removes those).
    if let Some(exe) = installed {
        let dir = exe.parent().map(Path::to_path_buf);
        let part_of_install = dir.as_ref().is_some_and(|d| d.join("Affinity.exe").exists());
        if part_of_install {
            log::write("left the helper exe in place: it's part of an installed Affinity");
        } else if exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case(HELPER_EXE)) {
            let me = std::env::current_exe().map(|p| path_str(&p)).unwrap_or_default();
            let target = HSTRING::from(exe.as_os_str());
            unsafe {
                if same_path(&me, &path_str(&exe)) {
                    let _ = MoveFileExW(&target, PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT);
                    log::write(&format!("{} will be deleted at the next restart", exe.display()));
                } else if retry(|| DeleteFileW(&target).map_err(|e| e.message())).is_ok() {
                    log::write(&format!("deleted {}", exe.display()));
                } else {
                    log::write(&format!("couldn't delete {}", exe.display()));
                }
            }
            // The log goes with the folder; nothing is installed any more.
            if let Some(d) = dir {
                log::detach();
                let _ = std::fs::remove_file(d.join(HELPER_LOG));
                let _ = std::fs::remove_file(d.join("helper.old.log"));
                let _ = std::fs::remove_dir(d); // only if empty
            }
        }
    }
    Exit::Ok
}

fn set_rules(args: &[String]) -> Exit {
    if !sec::is_elevated() {
        return Exit::NotAdmin;
    }
    if reg::read_string(reg::VALUE_EXE).is_none() {
        return fail(Exit::Usage, "can't set rules", "the helper isn't installed");
    }
    let mut rules: Vec<SystemRule> = Vec::new();
    for line in args {
        let rule = match SystemRule::parse(line) {
            Ok(rule) => rule,
            Err(e) => return fail(Exit::BadRule, &format!("rejected rule {line}"), e),
        };
        rules.retain(|r| !same_path(&r.path, &rule.path));
        rules.push(rule);
    }
    let lines: Vec<String> = rules.iter().map(SystemRule::to_line).collect();
    match reg::write_multi(reg::VALUE_RULES, &lines) {
        Ok(()) => {
            log::write(&format!("{} rules saved: {}", lines.len(), lines.join(", ")));
            Exit::Ok
        }
        Err(e) => fail(Exit::Registry, "couldn't save the rules", e),
    }
}

/// A just-stopped helper can hold its exe open for a moment. Returns the
/// last error if it never succeeds.
fn retry(mut f: impl FnMut() -> Result<(), String>) -> Result<(), String> {
    let mut last = String::new();
    for _ in 0..25 {
        match f() {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(last)
}
