//! The Task Scheduler task that runs the helper as SYSTEM.

use std::path::Path;

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{
    IRegisteredTask, ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_SERVICE_ACCOUNT,
    TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, HRESULT};

use crate::{Mode, TASK_NAME};

struct Com(bool);

impl Com {
    fn init() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}

fn root_folder() -> windows::core::Result<ITaskFolder> {
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        service.GetFolder(&BSTR::from("\\"))
    }
}

fn not_found(e: &windows::core::Error) -> bool {
    e.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
}

fn existing() -> windows::core::Result<Option<IRegisteredTask>> {
    match unsafe { root_folder()?.GetTask(&BSTR::from(TASK_NAME)) } {
        Ok(t) => Ok(Some(t)),
        Err(e) if not_found(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Who may do what with the task. Administrators and SYSTEM: everything.
/// With `Mode::WithApp`, logged-on users may also read and run it, so a
/// standard Affinity can start it without a UAC prompt. Running it only
/// ever starts the fixed exe in Program Files with `run`, which applies the
/// rules administrators approved; users can't change or delete it.
///
/// The users' ACE uses specific rights (FR, FX: 0x1200a9), not generic
/// ones (GR, GX): Task Scheduler stores the descriptor as given, and a
/// stored ACE with only generic rights never matches an access check, so
/// users couldn't even read the task.
fn task_sddl(mode: Mode) -> &'static str {
    match mode {
        Mode::WithApp => "D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;AU)",
        Mode::Always => "D:P(A;;FA;;;BA)(A;;FA;;;SY)",
    }
}

fn register_xml(xml: String, flags: i32, sddl: &str) -> windows::core::Result<()> {
    let folder = root_folder()?;
    let none = VARIANT::default();
    unsafe {
        folder.RegisterTask(
            &BSTR::from(TASK_NAME),
            &BSTR::from(xml),
            flags,
            &none,
            &none,
            TASK_LOGON_SERVICE_ACCOUNT,
            &VARIANT::from(sddl),
        )
    }
    .map(|_| ())
    // Validate-only succeeds without returning a task, which the bindings
    // report as an error carrying a success code.
    .or_else(|e| if e.code().is_ok() { Ok(()) } else { Err(e) })
}

/// Create or replace the task, then set its permissions. Needs
/// administrator.
///
/// The permissions are set again explicitly: when the task already exists,
/// Task Scheduler keeps its old descriptor and ignores the one passed with
/// "create or update", so switching modes (or updating a helper from before
/// modes existed) would otherwise leave users unable to start it.
pub fn register(exe: &Path, mode: Mode) -> Result<(), String> {
    use windows::Win32::System::TaskScheduler::TASK_DONT_ADD_PRINCIPAL_ACE;
    let _com = Com::init();
    let sddl = task_sddl(mode);
    register_xml(task_xml(&exe.display().to_string(), mode), TASK_CREATE_OR_UPDATE.0, sddl)
        .map_err(|e| e.message())?;
    let task = existing().map_err(|e| e.message())?.ok_or("the task wasn't registered")?;
    unsafe { task.SetSecurityDescriptor(&BSTR::from(sddl), TASK_DONT_ADD_PRINCIPAL_ACE.0) }
        .map_err(|e| format!("couldn't set the task's permissions: {}", e.message()))
}

/// Check the task definition without registering it (no admin needed).
#[cfg(test)]
pub fn validate(exe: &str, mode: Mode) -> Result<(), String> {
    use windows::Win32::System::TaskScheduler::TASK_VALIDATE_ONLY;
    let _com = Com::init();
    register_xml(task_xml(exe, mode), TASK_VALIDATE_ONLY.0, task_sddl(mode)).map_err(|e| e.message())
}

/// Start the task now. Needs administrator or, with `Mode::WithApp`, any
/// logged-on user (see `task_sddl`). Already running is fine.
pub fn start() -> Result<(), String> {
    let _com = Com::init();
    let task = existing().map_err(|e| e.message())?.ok_or("the task isn't registered")?;
    unsafe { task.Run(&VARIANT::default()) }.map(|_| ()).map_err(|e| e.message())
}

/// Stop any running instance. Not having one, or no task, is fine.
pub fn stop() {
    let _com = Com::init();
    if let Ok(Some(task)) = existing() {
        unsafe {
            let _ = task.Stop(0);
        }
    }
}

/// Remove the task. Not having one counts as success.
pub fn delete() -> Result<(), String> {
    let _com = Com::init();
    let folder = root_folder().map_err(|e| e.message())?;
    match unsafe { folder.DeleteTask(&BSTR::from(TASK_NAME), 0) } {
        Ok(()) => Ok(()),
        Err(e) if not_found(&e) => Ok(()),
        Err(e) => Err(e.message()),
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The task definition. Notes on the non-default settings:
/// - Runs as SYSTEM (S-1-5-18). With `Mode::Always`, from boot, so rules
///   apply before anyone logs on. With `Mode::WithApp` there's no trigger:
///   Affinity starts it.
/// - No `RequiredPrivileges`: Task Scheduler only accepts it for LOCAL SERVICE
///   and NETWORK SERVICE tasks. The helper removes every privilege but two
///   itself, before it does anything else (`sec::keep_only_privileges`).
/// - `ExecutionTimeLimit PT0S`: the default (3 days) would stop it.
/// - Battery settings: the defaults stop it, or never start it, on battery.
/// - `RestartOnFailure`: start again if it ever crashes.
fn task_xml(exe: &str, mode: Mode) -> String {
    let exe = xml_escape(exe);
    let triggers = match mode {
        Mode::Always => "<Triggers>\n    <BootTrigger>\n      <Enabled>true</Enabled>\n    </BootTrigger>\n  </Triggers>",
        Mode::WithApp => "<Triggers />",
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>Affinity</Author>
    <Description>Affinity's optional system helper. Applies the system rules approved in Affinity (CPU cores and priority) to services and other processes Affinity can't change itself. Turn off "System helper" in Affinity to remove it.</Description>
  </RegistrationInfo>
  {triggers}
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>3</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>run</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_runs_as_system_from_boot_only_when_always() {
        let xml = task_xml(r"C:\Program Files\A & B\affinity-helper.exe", Mode::Always);
        assert!(xml.contains(r"<Command>C:\Program Files\A &amp; B\affinity-helper.exe</Command>"));
        assert!(xml.contains("<UserId>S-1-5-18</UserId>"));
        assert!(xml.contains("<BootTrigger>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));

        let xml = task_xml(r"C:\x.exe", Mode::WithApp);
        assert!(!xml.contains("<BootTrigger>") && xml.contains("<Triggers />"));
        assert!(xml.contains("<UserId>S-1-5-18</UserId>"));
    }

    #[test]
    fn only_with_app_lets_users_run_it() {
        assert!(task_sddl(Mode::WithApp).contains("(A;;FRFX;;;AU)"));
        // Specific rights: Task Scheduler stores the descriptor as given, and
        // generic rights (GR, GX) in a stored ACE never match an access check.
        assert!(!task_sddl(Mode::WithApp).contains("GR") && !task_sddl(Mode::WithApp).contains("GX"));
        assert!(!task_sddl(Mode::Always).contains(";;;AU)"));
        // Users never get more than read and run.
        assert!(!task_sddl(Mode::WithApp).contains("(A;;FA;;;AU)"));
    }

    /// Task Scheduler checks both definitions, permissions included,
    /// without registering anything.
    #[test]
    fn task_scheduler_accepts_both_definitions() {
        let exe = r"C:\Program Files\AffinityTool\affinity-helper.exe";
        validate(exe, Mode::Always).unwrap();
        validate(exe, Mode::WithApp).unwrap();
    }
}
