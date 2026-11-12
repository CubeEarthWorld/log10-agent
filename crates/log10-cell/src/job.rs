//! Windows Job objects for `bash`: kill a process and every descendant, including orphans
//! that `taskkill /T` (which walks parent links) misses.
#![allow(
    unsafe_code,
    reason = "Win32 Job object and thread FFI; no safe std equivalent"
)]

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

/// Handle kept as an integer so the type is `Send` and `Sync`.
#[derive(Debug)]
pub struct Job(isize);

impl Job {
    /// A new, empty job. `kill_on_close`: closing the last handle ends every process in it.
    pub fn new(kill_on_close: bool) -> Option<Self> {
        // SAFETY: null attributes and null name are documented valid arguments.
        let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if h.is_null() {
            return None;
        }
        let job = Self(h as isize);
        if kill_on_close {
            // SAFETY: an all-zero limit struct is valid; one flag is set below.
            let mut lim: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `h` is live; `lim` is the struct this class expects, with its size.
            let ok = unsafe {
                SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    (&raw const lim).cast(),
                    size_of_val(&lim) as u32,
                )
            };
            if ok == 0 {
                return None;
            }
        }
        Some(job)
    }

    /// Puts the process behind `process` in this job (nested under any job it is already in).
    pub fn assign(&self, process: std::os::windows::io::RawHandle) -> bool {
        // SAFETY: the job handle is valid until `drop`; `process` is a live process handle
        // held by the caller's `Child` for the duration of this call.
        unsafe { AssignProcessToJobObject(self.0 as HANDLE, process as HANDLE) != 0 }
    }

    pub fn kill(&self) {
        // SAFETY: the handle is valid until `drop`. Failure means the job is already empty.
        unsafe { TerminateJobObject(self.0 as HANDLE, 1) };
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: closes the handle created in `new`, exactly once. With `kill_on_close`
        // this ends every process still in the job.
        unsafe { CloseHandle(self.0 as HANDLE) };
    }
}

/// Resumes the threads of `pid`, a live child created with `CREATE_SUSPENDED` (std gives no
/// thread handle). The caller holds the process handle, so `pid` cannot have been reused.
pub fn resume(pid: u32) -> bool {
    // SAFETY: a snapshot of all threads; the handle is closed below.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return false;
    }
    // SAFETY: all-zero is a valid THREADENTRY32; `dwSize` is set as the API requires.
    let mut e: THREADENTRY32 = unsafe { std::mem::zeroed() };
    e.dwSize = size_of::<THREADENTRY32>() as u32;
    let mut resumed = false;
    // SAFETY: `snap` is a live snapshot handle and `e` a correctly sized out-struct.
    let mut more = unsafe { Thread32First(snap, &raw mut e) } != 0;
    while more {
        if e.th32OwnerProcessID == pid {
            // SAFETY: plain open of a thread id from the snapshot; null means it is gone.
            let t = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, e.th32ThreadID) };
            if !t.is_null() {
                // SAFETY: `t` is a live thread handle opened above with SUSPEND_RESUME, closed once.
                unsafe {
                    resumed |= ResumeThread(t) != u32::MAX;
                    CloseHandle(t);
                }
            }
        }
        // SAFETY: as for `Thread32First`.
        more = unsafe { Thread32Next(snap, &raw mut e) } != 0;
    }
    // SAFETY: closes the snapshot handle exactly once.
    unsafe { CloseHandle(snap) };
    resumed
}
