//! Windows cell launch (design §3.4, C4).
//!
//! Trust is per folder and one-time ([`trust`]): the folder's capability SID (derived from
//! the path hash) gets Modify on the tree, attribute-read on the user-owned ancestors, a
//! Low integrity label when an ancestor's inherited Medium+ label would block writes, and
//! the secret-looking files are hidden. Everything is recorded under `<home>\cell\trust`
//! before it is applied; [`revoke`] (the `doctor` path) removes exactly what was recorded.
//!
//! Per session: an AppContainer profile `log10.cell.<session>` carrying the folder's
//! capability and `log10.toolchain` (granted read+execute on the toolchains once, by
//! [`install`]). `enter` does no ACL walk — it only re-counts the secret files — so a
//! second session starts in well under a second. The payload starts suspended, is put in
//! a `KILL_ON_JOB_CLOSE` job with the spec's memory and process limits, and only then
//! resumed, with an explicit environment and only its three stdio handles inherited.
//!
//! Fail-closed: any failure before `ResumeThread` (profile, trust, directory, job) means
//! no payload runs. Dropping the returned `Child` closes the job and ends every process in
//! it; [`Child::stop`] returns the [`crate::gitguard::Stopped`] proof after reaping.
//!
//! Egress contract: the host serves `pipe_name(session)` with [`egress_pipe`] (async,
//! DACL: owner and this container only, remote clients rejected). The executor's relay
//! (`crate::relay`, started by `exec::serve_stdio`) listens on loopback inside the cell
//! and forwards to the pipe named in `LOG10_PROXY_PIPE`. There is no other way out: the
//! container has no network capability and no loopback exemption.

#![allow(
    unsafe_code,
    reason = "CreateProcessW with an AppContainer attribute list and Job objects have no safe wrapper; each block states its invariant"
)]

mod acl;
#[cfg(test)]
mod tests;
mod toolchain;
mod trust;

pub use acl::{
    InstallReport, Sid, TOOLCHAIN_CAPABILITY, capability_sid, folder_capability, install,
    installed, uninstall,
};
pub use toolchain::{
    Access, MAX_COPY_BYTES, MAX_COPY_FILES, ToolDir, classify, survey, unavailable_commands,
};
pub use trust::{
    TrustReport, is_trusted, is_trusted_read, origin, revoke, set_origin, trust, trust_read,
    trusted_folders,
};

use acl::wide;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::{self, File};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use tokio::net::windows::named_pipe::NamedPipeServer;
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES,
    TOKEN_QUERY, TokenIsAppContainer,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess, INFINITE,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
    PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

/// True when the current process token is an AppContainer token.
pub(crate) fn in_appcontainer() -> bool {
    let mut token: HANDLE = null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo-handle; token is initialized on success.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut is_ac: u32 = 0;
    let mut len: u32 = 0;
    // SAFETY: token is a valid query handle and is_ac is a 4-byte u32 buffer.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenIsAppContainer,
            (&raw mut is_ac).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
            &mut len,
        )
    };
    // SAFETY: token was opened by OpenProcessToken above.
    unsafe {
        CloseHandle(token);
    }
    ok != 0 && is_ac != 0
}

/// The system (ANSI) code page: what programs write in when they are not told to use UTF-8.
pub fn ansi_code_page() -> u32 {
    // SAFETY: no arguments, no pointers.
    unsafe { windows_sys::Win32::Globalization::GetACP() }
}

/// `b` in the ANSI code page; `None` when it is not valid in it.
pub fn ansi_to_string(b: &[u8]) -> Option<String> {
    use windows_sys::Win32::Globalization::{CP_ACP, MB_ERR_INVALID_CHARS, MultiByteToWideChar};
    let len = i32::try_from(b.len()).ok()?;
    // SAFETY: the first call reads `len` bytes of `b` and writes nothing (no output buffer); the
    // second writes at most `n` u16 into `w`, which holds `n`.
    let n = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MB_ERR_INVALID_CHARS,
            b.as_ptr(),
            len,
            std::ptr::null_mut(),
            0,
        )
    };
    let mut w = vec![0u16; usize::try_from(n).ok().filter(|n| *n > 0)?];
    // SAFETY: as above.
    let n = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MB_ERR_INVALID_CHARS,
            b.as_ptr(),
            len,
            w.as_mut_ptr(),
            n,
        )
    };
    String::from_utf16(w.get(..usize::try_from(n).ok()?)?).ok()
}

/// Environment variable naming the egress pipe inside the cell.
pub const PROXY_ENV: &str = "LOG10_PROXY_PIPE";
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
    /// log10 home: the trust records live under `<home>\cell`.
    pub home: PathBuf,
    /// `[A-Za-z0-9_-]{1,40}`; names the profile `log10.cell.<session>` and the egress pipe.
    pub session: String,
    /// Read-write for the container. Must be trusted, not a link, a drive root or the user
    /// profile.
    pub workspace: PathBuf,
    /// The workspace is only read (granted by [`trust_read`]): nothing is created in it and the
    /// cell's TEMP and profile folders stay the AppContainer's own.
    pub read_only: bool,
    /// The cell's environment as resolved by the host (PATH, LIB, INCLUDE, RUSTUP_HOME…).
    /// Nothing else of the host's environment is passed except `MACHINE_ENV`.
    pub env: Vec<(OsString, OsString)>,
    /// Sets `LOG10_PROXY_PIPE` to `pipe_name(session)`.
    pub proxy: bool,
    /// Total commit charge of the cell's processes (Job memory limit); `None` is unlimited.
    pub memory_bytes: Option<u64>,
    /// Processes alive in the cell at once (Job active-process limit); `None` is unlimited.
    pub max_processes: Option<u32>,
    /// `argv[0]` is absolute or found on `env`'s PATH (`.exe`/`.com`).
    pub argv: Vec<OsString>,
}

/// What `enter` set up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellReport {
    pub profile: String,
    pub container_sid: String,
    /// The folder capability the container carries (one per trusted folder).
    pub capability: String,
    /// The toolchain capability was attached (`install` has run).
    pub toolchain: bool,
    /// Secret-looking files hidden from the cell, relative to the workspace.
    pub hidden: Vec<PathBuf>,
    /// How the cell reaches each folder of its PATH (copies already made or refreshed).
    pub toolchains: Vec<ToolDir>,
}

/// A running cell. Dropping it closes the job, which kills every process in the cell.
#[derive(Debug)]
pub struct Child {
    process: OwnedHandle,
    job: OwnedHandle,
    pid: u32,
    /// The executor's request stream (JSONL); the host writes, the cell reads.
    pub stdin: Option<File>,
    pub stdout: Option<File>,
    pub stderr: Option<File>,
}

impl Child {
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Ends every process in the cell (grandchildren included) and reaps the payload, then
    /// returns the proof [`crate::gitguard::GitGuard::restore`] requires.
    pub fn stop(&mut self) -> io::Result<crate::gitguard::Stopped> {
        // SAFETY: the job handle is valid while `self` lives.
        if unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        self.wait()?;
        Ok(crate::gitguard::Stopped::confirm())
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
        if self.memory_bytes == Some(0) || self.max_processes == Some(0) {
            return Err("limits must be positive".into());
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

/// Creates (or reuses) the session's container and starts `spec.argv` in it. The workspace
/// must be trusted; no ACL walk happens here — `trust` did it once. Only the secret-looking
/// files are re-counted and any new ones hidden (design §3.4).
pub fn enter(spec: &CellSpec) -> io::Result<(Child, CellReport)> {
    spec.validate().map_err(io::Error::other)?;
    let ws = &spec.workspace;
    if !fs::symlink_metadata(ws)?.is_dir() {
        return Err(io::Error::other(
            "workspace is not a directory (or is a link)",
        ));
    }
    let trusted = match spec.read_only {
        true => is_trusted_read(&spec.home, ws)?,
        false => is_trusted(&spec.home, ws)?,
    };
    if !trusted {
        return Err(io::Error::other(format!(
            "workspace is not trusted: {} (trust it first)",
            ws.display()
        )));
    }
    // PATH folders closed to the cell but copyable are replaced by their copies (S9).
    let mut spec = spec.clone();
    let mut toolchains = Vec::new();
    if let Some((_, path)) = spec
        .env
        .iter_mut()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
    {
        (*path, toolchains) = toolchain::prepare(&spec.home, path)?;
    }
    let spec = &spec;
    let cap = capability_sid(&folder_capability(ws))?;
    let profile = profile_name(&spec.session);
    let sid = acl::create_profile(&profile)?;
    let toolchain = toolchain_capability(&spec.home)?;
    let hidden = trust::hide_secrets(&acl::trust_manifest(&spec.home, ws), ws, &cap)?;
    let report = CellReport {
        profile: profile.clone(),
        container_sid: sid.string()?,
        capability: cap.string()?,
        toolchain: toolchain.is_some(),
        hidden,
        toolchains,
    };
    let env = cell_env(spec, &profile, |k| std::env::var_os(k))?;
    let mut caps = vec![cap];
    caps.extend(toolchain);
    let child = launch(spec, &sid, &caps, &env)?;
    Ok((child, report))
}

/// Deletes the session's AppContainer profile. Trust is per folder: [`revoke`] undoes the
/// ACLs. The in-workspace `.log10\cell` directory (TEMP, CARGO_HOME) is workspace data and
/// is left to the host.
pub fn delete_session_profile(session: &str) -> io::Result<()> {
    check_session(session)?;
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
    // A read-only workspace gets nothing created in it, and no in-workspace folders below.
    let dirs = [
        cell.join("tmp"),
        cell.join("cargo"),
        ac_temp,
        roaming.clone(),
    ];
    for d in dirs.iter().filter(|_| !spec.read_only) {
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
    let in_workspace = [
        ("TEMP", cell.join("tmp")),
        ("TMP", cell.join("tmp")),
        ("CARGO_HOME", cell.join("cargo")),
        ("USERPROFILE", home.clone()),
        ("HOME", home),
        ("APPDATA", roaming),
        ("LOCALAPPDATA", local),
    ];
    // Read-only: the profile folders are the user's (an AppContainer process is not created
    // without them; the cell cannot open them), and TEMP is the container's own folder, which
    // `CreateAppContainerProfile` made and only this container may write.
    let own = |k: &str| host(k).map(PathBuf::from).unwrap_or_default();
    let ac = own("LOCALAPPDATA")
        .join("Packages")
        .join(profile)
        .join("AC")
        .join("Temp");
    let read_only = [
        ("TEMP", ac.clone()),
        ("TMP", ac),
        ("USERPROFILE", own("USERPROFILE")),
        ("APPDATA", own("APPDATA")),
        ("LOCALAPPDATA", own("LOCALAPPDATA")),
    ];
    let vars: Vec<(&str, PathBuf)> = match spec.read_only {
        true => read_only.into(),
        false => in_workspace.into(),
    };
    for (k, v) in vars {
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

/// Anonymous pipe, both ends inheritable; the caller clears the flag on its own end.
fn stdio_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let (mut r, mut w) = (null_mut(), null_mut());
    // SAFETY: out-pointers are valid; `sa` lives for the call.
    check(unsafe { CreatePipe(&mut r, &mut w, &sa, 0) })?;
    Ok((owned(r)?, owned(w)?))
}

/// The host's end of a stdio pipe must not leak into the child.
fn no_inherit(h: &OwnedHandle) -> io::Result<()> {
    // SAFETY: `h` is our live handle.
    check(unsafe { SetHandleInformation(h.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) })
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
    capabilities: &[Sid],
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

    let mut caps: Vec<SID_AND_ATTRIBUTES> = capabilities
        .iter()
        .map(|c| SID_AND_ATTRIBUTES {
            Sid: c.ptr(),
            Attributes: 4, // SE_GROUP_ENABLED
        })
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
    // The executor reads requests from a stdin pipe (NUL would end its input at once).
    let (in_r, in_w) = stdio_pipe()?;
    let (out_r, out_w) = stdio_pipe()?;
    let (err_r, err_w) = stdio_pipe()?;
    no_inherit(&in_w)?;
    no_inherit(&out_r)?;
    no_inherit(&err_r)?;
    let inherit = [
        in_r.as_raw_handle(),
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
    // SAFETY: an all-zero limit struct is valid; the flags are set below.
    let mut lim: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if let Some(n) = spec.max_processes {
        lim.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        lim.BasicLimitInformation.ActiveProcessLimit = n;
    }
    if let Some(b) = spec.memory_bytes {
        lim.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
        lim.JobMemoryLimit = usize::try_from(b).unwrap_or(usize::MAX);
    }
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
    si.StartupInfo.hStdInput = in_r.as_raw_handle();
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
        stdin: Some(File::from(in_w)),
        stdout: Some(File::from(out_r)),
        stderr: Some(File::from(err_r)),
    })
}

/// Creates an instance of the session's egress pipe, async (a synchronous handle deadlocks
/// a two-way copy). DACL: the owner (the host user) and the session's container only;
/// remote clients are rejected. The low mandatory label lets the (low-integrity) container
/// write; without it the implicit medium label blocks write-up. `first` adds
/// `FILE_FLAG_FIRST_PIPE_INSTANCE`, so a squatted name fails instead of being shared.
/// Serve it with `connect().await`, then replace it with a fresh `first: false` instance.
pub fn egress_pipe(session: &str, first: bool) -> io::Result<NamedPipeServer> {
    check_session(session)?;
    let sid = acl::container_sid(&profile_name(session))?.string()?;
    let sddl = format!("D:P(A;;GA;;;OW)(A;;GRGW;;;{sid})S:(ML;;NW;;;LW)");
    crate::ipc::pipe_server(&pipe_name(session), &sddl, first)
}
