//! Small Win32 helpers: hide the GPUI window for tray behaviour, and the
//! single-instance guard.

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, IsIconic, IsWindowVisible, SW_HIDE, SW_SHOW, ShowWindow,
};
use windows::core::w;

pub const WINDOW_TITLE: &str = "Affinity";

/// Raw HWND, stored as an integer so it can live in plain app state.
#[derive(Clone, Copy, Debug)]
pub struct Hwnd(isize);

impl Hwnd {
    pub fn of(window: &Window) -> Option<Self> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(Self(h.hwnd.get())),
            _ => None,
        }
    }

    fn get(self) -> HWND {
        HWND(self.0 as *mut _)
    }

    pub fn hide(self) {
        unsafe {
            let _ = ShowWindow(self.get(), SW_HIDE);
        }
    }

    /// Un-hide only; GPUI's `activate_window` handles restore and focus.
    pub fn unhide(self) {
        unsafe {
            let _ = ShowWindow(self.get(), SW_SHOW);
        }
    }

    pub fn is_visible(self) -> bool {
        unsafe { IsWindowVisible(self.get()).as_bool() && !IsIconic(self.get()).as_bool() }
    }
}

/// Named auto-reset event: the first instance owns it and waits on it; a
/// later launch signals it ("show your window") and exits.
pub enum Instance {
    First(ShowSignal),
    AlreadyRunning,
}

pub struct ShowSignal(HANDLE);

// The handle is only waited on from one background thread.
unsafe impl Send for ShowSignal {}

impl ShowSignal {
    /// Blocks until another launch asks us to show the window.
    pub fn wait(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, INFINITE) }.0 == 0
    }
}

pub fn claim_single_instance() -> Instance {
    unsafe {
        // Intentionally never closed: it lives as long as the process.
        let Ok(event) = CreateEventW(None, false, false, w!("Local\\AffinityTool.Show")) else {
            return Instance::AlreadyRunning;
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Let the running instance take the foreground, then wake it.
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = SetEvent(event);
            Instance::AlreadyRunning
        } else {
            Instance::First(ShowSignal(event))
        }
    }
}
