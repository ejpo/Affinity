//! The service's own side: hands `run` over to Windows' service manager,
//! and passes on its request to stop.

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use windows::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, ERROR_SERVICE_SPECIFIC_ERROR, HANDLE, NO_ERROR};
use windows::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE,
    SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    SetServiceStatus, StartServiceCtrlDispatcherW,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::core::{HSTRING, PCWSTR, PWSTR};

use affinity_helper::service::SERVICE_NAME;
use affinity_helper::{Exit, log};

/// Set when Windows asks the service to stop.
static STOP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static STATUS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static RESULT: AtomicU32 = AtomicU32::new(Exit::Service as u32);

/// Run as the service. Returns once it has stopped, or straight away with
/// an error if anything but the service manager started this.
pub fn dispatch() -> Exit {
    match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
        Ok(event) => STOP.store(event.0, Ordering::SeqCst),
        Err(e) => return crate::fail(Exit::Service, "couldn't create the stop event", e.message()),
    }
    let mut name: Vec<u16> = SERVICE_NAME.encode_utf16().chain([0]).collect();
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR(name.as_mut_ptr()), lpServiceProc: Some(service_main) },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    if let Err(e) = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } {
        return crate::fail(Exit::Service, "not started by Windows' service manager", e.message());
    }
    Exit::from_code(RESULT.load(Ordering::SeqCst)).unwrap_or(Exit::Service)
}

/// Whoever starts the service can pass it arguments here. They're ignored.
unsafe extern "system" fn service_main(_count: u32, _args: *mut PWSTR) {
    let status = match unsafe { RegisterServiceCtrlHandlerExW(&HSTRING::from(SERVICE_NAME), Some(control), None) } {
        Ok(h) => h,
        Err(e) => return log::write(&format!("couldn't register with the service manager: {}", e.message())),
    };
    STATUS.store(status.0, Ordering::SeqCst);
    report(SERVICE_RUNNING, Exit::Ok);
    let exit = crate::run::run(HANDLE(STOP.load(Ordering::SeqCst)));
    RESULT.store(exit as u32, Ordering::SeqCst);
    report(SERVICE_STOPPED, exit);
}

unsafe extern "system" fn control(code: u32, _kind: u32, _data: *mut c_void, _context: *mut c_void) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report(SERVICE_STOP_PENDING, Exit::Ok);
            let _ = unsafe { SetEvent(HANDLE(STOP.load(Ordering::SeqCst))) };
            NO_ERROR.0
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
        _ => ERROR_CALL_NOT_IMPLEMENTED.0,
    }
}

fn report(state: SERVICE_STATUS_CURRENT_STATE, exit: Exit) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 },
        dwWin32ExitCode: if exit == Exit::Ok { 0 } else { ERROR_SERVICE_SPECIFIC_ERROR.0 },
        dwServiceSpecificExitCode: exit as u32,
        dwWaitHint: if state == SERVICE_STOP_PENDING { 10_000 } else { 0 },
        ..Default::default()
    };
    unsafe {
        let _ = SetServiceStatus(SERVICE_STATUS_HANDLE(STATUS.load(Ordering::SeqCst)), &status);
    }
}
