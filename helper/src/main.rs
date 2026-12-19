//! Affinity's optional system helper.
//!
//! Commands:
//!   run                 what the SYSTEM task runs: apply the system rules
//!   install             (administrator) copy to Program Files, register and start the task
//!   uninstall           (administrator) stop and remove the task, settings and copy
//!   set-rules RULE...   (administrator) replace the system rules
//!
//! Affinity runs `install`, `uninstall` and `set-rules` through a UAC prompt
//! and reads the exit code (see `affinity_helper::Exit`). The UAC prompt's
//! details show the exact command, including every rule.

#![windows_subsystem = "windows"]

mod run;
mod sec;
mod task;

use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Storage::FileSystem::{DeleteFileW, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{HSTRING, PCWSTR};

use affinity_helper::{Exit, HELPER_EXE, SystemRule, VERSION, reg, same_path};

fn main() {
    // Only ever load DLLs from System32, never from next to this exe.
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exit = match args.first().map(String::as_str) {
        Some("run") => run::run(),
        Some("install") => install(),
        Some("uninstall") => uninstall(),
        Some("set-rules") => set_rules(&args[1..]),
        _ => Exit::Usage,
    };
    std::process::exit(exit as i32);
}

/// Program Files, as Windows records it (not from the environment, which
/// the user who started us controls).
fn program_files() -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
        let path = p.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(p.0.cast()));
        path
    }
}

fn path_str(p: &Path) -> String {
    p.display().to_string()
}

fn install() -> Exit {
    if !sec::is_elevated() {
        return Exit::NotAdmin;
    }
    let Some(pf) = program_files() else { return Exit::Copy };
    let dir = pf.join("Affinity");
    if std::fs::create_dir_all(&dir).is_err() {
        return Exit::Copy;
    }
    // The task will run whatever is at this path as SYSTEM, so only
    // administrators may be able to change it, its folder or the parent.
    if sec::check_admin_only(&pf).is_err() || sec::check_admin_only(&dir).is_err() {
        return Exit::UnsafeLocation;
    }
    let dest = dir.join(HELPER_EXE);
    let Ok(src) = std::env::current_exe() else { return Exit::Copy };

    // A running copy would keep the file locked.
    task::stop();
    if !same_path(&path_str(&src), &path_str(&dest)) {
        let tmp = dir.join(format!("{HELPER_EXE}.new"));
        let copied = retry(|| std::fs::copy(&src, &tmp).is_ok()) && retry(|| std::fs::rename(&tmp, &dest).is_ok());
        if !copied {
            let _ = std::fs::remove_file(&tmp);
            return Exit::Copy;
        }
    }
    if sec::check_admin_only(&dest).is_err() {
        return Exit::UnsafeLocation;
    }

    let rules = reg::read_multi(reg::VALUE_RULES).unwrap_or_default();
    let wrote = reg::write_multi(reg::VALUE_RULES, &rules)
        .and_then(|_| reg::write_string(reg::VALUE_VERSION, VERSION))
        .and_then(|_| reg::write_string(reg::VALUE_EXE, &path_str(&dest)));
    if wrote.is_err() {
        return Exit::Registry;
    }
    if task::register(&dest).is_err() || task::start().is_err() {
        return Exit::Task;
    }
    Exit::Ok
}

fn uninstall() -> Exit {
    if !sec::is_elevated() {
        return Exit::NotAdmin;
    }
    task::stop();
    if task::delete().is_err() {
        return Exit::Task;
    }
    let installed = reg::read_string(reg::VALUE_EXE).map(PathBuf::from);
    if reg::delete_key().is_err() {
        return Exit::Registry;
    }
    // Remove the copy in Program Files, unless it belongs to an installed
    // Affinity (the installer removes those).
    if let Some(exe) = installed {
        let dir = exe.parent().map(Path::to_path_buf);
        let part_of_install = dir.as_ref().is_some_and(|d| d.join("Affinity.exe").exists());
        if !part_of_install && exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case(HELPER_EXE)) {
            let me = std::env::current_exe().map(|p| path_str(&p)).unwrap_or_default();
            let target = HSTRING::from(exe.as_os_str());
            unsafe {
                if same_path(&me, &path_str(&exe)) {
                    let _ = MoveFileExW(&target, PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT);
                } else {
                    retry(|| DeleteFileW(&target).is_ok());
                }
            }
            if let Some(d) = dir {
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
        return Exit::Usage;
    }
    let mut rules: Vec<SystemRule> = Vec::new();
    for line in args {
        let Ok(rule) = SystemRule::parse(line) else { return Exit::BadRule };
        rules.retain(|r| !same_path(&r.path, &rule.path));
        rules.push(rule);
    }
    let lines: Vec<String> = rules.iter().map(SystemRule::to_line).collect();
    match reg::write_multi(reg::VALUE_RULES, &lines) {
        Ok(()) => Exit::Ok,
        Err(_) => Exit::Registry,
    }
}

/// A just-stopped helper can hold its exe open for a moment.
fn retry(mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..25 {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}
