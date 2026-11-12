//! Windows cell launch (design §3.2, W10 measurements).
//!
//! Per session: an AppContainer profile `log10.cell.<session>` whose processes carry no
//! capability except `log10.toolchain` (granted read+execute on the toolchains once, by
//! `install`). The container SID gets Modify on the workspace and deny-write on the
//! protected paths; every ACE is listed in `<home>\cell\sessions\<session>.acl` before it
//! is applied, and `remove_session` removes exactly those. The payload starts suspended,
//! is put in a `KILL_ON_JOB_CLOSE` job and only then resumed, with an explicit environment
//! and only its three stdio handles inherited.
//!
//! Fail-closed: any failure before `ResumeThread` (profile, ACE, directory, job) means no
//! payload runs. Dropping the returned `Child` closes the job and ends every process in it.
//!
//! Egress contract (W9b): the host serves `pipe_name(session)`, created with `egress_pipe`
//! (DACL: owner and this container only, remote clients rejected). The cell finds the
//! name in `LOG10_PROXY_PIPE`. There is no other way out: the container has no network
//! capability and no loopback exemption.

#![allow(
    unsafe_code,
    reason = "CreateProcessW with an AppContainer attribute list, Job objects and named pipes have no safe wrapper; each block states its invariant"
)]

mod acl;
#[cfg(test)]
mod tests;

pub use acl::{InstallReport, Sid, TOOLCHAIN_CAPABILITY, capability_sid, install, uninstall};

use acl::{Entry, Local, Scope, wide};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::{self, File};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    ERROR_PIPE_CONNECTED, GetLastError, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, DENY_ACCESS, GRANT_ACCESS,
    SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, SYNCHRONIZE,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, CreatePipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, ResumeThread,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};

/// Environment variable naming the egress pipe inside the cell.
pub const PROXY_ENV: &str = "LOG10_PROXY_PIPE";
const MODIFY: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE;
/// Host variables that only describe the machine; copied when present.
const MACHINE_ENV: [&str; 13] = [
    "SystemRoot",
    "SystemDrive",
    "windir",
    "PATHEXT",
    "COMSPEC",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "OS",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "CommonProgramFiles",
];

/// What the host asks for. Same role as `plan::CellSpec`, Windows fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CellSpec {
    /// log10 home: every ACE log10 adds is listed under `<home>\cell`.
    pub home: PathBuf,
    /// `[A-Za-z0-9_-]{1,40}`; names the profile `log10.cell.<session>` and the egress pipe.
    pub session: String,
    /// Read-write for the container. Must not be a link, a drive root or the user profile.
    pub workspace: PathBuf,
    /// Auto-exec files relative to the workspace, deny-write besides `plan::ALWAYS_PROTECTED`.
    pub protect: Vec<PathBuf>,
    /// The cell's environment as resolved by the host (PATH, LIB, INCLUDE, RUSTUP_HOME…).
    /// Nothing else of the host's environment is passed except `MACHINE_ENV`.
    pub env: Vec<(OsString, OsString)>,
    /// Sets `LOG10_PROXY_PIPE` to `pipe_name(session)`.
    pub proxy: bool,
    /// `argv[0]` is absolute or found on `env`'s PATH (`.exe`/`.com`).
    pub argv: Vec<OsString>,
}

/// What `enter` set up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellReport {
    pub profile: String,
    pub container_sid: String,
    /// The toolchain capability was attached (`install` has run).
    pub toolchain: bool,
    /// Relative paths that carry the deny-write ACE.
    pub protected: Vec<PathBuf>,
    /// Protected names that did not exist: the host checks them after each exec
    /// (`protected_created`) and quarantines what the cell created.
    pub unprotected: Vec<PathBuf>,
}

/// A running cell. Dropping it closes the job, which kills every process in the cell.
#[derive(Debug)]
pub struct Child {
    process: OwnedHandle,
    job: OwnedHandle,
    pid: u32,
    pub stdout: Option<File>,
    pub stderr: Option<File>,
}

impl Child {
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Ends every process in the cell, grandchildren included.
    pub fn kill(&mut self) -> io::Result<()> {
        // SAFETY: the job handle is valid while `self` lives.
        match unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }

    /// Waits for the payload (not its descendants; drop the `Child` to end those).
    pub fn wait(&mut self) -> io::Result<i32> {
        self.wait_ms(INFINITE)
            .and_then(|c| c.ok_or_else(|| io::Error::other("wait timed out")))
    }

    pub fn try_wait(&mut self) -> io::Result<Option<i32>> {
        self.wait_ms(0)
    }

    fn wait_ms(&self, ms: u32) -> io::Result<Option<i32>> {
        // SAFETY: the process handle is valid while `self` lives.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), ms) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0u32;
                // SAFETY: valid process handle; `code` is an out-parameter.
                if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(Some(code as i32))
            }
            _ => Err(io::Error::last_os_error()),
        }
    }
}

pub fn profile_name(session: &str) -> String {
    format!("log10.cell.{session}")
}

pub fn pipe_name(session: &str) -> String {
    format!(r"\\.\pipe\log10-egress-{session}")
}

fn session_manifest(home: &Path, session: &str) -> PathBuf {
    home.join("cell")
        .join("sessions")
        .join(format!("{session}.acl"))
}

fn check_session(s: &str) -> io::Result<()> {
    let ok = (1..=40).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    match ok {
        true => Ok(()),
        false => Err(io::Error::other(format!("bad session id {s:?}"))),
    }
}

impl CellSpec {
    /// Rejects what would make the cell ambiguous or too broad. Lexical only.
    pub fn validate(&self) -> Result<(), String> {
        check_session(&self.session).map_err(|e| e.to_string())?;
        acl::checked(&self.workspace)?;
        acl::checked(&self.home)?;
        let rel = |p: &PathBuf| {
            p.components().next().is_some()
                && p.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
        };
        if let Some(p) = self.protect.iter().find(|p| !rel(p)) {
            return Err(format!("not a normal relative path: {}", p.display()));
        }
        let nul = |s: &OsStr| s.to_string_lossy().contains('\0');
        if let Some((k, _)) = self
            .env
            .iter()
            .find(|(k, v)| k.is_empty() || k.to_string_lossy().contains('=') || nul(k) || nul(v))
        {
            return Err(format!("bad environment entry {}", k.to_string_lossy()));
        }
        match self.argv.first() {
            None => Err("empty argv".into()),
            Some(_)
                if self
                    .argv
                    .iter()
                    .any(|a| a.to_str().is_none_or(|a| a.contains('\0'))) =>
            {
                Err("argv must be UTF-8 without NUL".into())
            }
            Some(_) => Ok(()),
        }
    }
}

/// The capability SID if `install` recorded any grant.
fn toolchain_capability(home: &Path) -> io::Result<Option<Sid>> {
    match acl::read_manifest(&acl::install_manifest(home))?.is_empty() {
        true => Ok(None),
        false => capability_sid(TOOLCHAIN_CAPABILITY).map(Some),
    }
}

/// Creates (or reuses) the session's container, grants and protects the workspace, and
/// starts `spec.argv` in it.
pub fn enter(spec: &CellSpec) -> io::Result<(Child, CellReport)> {
    spec.validate().map_err(io::Error::other)?;
    let ws = &spec.workspace;
    if !fs::symlink_metadata(ws)?.is_dir() {
        return Err(io::Error::other(
            "workspace is not a directory (or is a link)",
        ));
    }
    let profile = profile_name(&spec.session);
    let manifest = session_manifest(&spec.home, &spec.session);
    let cap = toolchain_capability(&spec.home)?;
    let sid = acl::create_profile(&profile)?;
    let sid_s = sid.string()?;
    let entry = |scope, path: PathBuf| Entry::new(scope, &sid_s, path);
    let ws_entry = entry(Scope::Tree, ws.clone());
    // Reused session: new files inherit the ACE, so skip the (slow) walk.
    if !acl::read_manifest(&manifest)?.contains(&ws_entry) {
        acl::grant(&manifest, &ws_entry, &sid, MODIFY, GRANT_ACCESS)?;
    }
    // git (realpath, GIT_CEILING_DIRECTORIES) and PowerShell stat every ancestor of the
    // working directory; under the user profile no ancestor admits AppContainers. Read
    // attributes on that one directory, no inheritance, no walk (W10b measurement).
    for dir in ws.ancestors().skip(1).filter(|d| d.parent().is_some()) {
        let e = entry(Scope::Here, dir.to_path_buf());
        acl::grant_if_allowed(
            &manifest,
            &e,
            &sid,
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            GRANT_ACCESS,
        )?;
    }
    let mut report = CellReport {
        profile: profile.clone(),
        container_sid: sid_s.clone(),
        toolchain: cap.is_some(),
        protected: Vec::new(),
        unprotected: Vec::new(),
    };
    let git = ws.join(".git");
    let mut names = spec.protect.clone();
    let always = crate::plan::ALWAYS_PROTECTED.map(PathBuf::from);
    if fs::symlink_metadata(&git).is_ok_and(|m| m.is_dir()) {
        fs::create_dir_all(git.join("hooks"))?;
        // `.git` itself must not be renamed away and replaced by a repository with hooks
        // (a deny of DELETE holds; measured W10b).
        acl::grant(
            &manifest,
            &entry(Scope::Here, git),
            &sid,
            DELETE,
            DENY_ACCESS,
        )?;
        names.extend(always);
    } else {
        report.unprotected.extend(always); // no repository yet, or a worktree `.git` file
    }
    for rel in names {
        let p = ws.join(&rel);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.is_symlink() => {
                return Err(io::Error::other(format!(
                    "protected path is a link: {}",
                    p.display()
                )));
            }
            Ok(_) => {
                acl::protect(&manifest, &p, &sid)?;
                report.protected.push(rel);
            }
            Err(_) => report.unprotected.push(rel),
        }
    }
    let env = cell_env(spec, &profile, |k| std::env::var_os(k))?;
    let child = launch(spec, &sid, cap.as_ref(), &env)?;
    Ok((child, report))
}

/// Paths of `unprotected` that exist now: the cell created them and the host must quarantine them.
pub fn protected_created(workspace: &Path, unprotected: &[PathBuf]) -> Vec<PathBuf> {
    unprotected
        .iter()
        .filter(|p| fs::symlink_metadata(workspace.join(p)).is_ok())
        .cloned()
        .collect()
}

/// Removes every ACE the session's manifest lists, then the profile. The in-workspace
/// `.log10\cell` directory (TEMP, CARGO_HOME) is workspace data and is left to the host.
pub fn remove_session(home: &Path, session: &str) -> io::Result<()> {
    check_session(session)?;
    acl::revoke_all(&session_manifest(home, session))?;
    acl::delete_profile(&profile_name(session))
}

/// The environment block: machine variables, the in-cell directories, `spec.env`, then the
/// variables the cell forces. Keys are case-insensitive, as Windows treats them.
fn cell_env(
    spec: &CellSpec,
    profile: &str,
    host: impl Fn(&str) -> Option<OsString>,
) -> io::Result<Vec<(OsString, OsString)>> {
    let cell = spec.workspace.join(".log10").join("cell");
    let home = cell.join("home");
    let local = home.join("AppData").join("Local");
    // GetTempPath inside an AppContainer resolves to %LOCALAPPDATA%\Packages\<name>\AC\Temp.
    let ac_temp = local.join("Packages").join(profile).join("AC").join("Temp");
    let roaming = home.join("AppData").join("Roaming");
    for d in [
        cell.join("tmp"),
        cell.join("cargo"),
        ac_temp,
        roaming.clone(),
    ] {
        fs::create_dir_all(d)?;
    }
    let mut env: BTreeMap<String, (OsString, OsString)> = BTreeMap::new();
    let mut put = |k: &OsStr, v: OsString| {
        env.insert(k.to_string_lossy().to_uppercase(), (k.to_owned(), v));
    };
    for k in MACHINE_ENV {
        if let Some(v) = host(k) {
            put(k.as_ref(), v);
        }
    }
    let root = host("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let sys = Path::new(&root).join("System32");
    let ps = sys.join(r"WindowsPowerShell\v1.0");
    let path = std::env::join_paths([sys.clone(), root.clone().into(), ps]).unwrap_or_default();
    put("PATH".as_ref(), path);
    for (k, v) in [
        ("TEMP", cell.join("tmp")),
        ("TMP", cell.join("tmp")),
        ("CARGO_HOME", cell.join("cargo")),
        ("USERPROFILE", home.clone()),
        ("HOME", home),
        ("APPDATA", roaming),
        ("LOCALAPPDATA", local),
    ] {
        put(k.as_ref(), v.into());
    }
    for (k, v) in &spec.env {
        put(k, v.clone());
    }
    let ceiling = spec.workspace.parent().unwrap_or(&spec.workspace);
    put("GIT_CEILING_DIRECTORIES".as_ref(), ceiling.into());
    put("GIT_CONFIG_NOSYSTEM".as_ref(), "1".into());
    match spec.proxy {
        true => put(PROXY_ENV.as_ref(), pipe_name(&spec.session).into()),
        false => drop(env.remove(PROXY_ENV)),
    }
    Ok(env.into_values().collect())
}

/// `argv[0]` if absolute, else the first `.exe`/`.com` match on the cell's PATH.
fn resolve(prog: &OsStr, env: &[(OsString, OsString)]) -> io::Result<PathBuf> {
    let p = Path::new(prog);
    if p.is_absolute() {
        return Ok(p.into());
    }
    let path = env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let has_ext = p.extension().is_some();
    std::env::split_paths(&path)
        .flat_map(|d| {
            let base = d.join(p);
            let exts = if has_ext {
                vec![""]
            } else {
                vec!["exe", "com"]
            };
            exts.into_iter().map(move |e| {
                if e.is_empty() {
                    base.clone()
                } else {
                    base.with_extension(e)
                }
            })
        })
        .find(|c| c.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} not on the cell PATH", p.display()),
            )
        })
}

/// MSVC command-line quoting (what `CommandLineToArgvW` and the CRT parse back).
fn quote(a: &str) -> String {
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

fn owned(h: HANDLE) -> io::Result<OwnedHandle> {
    match h.is_null() || h == INVALID_HANDLE_VALUE {
        true => Err(io::Error::last_os_error()),
        // SAFETY: `h` is a fresh handle that nothing else owns.
        false => Ok(unsafe { OwnedHandle::from_raw_handle(h) }),
    }
}

fn check(ok: i32) -> io::Result<()> {
    match ok {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Anonymous pipe: (our non-inheritable read end, the child's inheritable write end).
fn stdio_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let (mut r, mut w) = (null_mut(), null_mut());
    // SAFETY: out-pointers are valid; `sa` lives for the call.
    check(unsafe { CreatePipe(&mut r, &mut w, &sa, 0) })?;
    let (r, w) = (owned(r)?, owned(w)?);
    // SAFETY: `r` is our handle; the read end must not leak into the child.
    check(unsafe { SetHandleInformation(r.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) })?;
    Ok((r, w))
}

/// Deletes the attribute list on drop.
struct Attrs(Vec<u8>);

impl Drop for Attrs {
    fn drop(&mut self) {
        // SAFETY: the list was initialized by InitializeProcThreadAttributeList.
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST)
        };
    }
}

fn launch(
    spec: &CellSpec,
    sid: &Sid,
    cap: Option<&Sid>,
    env: &[(OsString, OsString)],
) -> io::Result<Child> {
    let argv0 = spec
        .argv
        .first()
        .ok_or_else(|| io::Error::other("empty argv"))?;
    let exe = wide(resolve(argv0, env)?);
    let line: Vec<String> = spec
        .argv
        .iter()
        .map(|a| quote(&a.to_string_lossy()))
        .collect();
    let mut cmdline = wide(line.join(" "));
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

    let mut caps: Vec<SID_AND_ATTRIBUTES> = cap
        .map(|c| SID_AND_ATTRIBUTES {
            Sid: c.ptr(),
            Attributes: 4, // SE_GROUP_ENABLED
        })
        .into_iter()
        .collect();
    let sc = SECURITY_CAPABILITIES {
        AppContainerSid: sid.ptr(),
        Capabilities: if caps.is_empty() {
            null_mut()
        } else {
            caps.as_mut_ptr()
        },
        CapabilityCount: caps.len() as u32,
        Reserved: 0,
    };
    let (out_r, out_w) = stdio_pipe()?;
    let (err_r, err_w) = stdio_pipe()?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let nul = wide("NUL");
    // SAFETY: opens the NUL device read-only with an inheritable handle.
    let stdin = owned(unsafe {
        CreateFileW(
            nul.as_ptr(),
            FILE_GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &sa,
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    })?;
    let inherit = [
        stdin.as_raw_handle(),
        out_w.as_raw_handle(),
        err_w.as_raw_handle(),
    ];

    let mut size = 0usize;
    // SAFETY: the size query with a null list is the documented first call; it returns FALSE.
    unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size) };
    let mut attrs = vec![0u8; size];
    let list = attrs.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
    // SAFETY: `attrs` has the `size` bytes just requested.
    check(unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut size) })?;
    let attrs = Attrs(attrs);
    let list = attrs.0.as_ptr().cast_mut() as LPPROC_THREAD_ATTRIBUTE_LIST;
    // SAFETY: `sc` (and the `caps` and `sid` it points to) outlive CreateProcessW below.
    check(unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
            (&raw const sc).cast::<c_void>(),
            size_of::<SECURITY_CAPABILITIES>(),
            null_mut(),
            null(),
        )
    })?;
    // SAFETY: `inherit` outlives CreateProcessW; only these three handles are inherited.
    check(unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            inherit.as_ptr().cast::<c_void>(),
            size_of_val(&inherit),
            null_mut(),
            null(),
        )
    })?;

    // SAFETY: anonymous job with default security.
    let job = owned(unsafe { CreateJobObjectW(null(), null()) })?;
    // SAFETY: an all-zero limit struct is valid; one flag is set below.
    let mut lim: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `lim` is the struct JobObjectExtendedLimitInformation expects, with its size.
    check(unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const lim).cast::<c_void>(),
            size_of_val(&lim) as u32,
        )
    })?;

    // SAFETY: all-zero is a valid STARTUPINFOEXW; the fields used are set below.
    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = stdin.as_raw_handle();
    si.StartupInfo.hStdOutput = out_w.as_raw_handle();
    si.StartupInfo.hStdError = err_w.as_raw_handle();
    si.lpAttributeList = list;
    // SAFETY: all-zero is a valid out-struct.
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let cwd = wide(&spec.workspace);
    // SAFETY: every pointer is a NUL-terminated buffer or a struct alive across the call;
    // `cmdline` is mutable as CreateProcessW requires.
    check(unsafe {
        CreateProcessW(
            exe.as_ptr(),
            cmdline.as_mut_ptr(),
            null(),
            null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            block.as_ptr().cast::<c_void>(),
            cwd.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    })?;
    let (process, thread) = (owned(pi.hProcess)?, owned(pi.hThread)?);
    // SAFETY: both handles are valid; the payload has not run a single instruction yet.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) } == 0 {
        let e = io::Error::last_os_error();
        // SAFETY: valid process handle; the suspended payload must never run outside the job.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        return Err(e);
    }
    // SAFETY: valid thread handle of the suspended payload.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error()); // `job` drops here and kills the payload
    }
    Ok(Child {
        process,
        job,
        pid: pi.dwProcessId,
        stdout: Some(File::from(out_r)),
        stderr: Some(File::from(err_r)),
    })
}

/// Creates an instance of the session's egress pipe. DACL: the owner (the host user) and
/// the session's container only; remote clients are rejected. The low mandatory label lets
/// the (low-integrity) container write; without it the implicit medium label blocks write-up. `first` adds
/// `FILE_FLAG_FIRST_PIPE_INSTANCE`, so a squatted name fails instead of being shared.
pub fn egress_pipe(session: &str, first: bool) -> io::Result<OwnedHandle> {
    check_session(session)?;
    let sid = acl::container_sid(&profile_name(session))?.string()?;
    let sddl = wide(format!("D:P(A;;GA;;;OW)(A;;GRGW;;;{sid})S:(ML;;NW;;;LW)"));
    let mut sd = null_mut();
    // SAFETY: `sddl` is NUL-terminated; `sd` receives a LocalAlloc'd descriptor freed by the guard.
    check(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        )
    })?;
    let _sd = Local(sd);
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let name = wide(pipe_name(session));
    let open = PIPE_ACCESS_DUPLEX
        | if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
    let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    // SAFETY: `name` is NUL-terminated and `sa` (with `sd`) is alive for the call.
    owned(unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open,
            mode,
            PIPE_UNLIMITED_INSTANCES,
            65536,
            65536,
            0,
            &sa,
        )
    })
}

/// Blocks until a client connects to this pipe instance.
pub fn accept(pipe: &OwnedHandle) -> io::Result<()> {
    // SAFETY: `pipe` is a valid server pipe handle opened for synchronous I/O.
    if unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) } != 0 {
        return Ok(());
    }
    // SAFETY: plain call right after the failing one.
    match unsafe { GetLastError() } {
        ERROR_PIPE_CONNECTED => Ok(()),
        e => Err(io::Error::from_raw_os_error(e as i32)),
    }
}
