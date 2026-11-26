//! Windows Job objects for `bash`: kill a process and every descendant, including orphans
//! that `taskkill /T` (which walks parent links) misses, and cap their memory.
#![allow(
    unsafe_code,
    reason = "Win32 Job object and thread FFI; no safe std equivalent"
)]

use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_JOB_MEMORY,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectAssociateCompletionPortInformation,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

/// `JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT` and `JOB_OBJECT_MSG_JOB_MEMORY_LIMIT` (winnt.h).
const MEMORY_MSGS: [u32; 2] = [9, 10];

/// Handles kept as integers so the type is `Send` and `Sync`.
#[derive(Debug)]
pub struct Job {
    h: isize,
    /// Completion port receiving the job's notifications; 0 when not watched.
    port: isize,
    /// Memory-limit notifications read from `port` so far.
    hits: AtomicU64,
}

impl Job {
    /// A new, empty job. `kill_on_close`: closing the last handle ends every process in it.
    /// `memory`: the job's total commit charge; an allocation past it fails.
    pub fn new(kill_on_close: bool, memory: Option<u64>) -> Option<Self> {
        // SAFETY: null attributes and null name are documented valid arguments.
        let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if h.is_null() {
            return None;
        }
        let job = Self {
            h: h as isize,
            port: 0,
            hits: AtomicU64::new(0),
        };
        // SAFETY: an all-zero limit struct is valid; the flags are set below.
        let mut lim: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        if kill_on_close {
            lim.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        if let Some(b) = memory {
            lim.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            lim.JobMemoryLimit = usize::try_from(b).unwrap_or(usize::MAX);
        }
        if lim.BasicLimitInformation.LimitFlags != 0 {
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

    /// Attaches a completion port so [`Job::memory_hit`] can tell that the memory limit was
    /// reached. The port queues a message per process start and exit: a long-lived job must be
    /// drained ([`Job::memory_hits`]) as it goes.
    pub fn watched(mut self) -> Option<Self> {
        // SAFETY: a new port, not bound to any file.
        let port =
            unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
        if port.is_null() {
            return None;
        }
        self.port = port as isize;
        let info = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: std::ptr::null_mut(),
            CompletionPort: port,
        };
        // SAFETY: both handles are live; `info` is the struct this class expects, with its size.
        let ok = unsafe {
            SetInformationJobObject(
                self.h as HANDLE,
                JobObjectAssociateCompletionPortInformation,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            )
        };
        (ok != 0).then_some(self)
    }

    /// Whether a process of the job tried to commit memory past the limit (latched).
    pub fn memory_hit(&self) -> bool {
        self.memory_hits() > 0
    }

    /// How many times a process of the job tried to commit memory past the limit so far. Drains
    /// the queued notifications without waiting (so a long-lived watched job's queue stays as
    /// short as the processes started between two calls).
    pub fn memory_hits(&self) -> u64 {
        if self.port != 0 {
            let (mut msg, mut key, mut ov) = (0u32, 0usize, std::ptr::null_mut());
            // SAFETY: the port is live until `drop`; the out-parameters are valid locals.
            while unsafe {
                GetQueuedCompletionStatus(self.port as HANDLE, &mut msg, &mut key, &mut ov, 0)
            } != 0
            {
                if MEMORY_MSGS.contains(&msg) {
                    self.hits.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        self.hits.load(Ordering::Relaxed)
    }

    /// Puts the process behind `process` in this job (nested under any job it is already in).
    pub fn assign(&self, process: std::os::windows::io::RawHandle) -> bool {
        // SAFETY: the job handle is valid until `drop`; `process` is a live process handle
        // held by the caller's `Child` for the duration of this call.
        unsafe { AssignProcessToJobObject(self.h as HANDLE, process as HANDLE) != 0 }
    }

    pub fn kill(&self) {
        // SAFETY: the handle is valid until `drop`. Failure means the job is already empty.
        unsafe { TerminateJobObject(self.h as HANDLE, 1) };
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: closes the handles created in `new` and `watched`, exactly once. With
        // `kill_on_close` this ends every process still in the job.
        unsafe {
            if self.port != 0 {
                CloseHandle(self.port as HANDLE);
            }
            CloseHandle(self.h as HANDLE);
        }
    }
}

/// Physical memory of the machine, in bytes.
pub fn total_memory() -> Option<u64> {
    // SAFETY: all-zero is a valid MEMORYSTATUSEX; `dwLength` is set as the API requires.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `m` is a correctly sized out-struct.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(m.ullTotalPhys)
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
