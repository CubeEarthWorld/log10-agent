//! M0 prototype: AppContainer + Job launcher, SIDs and ACE helpers (copied down from
//! crates/log10-cell/src/windows, simplified; prototype only).
#![allow(clippy::missing_safety_doc)]

use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::Isolation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::*;

pub const MODIFY: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE;
pub const RX: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
pub const ATTR: u32 = FILE_READ_ATTRIBUTES | SYNCHRONIZE;

pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn hresult(code: i32) -> io::Result<()> {
    let u = code as u32;
    if code >= 0 {
        Ok(())
    } else if u & 0xFFFF_0000 == 0x8007_0000 {
        Err(io::Error::from_raw_os_error((u & 0xFFFF) as i32))
    } else {
        Err(io::Error::other(format!("HRESULT {u:#x}")))
    }
}

fn win32(c: u32) -> io::Result<()> {
    if c == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(c as i32)) }
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sid(Vec<u32>);

impl Sid {
    unsafe fn copy(p: PSID) -> Self {
        let len = unsafe { GetLengthSid(p) } as usize;
        let mut v = vec![0u32; len.div_ceil(4)];
        unsafe { std::ptr::copy_nonoverlapping(p.cast::<u8>(), v.as_mut_ptr().cast::<u8>(), len) };
        Self(v)
    }
    pub fn parse(s: &str) -> io::Result<Self> {
        let w = wide(s);
        let mut p = null_mut();
        check(unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut p) })?;
        let _f = Local(p);
        Ok(unsafe { Self::copy(p) })
    }
    pub fn ptr(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }
    pub fn string(&self) -> String {
        let mut s = null_mut();
        assert!(unsafe { ConvertSidToStringSidW(self.ptr(), &mut s) } != 0);
        let _f = Local(s.cast());
        let mut n = 0;
        while unsafe { *s.add(n) } != 0 {
            n += 1;
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s, n) })
    }
}

/// Creates the profile or returns the existing one's SID.
pub fn create_profile(name: &str) -> io::Result<Sid> {
    let w = wide(name);
    let mut p = null_mut();
    let code = unsafe { CreateAppContainerProfile(w.as_ptr(), w.as_ptr(), w.as_ptr(), null(), 0, &mut p) };
    if code == 0x8007_00B7_u32 as i32 {
        return container_sid(name);
    }
    hresult(code)?;
    let s = unsafe { Sid::copy(p) };
    unsafe { FreeSid(p) };
    Ok(s)
}

pub fn container_sid(name: &str) -> io::Result<Sid> {
    let w = wide(name);
    let mut p = null_mut();
    hresult(unsafe { DeriveAppContainerSidFromAppContainerName(w.as_ptr(), &mut p) })?;
    let s = unsafe { Sid::copy(p) };
    unsafe { FreeSid(p) };
    Ok(s)
}

pub fn delete_profile(name: &str) -> io::Result<()> {
    let w = wide(name);
    match hresult(unsafe { DeleteAppContainerProfile(w.as_ptr()) }) {
        Err(e) if [ERROR_NOT_FOUND, ERROR_FILE_NOT_FOUND].iter().any(|&c| e.raw_os_error() == Some(c as i32)) => Ok(()),
        r => r,
    }
}

pub fn capability_sid(name: &str) -> io::Result<Sid> {
    let w = wide(name);
    let (mut g, mut gn, mut c, mut cn) = (null_mut(), 0u32, null_mut(), 0u32);
    check(unsafe { DeriveCapabilitySidsFromName(w.as_ptr(), &mut g, &mut gn, &mut c, &mut cn) })?;
    let take = |arr: *mut PSID, n: u32| -> Vec<Sid> {
        if arr.is_null() {
            return Vec::new();
        }
        let _a = Local(arr.cast());
        (0..n as usize)
            .map(|i| {
                let p = unsafe { *arr.add(i) };
                let _s = Local(p);
                unsafe { Sid::copy(p) }
            })
            .collect()
    };
    take(g, gn);
    take(c, cn).into_iter().next().ok_or_else(|| io::Error::other("no capability SID"))
}

/// FNV-1a 64 of the lower-cased path: the per-folder capability name.
pub fn folder_capability(dir: &Path) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in dir.to_string_lossy().to_lowercase().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    format!("m0.folder.{h:016x}")
}

/// Adds (GRANT_ACCESS) or removes (REVOKE_ACCESS) an ACE. `tree`: inheritable and
/// propagated (SetNamedSecurityInfo walks the subtree). Otherwise this object only, no walk.
pub fn set_ace(path: &Path, sid: &Sid, mask: u32, mode: ACCESS_MODE, tree: bool) -> io::Result<()> {
    let p = wide(path);
    let (mut dacl, mut sd) = (null_mut(), null_mut());
    win32(unsafe {
        GetNamedSecurityInfoW(p.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), &mut dacl, null_mut(), &mut sd)
    })?;
    let sd = Local(sd);
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: mode,
        grfInheritance: if tree { SUB_CONTAINERS_AND_OBJECTS_INHERIT } else { NO_INHERITANCE },
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.ptr().cast(),
        },
    };
    let mut new = null_mut();
    win32(unsafe { SetEntriesInAclW(1, &ea, dacl, &mut new) })?;
    let _n = Local(new.cast());
    if tree {
        return win32(unsafe {
            SetNamedSecurityInfoW(p.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), new, null())
        });
    }
    // One object only: SetKernelObjectSecurity does not re-propagate the subtree.
    let h = unsafe {
        CreateFileW(p.as_ptr(), READ_CONTROL | WRITE_DAC, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, null_mut())
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let (mut ctl, mut rev) = (0u16, 0u32);
    let mut abs: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let psd = (&raw mut abs).cast::<c_void>();
    let keep = SE_DACL_PROTECTED | SE_DACL_AUTO_INHERITED;
    let ok = unsafe {
        GetSecurityDescriptorControl(sd.0, &mut ctl, &mut rev) != 0
            && InitializeSecurityDescriptor(psd, 1) != 0
            && SetSecurityDescriptorDacl(psd, 1, new, 0) != 0
            && SetSecurityDescriptorControl(psd, keep, ctl & keep) != 0
            && SetKernelObjectSecurity(h, DACL_SECURITY_INFORMATION, psd) != 0
    };
    let e = unsafe { GetLastError() };
    unsafe { CloseHandle(h) };
    if ok { Ok(()) } else { win32(e) }
}

pub struct Child {
    pub process: OwnedHandle,
    pub job: OwnedHandle,
}

impl Child {
    pub fn wait(&self) -> u32 {
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), INFINITE) };
        let mut code = 0u32;
        unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) };
        code
    }
}

fn owned(h: HANDLE) -> io::Result<OwnedHandle> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(h) })
    }
}

fn inheritable_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: null_mut(), bInheritHandle: 1 };
    let (mut r, mut w) = (null_mut(), null_mut());
    check(unsafe { CreatePipe(&mut r, &mut w, &sa, 0) })?;
    let (r, w) = (owned(r)?, owned(w)?);
    check(unsafe { SetHandleInformation(r.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) })?;
    Ok((r, w))
}

/// MSVC command-line quoting.
pub fn quote(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '\n', '\x0B', '"']) {
        return a.into();
    }
    let mut out = String::from('"');
    let mut bs = 0;
    for c in a.chars() {
        match c {
            '\\' => bs += 1,
            '"' => {
                out.push_str(&"\\".repeat(bs * 2 + 1));
                out.push('"');
                bs = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(bs));
                out.push(c);
                bs = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(bs * 2));
    out.push('"');
    out
}

/// Starts `exe argv` in the container with `caps`, suspended, in a kill-on-close Job, then
/// resumes it. stdout/stderr are forwarded to ours by two threads; stdin is NUL.
pub fn launch(container: &Sid, caps: &[Sid], exe: &Path, argv: &[String], env: &[(OsString, OsString)], cwd: &Path) -> io::Result<Child> {
    let exe_w = wide(exe);
    let mut cmdline = wide(argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "));
    let mut block: Vec<u16> = env
        .iter()
        .flat_map(|(k, v)| {
            let mut kv = k.clone();
            kv.push("=");
            kv.push(v);
            wide(kv)
        })
        .collect();
    block.push(0);
    let mut sa_caps: Vec<SID_AND_ATTRIBUTES> = caps.iter().map(|c| SID_AND_ATTRIBUTES { Sid: c.ptr(), Attributes: 4 /* SE_GROUP_ENABLED */ }).collect();
    let sc = SECURITY_CAPABILITIES {
        AppContainerSid: container.ptr(),
        Capabilities: if sa_caps.is_empty() { null_mut() } else { sa_caps.as_mut_ptr() },
        CapabilityCount: sa_caps.len() as u32,
        Reserved: 0,
    };
    let (out_r, out_w) = inheritable_pipe()?;
    let (err_r, err_w) = inheritable_pipe()?;
    let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: null_mut(), bInheritHandle: 1 };
    let nul = wide("NUL");
    let stdin = owned(unsafe { CreateFileW(nul.as_ptr(), FILE_GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, &sa, OPEN_EXISTING, 0, null_mut()) })?;
    let inherit = [stdin.as_raw_handle(), out_w.as_raw_handle(), err_w.as_raw_handle()];
    let mut size = 0usize;
    unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size) };
    let mut attrs = vec![0u8; size];
    let list = attrs.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
    check(unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut size) })?;
    check(unsafe { UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize, (&raw const sc).cast(), size_of::<SECURITY_CAPABILITIES>(), null_mut(), null()) })?;
    check(unsafe { UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, inherit.as_ptr().cast(), size_of_val(&inherit), null_mut(), null()) })?;
    let job = owned(unsafe { CreateJobObjectW(null(), null()) })?;
    let mut lim: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    check(unsafe { SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const lim).cast(), size_of_val(&lim) as u32) })?;
    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = stdin.as_raw_handle();
    si.StartupInfo.hStdOutput = out_w.as_raw_handle();
    si.StartupInfo.hStdError = err_w.as_raw_handle();
    si.lpAttributeList = list;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let cwd_w = wide(cwd);
    let r = check(unsafe {
        CreateProcessW(exe_w.as_ptr(), cmdline.as_mut_ptr(), null(), null(), 1, EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED, block.as_ptr().cast(), cwd_w.as_ptr(), &si.StartupInfo, &mut pi)
    });
    unsafe { DeleteProcThreadAttributeList(list) };
    r?;
    let (process, thread) = (owned(pi.hProcess)?, owned(pi.hThread)?);
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) } == 0 {
        let e = io::Error::last_os_error();
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        return Err(e);
    }
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    drop((out_w, err_w, stdin));
    let mut o = File::from(out_r);
    let mut e = File::from(err_r);
    std::thread::spawn(move || io::copy(&mut o, &mut io::stdout()));
    std::thread::spawn(move || io::copy(&mut e, &mut io::stderr()));
    Ok(Child { process, job })
}

/// SECURITY_ATTRIBUTES for the egress pipe: owner and `container` only, low label so the
/// low-integrity container may write. The descriptor is leaked (prototype; one per process).
pub fn pipe_security(container: &Sid) -> io::Result<*mut SECURITY_ATTRIBUTES> {
    let sddl = wide(format!("D:P(A;;GA;;;OW)(A;;GRGW;;;{})S:(ML;;NW;;;LW)", container.string()));
    let mut sd = null_mut();
    check(unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, null_mut()) })?;
    Ok(Box::into_raw(Box::new(SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folder_capability_is_stable_and_case_insensitive() {
        let a = folder_capability(Path::new(r"C:\X\ws"));
        assert_eq!(a, folder_capability(Path::new(r"c:\x\WS")));
        assert_ne!(a, folder_capability(Path::new(r"C:\X\ws2")));
        assert!(capability_sid(&a).unwrap().string().starts_with("S-1-15-3-1024-"));
    }
    #[test]
    fn quoting() {
        assert_eq!(quote(r#"a "b" c\"#), r#""a \"b\" c\\""#);
        assert_eq!(quote("x"), "x");
    }
}
