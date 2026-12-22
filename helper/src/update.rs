//! The `update` command: download a newer release's installer into a folder
//! only administrators can change, check it, and run it.
//!
//! Affinity passes nothing but a version number. The helper works out the
//! addresses, downloads over pinned TLS, checks the SHA-256 in memory and
//! writes the file itself, so there is never a file, folder or address a
//! standard program could have changed. This runs as the approving
//! administrator, never as SYSTEM.

use std::path::Path;

use affinity_helper::download::{self, Version};
use affinity_helper::{Exit, UPDATE_DIR, log};

use crate::{fail, installed_exe, sec};

/// The version to update to: a plain version, newer than this one, so an
/// approved prompt can't be used to bring back an older release's bugs.
fn wanted(arg: Option<&str>, current: Version) -> Result<Version, String> {
    let arg = arg.unwrap_or_default();
    let version = download::parse_version(arg).ok_or_else(|| format!("not a version: {arg}"))?;
    if version <= current {
        return Err(format!("{arg} isn't newer than this version"));
    }
    Ok(version)
}

pub fn update(arg: Option<&str>) -> Exit {
    if !sec::is_elevated() {
        return Exit::NotAdmin;
    }
    let version = match wanted(arg, download::current_version()) {
        Ok(v) => v,
        Err(e) => return fail(Exit::Usage, "can't update", e),
    };
    let exe = match installed_exe() {
        Ok(exe) => exe,
        Err(exit) => return exit,
    };
    let Some(dir) = exe.parent().map(|d| d.join(UPDATE_DIR)) else { return Exit::UnsafeLocation };

    log::write("downloading the installer from GitHub");
    let (data, hash) = match download::installer(version) {
        Ok(ok) => ok,
        Err(e) => return fail(Exit::Download, "couldn't download the update", e),
    };
    log::write(&format!("downloaded {} bytes, matches SHA256SUMS.txt ({hash})", data.len()));

    // Whatever an earlier update left there.
    if dir.exists() && let Err(e) = std::fs::remove_dir_all(&dir) {
        return fail(Exit::Installer, &format!("couldn't clear {}", dir.display()), e);
    }
    let setup = dir.join(download::installer_name(version));
    if let Err(e) = std::fs::create_dir(&dir).and_then(|()| std::fs::write(&setup, &data)) {
        return fail(Exit::Installer, &format!("couldn't save {}", setup.display()), e);
    }
    for checked in [&dir, &setup] {
        if let Err(e) = sec::check_admin_only(checked) {
            return fail(Exit::UnsafeLocation, "unsafe update folder", e);
        }
    }
    if let Err(e) = start(&setup, &dir) {
        return fail(Exit::Installer, &format!("couldn't start {}", setup.display()), e);
    }
    // Exit straight away: the installer is about to replace this exe.
    log::write("installer started");
    Exit::Ok
}

/// Run the installer silently; it starts Affinity again when it's done.
/// It unpacks itself into the temp folder, so that's the protected folder
/// too, rather than the user's.
fn start(setup: &Path, temp: &Path) -> std::io::Result<()> {
    std::process::Command::new(setup)
        .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/UPDATE=1"])
        .env("TEMP", temp)
        .env("TMP", temp)
        .current_dir(temp)
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_updates_to_a_newer_plain_version() {
        let now = (0, 5, 0);
        assert_eq!(wanted(Some("0.5.1"), now), Ok((0, 5, 1)));
        assert_eq!(wanted(Some("0.10.0"), now), Ok((0, 10, 0)));
        for bad in ["0.5.0", "0.4.9", "", "latest", "0.6", "0.6.0/../../x", "https://example.com/0.6.0"] {
            assert!(wanted(Some(bad), now).is_err(), "accepted: {bad}");
        }
        assert!(wanted(None, now).is_err());
    }
}
