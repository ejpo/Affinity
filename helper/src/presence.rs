//! "Is Affinity running?", for the helper's default mode, where it only
//! runs while Affinity does.
//!
//! Every running Affinity holds `Global\AffinityTool.Running` open; the
//! object exists exactly as long as at least one does, in any session.
//! The helper only checks whether it exists. Anyone could create it, but
//! that only keeps the helper running (the always-on mode's behaviour), so
//! nothing more is read into it.

use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Threading::{CreateEventW, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::core::{PCWSTR, w};

const MARKER: PCWSTR = w!("Global\\AffinityTool.Running");

/// Hold the marker open for the rest of this process's life. Called once by
/// the app at startup. Any logged-on user's Affinity may open it (several
/// users can run Affinity at once), and the medium integrity label lets an
/// unelevated Affinity open one an elevated Affinity created.
pub fn hold() -> Result<(), String> {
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
        let created = CreateEventW(Some(&raw const attrs), true, false, MARKER);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        // Never closed: the handle is the signal, for as long as we run.
        match created {
            Ok(_) => Ok(()),
            // Someone else made it with other permissions; just keep it open.
            Err(_) => OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, MARKER).map(|_| ()).map_err(|e| e.message()),
        }
    }
}

/// True while any Affinity holds the marker. Access denied still means it
/// exists.
pub fn app_running() -> bool {
    match unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, MARKER) } {
        Ok(h) => {
            unsafe {
                let _ = CloseHandle(h);
            }
            true
        }
        Err(e) => e.code() == E_ACCESSDENIED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holding_the_marker_shows_affinity_running() {
        hold().unwrap();
        assert!(app_running());
    }
}
