//! Affinity's optional system helper.
//!
//! Commands:
//!   run                 (Windows' service manager only) apply the system rules, as SYSTEM
//!   install             (administrator) register and start the service
//!   uninstall           (administrator) stop and remove the service and settings
//!   set-rules RULE...   (administrator) replace the system rules
//!   set-mode MODE       (administrator) with-app (only while Affinity runs) or always
//!   update VERSION      (administrator) download that release's installer and run it
//!
//! Affinity runs all but `run` through a UAC prompt and reads the exit code
//! (see `affinity_helper::Exit`). `set-rules` then asks for itself, in plain
//! words, before it changes a rule (`confirm.rs`).
//!
//! `install`, `set-mode` and `update` only work from the copy in Program
//! Files that Affinity's installer puts there. Anywhere else, whoever can
//! change this file could swap it after the UAC prompt was approved.
//!
//! Every command logs what it did, and why it failed, to files in the
//! install folder (`Program Files\AffinityTool`) that anyone can read. The
//! service has `log\helper.log`; the others have `commands.log`, which only
//! administrators can change.

#![windows_subsystem = "windows"]

mod confirm;
mod run;
mod sec;
mod svc;
mod update;

use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Storage::FileSystem::{DeleteFileW, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use windows::core::{HSTRING, PCWSTR};

use affinity_helper::{
    COMMANDS_LOG, Exit, HELPER_EXE, HELPER_LOG, LOG_DIR, Mode, SystemRule, VERSION, log, reg, same_path, service, task,
};

fn main() {
    // Only ever load DLLs from System32, never from next to this exe.
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    log_to_install_dir(command == "run");
    let me = std::env::current_exe().map(|p| path_str(&p)).unwrap_or_default();
    log::write(&format!(
        "{command} started: v{VERSION}, {me}, elevated: {}",
        match affinity_helper::elevation() {
            Ok(e) => if e { "yes" } else { "no" }.to_string(),
            Err(e) => format!("couldn't tell ({})", e.message()),
        }
    ));
    let exit = match command {
        "run" => svc::dispatch(),
        "install" => install(),
        "uninstall" => uninstall(),
        "set-rules" => set_rules(&args[1..]),
        "set-mode" => set_mode(args.get(1).map(String::as_str)),
        "update" => update::update(args.get(1).map(String::as_str)),
        _ => Exit::Usage,
    };
    log::write(&format!("{command} finished: {} (exit {})", exit.message(), exit as i32));
    std::process::exit(exit as i32);
}

/// Log to the install folder (the service: to its `log` folder there), but
/// only if nobody but administrators, and the service for its own, can
/// change it: an elevated program writing into a folder others control
/// could be steered into overwriting other files. Until then (or if it
/// never passes) lines stay in memory. The elevated commands create the
/// service's folder; it can't.
fn log_to_install_dir(service: bool) {
    let Some(dir) = affinity_helper::install_dir() else { return };
    if !dir.is_dir() || sec::check_admin_only(&dir).is_err() {
        return;
    }
    let logs = dir.join(LOG_DIR);
    if !service && sec::is_elevated() {
        let _ = std::fs::create_dir(&logs);
        if let Err(e) = sec::protect_log_folder(&logs) {
            log::write(&format!("couldn't set the log folder's permissions: {e}"));
        }
        // Where helpers before 0.5.0 kept it. Copied, so it gets the new
        // folder's permissions.
        let (old, new) = (dir.join(HELPER_LOG), logs.join(HELPER_LOG));
        if old.is_file() && !new.exists() && std::fs::copy(&old, &new).is_ok() {
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::remove_file(dir.join("helper.old.log"));
        }
    }
    if !service {
        log::set_file(dir.join(COMMANDS_LOG));
    } else if sec::check_admin_or_service_only(&logs).is_ok() {
        log::set_file(logs.join(HELPER_LOG));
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

/// This exe's path, if it is the copy in Program Files and only
/// administrators can change it, its folder or Program Files itself.
/// Otherwise a refusal, already logged. The service runs that path as SYSTEM,
/// so nothing else may ever be registered, and the helper never copies
/// itself there: a file outside Program Files could be swapped between the
/// UAC prompt and the copy.
fn installed_exe() -> Result<PathBuf, Exit> {
    let Some(pf) = affinity_helper::program_files() else {
        return Err(fail(Exit::UnsafeLocation, "couldn't find Program Files", "SHGetKnownFolderPath failed"));
    };
    let dir = pf.join(affinity_helper::INSTALL_DIR);
    let exe = dir.join(HELPER_EXE);
    let me = std::env::current_exe().map(|p| path_str(&p)).unwrap_or_default();
    if !same_path(&me, &path_str(&exe)) {
        return Err(fail(Exit::NotInstalled, "refused", format!("running from {me}, not {}", exe.display())));
    }
    for checked in [&pf, &dir, &exe] {
        if let Err(e) = sec::check_admin_only(checked) {
            return Err(fail(Exit::UnsafeLocation, "unsafe install location", e));
        }
    }
    Ok(exe)
}

fn install() -> Exit {
    if !sec::is_elevated() {
        return Exit::NotAdmin;
    }
    let exe = match installed_exe() {
        Ok(exe) => exe,
        Err(exit) => return exit,
    };
    // An older helper may still be running from before an update.
    service::stop();
    // Before 0.5.0 it was a scheduled task.
    match task::remove() {
        Ok(true) => log::write("removed the scheduled task older versions used"),
        Ok(false) => {}
        Err(e) => return fail(Exit::Service, "couldn't remove the old scheduled task", e),
    }
    if let Err(e) = reg::prepare() {
        return fail(Exit::Registry, &format!("couldn't set up HKLM\\{}", reg::KEY), e);
    }

    // Keep the rules and the mode across updates; a first install, or a
    // helper from before modes existed, gets the default.
    let rules = reg::read_multi(reg::VALUE_RULES).unwrap_or_default();
    let mode = Mode::stored().unwrap_or_default();
    let wrote = reg::write_multi(reg::VALUE_RULES, &rules)
        .and_then(|_| reg::write_string(reg::VALUE_MODE, mode.as_str()))
        .and_then(|_| reg::write_string(reg::VALUE_VERSION, VERSION))
        .and_then(|_| reg::write_string(reg::VALUE_EXE, &path_str(&exe)));
    if let Err(e) = wrote {
        return fail(Exit::Registry, &format!("couldn't write HKLM\\{}", reg::KEY), e);
    }
    log::write(&format!(
        "settings written to HKLM\\{} ({} existing rules kept, mode {})",
        reg::KEY,
        rules.len(),
        mode.as_str()
    ));
    if let Err(e) = service::register(&exe, mode) {
        return fail(Exit::Service, "couldn't register the service", e);
    }
    // Started now either way. With-app: Affinity is open (it ran this
    // command), and the helper stops by itself once Affinity closes.
    if let Err(e) = service::start() {
        return fail(Exit::Service, "couldn't start the service", e);
    }
    log::write(&format!("service {} registered and started", service::SERVICE_NAME));
    Exit::Ok
}

/// Switch between running only while Affinity runs and running from boot.
/// Re-registers the service with the matching start type and permissions.
fn set_mode(arg: Option<&str>) -> Exit {
    if !sec::is_elevated() {
        return Exit::NotAdmin;
    }
    let Some(mode) = arg.and_then(Mode::parse) else {
        return fail(Exit::Usage, "set-mode needs with-app or always", arg.unwrap_or("nothing"));
    };
    if reg::read_string(reg::VALUE_EXE).is_none() {
        return fail(Exit::Usage, "can't set the mode", "the helper isn't installed");
    }
    let exe = match installed_exe() {
        Ok(exe) => exe,
        Err(exit) => return exit,
    };
    if let Err(e) = reg::write_string(reg::VALUE_MODE, mode.as_str()) {
        return fail(Exit::Registry, "couldn't save the mode", e);
    }
    if let Err(e) = service::register(&exe, mode) {
        return fail(Exit::Service, "couldn't re-register the service", e);
    }
    // Already running is fine.
    if let Err(e) = service::start() {
        return fail(Exit::Service, "couldn't start the service", e);
    }
    log::write(&format!("mode set to {}", mode.as_str()));
    Exit::Ok
}

fn uninstall() -> Exit {
    if !sec::is_elevated() {
        return Exit::NotAdmin;
    }
    if let Err(e) = service::delete().and_then(|()| task::remove().map(|_| ())) {
        return fail(Exit::Service, "couldn't remove the service", e);
    }
    let installed = reg::read_string(reg::VALUE_EXE).map(PathBuf::from);
    if let Err(e) = reg::delete_key() {
        return fail(Exit::Registry, &format!("couldn't delete HKLM\\{}", reg::KEY), e);
    }
    log::write("service and settings removed");
    // Remove the copy in Program Files, unless it belongs to an installed
    // Affinity (the installer removes those). Only helpers turned on from
    // a portable Affinity before 0.5.0 are on their own there.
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
                let _ = std::fs::remove_dir_all(d.join(LOG_DIR));
                let _ = std::fs::remove_file(d.join(COMMANDS_LOG));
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
    let current: Vec<SystemRule> =
        reg::read_multi(reg::VALUE_RULES).unwrap_or_default().iter().filter_map(|l| SystemRule::parse(l).ok()).collect();
    match confirm::changes(&current, &rules).as_slice() {
        [] => {}
        [change] => {
            let shown = change.replace("\n\n", ": ").replace('\n', ", ");
            if !confirm::ask(change) {
                return fail(Exit::Declined, "not approved", shown);
            }
            log::write(&format!("approved: {shown}"));
        }
        many => return fail(Exit::ManyChanges, "refused", format!("{} changes at once", many.len())),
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
