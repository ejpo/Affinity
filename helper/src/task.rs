//! The Task Scheduler task that ran the helper before 0.5.0, when it became
//! a Windows service (`service.rs`). Only here to be removed.

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{ITaskService, TaskScheduler};
use windows::Win32::System::Variant::VARIANT;
use windows::core::BSTR;

const TASK_NAME: &str = "AffinityTool system helper";

/// Stop and remove the task. True if there was one.
pub fn remove() -> Result<bool, String> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let removed = (|| {
            let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let none = VARIANT::default();
            service.Connect(&none, &none, &none, &none)?;
            let folder = service.GetFolder(&BSTR::from("\\"))?;
            let name = BSTR::from(TASK_NAME);
            let task = match folder.GetTask(&name) {
                Ok(task) => task,
                Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(false),
                Err(e) => return Err(e),
            };
            let _ = task.Stop(0);
            folder.DeleteTask(&name, 0).map(|()| true)
        })();
        if com {
            CoUninitialize();
        }
        removed.map_err(|e: windows::core::Error| e.message())
    }
}
