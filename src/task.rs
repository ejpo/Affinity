//! "Start with Windows" as administrator. Run-key entries always start
//! unelevated, so an elevated start at logon uses a Task Scheduler task with
//! a logon trigger and "run with highest privileges". Windows starts it
//! elevated with no UAC prompt.

use windows::Win32::Foundation::{E_ACCESSDENIED, ERROR_FILE_NOT_FOUND};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, HRESULT};

use crate::config::MINIMIZED_ARG;
use crate::win;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Missing,
    Present,
    /// Task Scheduler wouldn't say (for example access denied).
    Unknown,
}

/// One task per Windows user, in the root folder of Task Scheduler.
fn task_name() -> String {
    match std::env::var("USERNAME") {
        Ok(user) if !user.is_empty() => format!("Affinity startup ({user})"),
        _ => "Affinity startup".into(),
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

fn describe(e: windows::core::Error) -> String {
    if e.code() == E_ACCESSDENIED {
        "the startup task was set up as administrator; run Affinity as administrator to change it".into()
    } else {
        e.message().trim().to_string()
    }
}

pub fn state() -> TaskState {
    let _com = win::Com::init();
    let Ok(folder) = root_folder() else { return TaskState::Unknown };
    match unsafe { folder.GetTask(&BSTR::from(task_name())) } {
        Ok(_) => TaskState::Present,
        Err(e) if not_found(&e) => TaskState::Missing,
        Err(_) => TaskState::Unknown,
    }
}

/// Create (or replace) the logon task. Needs an elevated process.
pub fn create() -> Result<(), String> {
    let sid = win::user_sid().ok_or("couldn't read your Windows account")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let xml = task_xml(&sid, &exe.display().to_string());
    let _com = win::Com::init();
    let folder = root_folder().map_err(describe)?;
    let none = VARIANT::default();
    unsafe {
        folder.RegisterTask(
            &BSTR::from(task_name()),
            &BSTR::from(xml),
            TASK_CREATE_OR_UPDATE.0,
            &none,
            &none,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &none,
        )
    }
    .map(|_| ())
    .map_err(describe)
}

/// Remove the logon task. Not having one counts as success.
pub fn delete() -> Result<(), String> {
    let _com = win::Com::init();
    let folder = root_folder().map_err(describe)?;
    match unsafe { folder.DeleteTask(&BSTR::from(task_name()), 0) } {
        Ok(()) => Ok(()),
        Err(e) if not_found(&e) => Ok(()),
        Err(e) => Err(describe(e)),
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
/// - `Delay`: give Explorer a moment to create the taskbar, or the tray
///   icon can't be added.
/// - `ExecutionTimeLimit PT0S`: the default (3 days) would kill the app.
/// - Battery settings: the defaults stop it, or never start it, on battery.
/// - `Priority 4`: tasks otherwise run at below-normal priority.
fn task_xml(user_sid: &str, exe: &str) -> String {
    let user = xml_escape(user_sid);
    let exe = xml_escape(exe);
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>Affinity</Author>
    <Description>Starts Affinity in the tray at logon, as administrator, so saved rules can change system processes. Created by Affinity's "Start with Windows" option.</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
      <Delay>PT10S</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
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
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{MINIMIZED_ARG}</Arguments>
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
    fn task_xml_escapes_and_sets_key_options() {
        let xml = task_xml("S-1-5-21-1", r"C:\Apps & Tools\affinity_tool.exe");
        assert!(xml.contains(r"<Command>C:\Apps &amp; Tools\affinity_tool.exe</Command>"));
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(xml.contains("<Arguments>--minimized</Arguments>"));
        assert_eq!(xml.matches("<UserId>S-1-5-21-1</UserId>").count(), 2);
    }

    /// Read-only: asks Task Scheduler whether the task exists.
    #[test]
    fn task_state_is_known_without_admin() {
        assert_ne!(state(), TaskState::Unknown);
    }
}
