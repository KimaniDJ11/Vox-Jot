//! Windows job ownership shared by managed child processes.
#[cfg(windows)]
pub(crate) struct WindowsTree(windows::Win32::Foundation::HANDLE);
#[cfg(windows)]
impl WindowsTree {
    pub(crate) fn attach_raw(process: std::os::windows::io::RawHandle) -> Result<Self, String> {
        use windows::Win32::System::JobObjects::*;
        let job = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }
            .map_err(|error| format!("Failed to create the owned process job: {error}"))?;
        let tree = Self(job);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as _,
                std::mem::size_of_val(&limits) as u32,
            )
            .and_then(|_| {
                AssignProcessToJobObject(job, windows::Win32::Foundation::HANDLE(process))
            })
        }
        .map_err(|error| format!("Failed to attach the owned process job: {error}"))?;
        Ok(tree)
    }
    pub(crate) fn terminate(&self) -> Result<(), windows::core::Error> {
        unsafe { windows::Win32::System::JobObjects::TerminateJobObject(self.0, 1) }
    }
}
#[cfg(windows)]
impl Drop for WindowsTree {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}
