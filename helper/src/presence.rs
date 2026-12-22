//! "Is Affinity running?", for the helper's default mode, where it only
//! runs while Affinity does.
//!
//! Every running Affinity holds `Global\AffinityTool.Running` open; the
//! object exists exactly as long as at least one does, in any session.
//! The helper only checks whether it exists. Anyone could create it, but
//! that only keeps the helper running (the always-on mode's behaviour), so
//! nothing more is read into it. Nor can another program stop the helper by
//! taking the name first, with permissions that keep Affinity out or for
//! another kind of object: anything by that name counts, and Affinity keeps
//! trying until it holds its own.

use std::sync::Mutex;

use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Threading::{CreateEventW, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::core::{PCWSTR, w};

const MARKER: PCWSTR = w!("Global\\AffinityTool.Running");

/// Hold the marker open for the rest of this process's life. The app calls
/// this at startup and on every pass; once it's held, that does nothing.
/// Any logged-on user's Affinity may open it (several users can run Affinity
/// at once), and the medium integrity label lets an unelevated Affinity open
/// one an elevated Affinity created.
pub fn hold() -> Result<(), String> {
    static HELD: Mutex<bool> = Mutex::new(false);
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if !*held {
        open_marker(MARKER)?;
        *held = true;
    }
    Ok(())
}

fn open_marker(name: PCWSTR) -> Result<(), String> {
    let sddl = w!("D:(A;;GA;;;AU)(A;;GA;;;SY)(A;;GA;;;BA)S:(ML;;NW;;;ME)");
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, SDDL_REVISION_1, &mut sd, None)
            .map_err(|e| e.message())?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let created = CreateEventW(Some(&raw const attrs), true, false, name);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        // Never closed: the handle is the signal, for as long as we run.
        match created {
            Ok(_) => Ok(()),
            // Someone else made it with other permissions; just keep it open.
            Err(_) => OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, name).map(|_| ()).map_err(|e| e.message()),
        }
    }
}

/// True while any Affinity holds the marker. Only "no such thing" is a no:
/// being kept out of it, or finding another kind of object, still means
/// something by that name exists.
pub fn app_running() -> bool {
    exists(MARKER)
}

fn exists(name: PCWSTR) -> bool {
    match unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, name) } {
        Ok(h) => {
            unsafe {
                let _ = CloseHandle(h);
            }
            true
        }
        Err(e) => e.code() != ERROR_FILE_NOT_FOUND.to_hresult(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holding_the_marker_shows_affinity_running() {
        hold().unwrap();
        hold().unwrap();
        assert!(app_running());
    }

    /// Another program has the name, as a mutex: Affinity can't hold its own
    /// marker, but the helper doesn't take that for Affinity being closed.
    #[test]
    fn a_squatted_name_still_counts_as_running() {
        use windows::Win32::System::Threading::CreateMutexW;
        let name = w!("Local\\AffinityTool.Test.Squatted");
        assert!(!exists(name));
        let squatter = unsafe { CreateMutexW(None, false, name) }.unwrap();
        assert!(open_marker(name).is_err());
        assert!(exists(name));
        unsafe { CloseHandle(squatter) }.unwrap();
        assert!(!exists(name));
        open_marker(name).unwrap();
        assert!(exists(name));
    }
}
