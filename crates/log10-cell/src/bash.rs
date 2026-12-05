//! `bash`: run a command, capture stdout and stderr separately, spool long output.

use crate::CUT;
use crate::files::write_atomic;
use crate::{Output, Res, Tools, opt_s, opt_u};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

/// What the model sees of a long output: keep head context and full error/summary tail,
/// spooling anything larger to `.log10/out/` so noisy commands do not bloat every later turn.
const HEAD: usize = 6 * 1024;
const TAIL: usize = 10 * 1024;
/// Longest output returned whole.
const INLINE_MAX: usize = HEAD + TAIL;
/// Bytes of a stream kept in memory (its head; the last `TAIL` are kept too). Past this the
/// whole stream goes to a file in the spool dir as it arrives, so a call holds at most
/// 2 x (KEEP + TAIL) bytes of output whatever the command prints (the 10 MB RSS contract).
const KEEP: usize = 64 * 1024;
/// Cap of one spooled stream (a runaway command must not fill the disk).
pub(crate) const SPOOL_CAP: u64 = 64 << 20;
const DEFAULT_TIMEOUT_S: u64 = 120;
/// Upper bound for `timeout_s`; a larger request is clamped.
const MAX_TIMEOUT_S: u64 = 1800;
/// Variables a child process inherits; nothing that carries credentials.
pub const ENV_ALLOW: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "USER",
    "USERNAME",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "SHELL",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "PATHEXT",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "ProgramFiles",
    "ProgramData",
    "LOCALAPPDATA",
    "APPDATA",
];

/// Variables a cell needs beyond [`ENV_ALLOW`] to build code: Rust and MSVC toolchain locations.
/// Proxy variables are deliberately absent (their values may carry credentials); the launcher
/// sets them to the egress relay explicitly. A launcher reads these and hands the values to
/// [`Tools::with_env`]; they are not inherited implicitly.
pub const ENV_TOOLCHAIN: &[&str] = &["CARGO_HOME", "RUSTUP_HOME", "LIB", "LIBPATH", "INCLUDE"];

/// The program and leading arguments that run a command string.
#[derive(Debug, Clone)]
pub struct Shell {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<String>,
}

impl Shell {
    /// Windows: Git Bash if installed, else PowerShell. Unix: `/bin/bash`, else `/bin/sh`.
    pub fn detect() -> Self {
        let sh = |p: PathBuf| Self {
            program: p,
            args: vec!["-c".into()],
        };
        if cfg!(windows) {
            let git = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
                .iter()
                .filter_map(|v| std::env::var_os(v).map(PathBuf::from))
                .chain(std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("Programs")))
                .map(|d| d.join("Git").join("bin").join("bash.exe"))
                .find(|p| p.is_file());
            return git.map_or_else(Self::powershell, sh);
        }
        let bash = PathBuf::from("/bin/bash");
        sh(if bash.is_file() {
            bash
        } else {
            PathBuf::from("/bin/sh")
        })
    }

    /// The bash (or POSIX sh) at `path`, run as `path -c COMMAND`. Choose it explicitly where
    /// [`Shell::detect`]'s pick cannot run (Git Bash does not start inside an AppContainer).
    pub fn bash(path: impl Into<PathBuf>) -> Self {
        Self {
            program: path.into(),
            args: vec!["-c".into()],
        }
    }

    /// Windows PowerShell (`powershell.exe` on the PATH), without profile or prompts.
    pub fn powershell() -> Self {
        Self {
            program: "powershell.exe".into(),
            args: ["-NoProfile", "-NonInteractive", "-Command"]
                .map(String::from)
                .to_vec(),
        }
    }

    /// Windows `cmd.exe /C`. Inside an AppContainer whose workspace is under `C:\Users`,
    /// PowerShell 5.1 cannot initialize its FileSystem drives (it validates every drive
    /// root, and `C:\` admits no container ACE without admin), so every location-dependent
    /// command fails; cmd has no such init. The long-term in-cell shell is brush (C5).
    pub fn cmd() -> Self {
        Self {
            program: "cmd.exe".into(),
            args: vec!["/C".into()],
        }
    }

    /// The shell a cell runs (design §3.4): the shipped brush when it sits in [`shipped_tools`],
    /// else `cmd` inside a Windows AppContainer (`confined == true`, since Git Bash and PowerShell
    /// 5.1 cannot run in an AppContainer), and [`Shell::detect`] when unconfined or off Windows.
    pub fn for_cell(confined: bool) -> Self {
        match shipped_tools() {
            Some(d) => Self::bash(d.join(format!("brush{}", std::env::consts::EXE_SUFFIX))),
            None if confined && cfg!(windows) => Self::cmd(),
            None => Self::detect(),
        }
    }

    /// The shell the running executor uses: [`Shell::for_cell`] from the current process token.
    pub fn for_executor() -> Self {
        Self::for_cell(in_appcontainer())
    }

    /// "bash", "cmd", "powershell" or "sh", from the program's file stem (brush is bash).
    pub fn name(&self) -> &'static str {
        match self.program.file_stem().and_then(|s| s.to_str()) {
            Some("bash" | "brush") => "bash",
            Some("sh") => "sh",
            Some("cmd") => "cmd",
            _ => "powershell",
        }
    }

    /// What the model must know about this shell beyond its name, for `<env>`.
    pub fn note(&self) -> Option<&'static str> {
        let brush = self.program.file_stem().is_some_and(|s| s == "brush");
        match (brush, cfg!(windows)) {
            (true, true) => {
                Some("bash-compatible, Windows paths, no /tmp; temp files go in scratch")
            }
            (false, true) if self.name() == "cmd" => Some("cmd.exe syntax"),
            _ => None,
        }
    }
}

/// The folder next to the running executable that ships the cell's shell: brush and uutils
/// (coreutils, grep, sed, findutils), coreutils also under each command's own name because
/// brush does not dispatch on argv[0]. `None` when brush is not there.
pub fn shipped_tools() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.join(TOOLS_DIR);
    dir.join(format!("brush{}", std::env::consts::EXE_SUFFIX))
        .is_file()
        .then_some(dir)
}

/// Whether the shipped `tool` command (a link to `log10`, see [`crate::nested`]) is there.
pub fn tool_command() -> bool {
    shipped_tools().is_some_and(|d| {
        d.join(format!("tool{}", std::env::consts::EXE_SUFFIX))
            .is_file()
    })
}

/// Name of the folder next to `log10` that holds the shipped shell and commands.
pub const TOOLS_DIR: &str = "tools";

fn in_appcontainer() -> bool {
    #[cfg(windows)]
    {
        crate::windows::in_appcontainer()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// One captured pipe: its first `KEEP` bytes, its last `TAIL` bytes, its length, and once it
/// passed `KEEP`, the file holding all of it.
#[derive(Default)]
struct Cap {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: usize,
    file: Option<PathBuf>,
    /// Why the stream could not be spooled whole.
    lost: Option<String>,
    /// The spool file stopped at the cap; the rest was drained and dropped.
    capped: bool,
}

/// Creates `dir/name` for writing; refuses a linked spool dir, like `write_atomic`.
async fn spool_file(dir: &Path, name: &str) -> Result<(PathBuf, tokio::fs::File), String> {
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    if tokio::fs::symlink_metadata(dir)
        .await
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(format!("{} is a link or junction", dir.display()));
    }
    let path = dir.join(name);
    let f = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, f))
}

/// Collects a pipe into a shared `Cap` so partial output survives a kill. Past `KEEP` bytes the
/// stream is written to `dir/name` (`dir` is `Err` when the spool dir is not usable).
fn capture(
    r: Option<impl AsyncRead + Unpin + Send + 'static>,
    dir: Result<PathBuf, String>,
    name: String,
    limit: u64,
) -> (Arc<Mutex<Cap>>, tokio::task::JoinHandle<()>) {
    let cap = Arc::new(Mutex::new(Cap::default()));
    let c = cap.clone();
    let h = tokio::spawn(async move {
        let Some(mut r) = r else { return };
        let mut file: Option<tokio::fs::File> = None;
        let mut written = 0u64;
        let mut chunk = vec![0u8; 8192];
        while let Ok(n) = r.read(&mut chunk).await {
            let Some(bytes) = chunk.get(..n).filter(|b| !b.is_empty()) else {
                break;
            };
            // What has to reach the file now: the chunk, or the head plus it on overflow.
            let pending: Option<std::borrow::Cow<'_, [u8]>> = {
                let mut g = c.lock().unwrap_or_else(PoisonError::into_inner);
                let was = g.total;
                g.total += n;
                let room = KEEP.saturating_sub(g.head.len());
                g.head.extend(bytes.iter().take(room));
                g.tail.extend(bytes);
                let over = g.tail.len().saturating_sub(TAIL);
                g.tail.drain(..over);
                match (&file, g.lost.is_some()) {
                    (_, true) => None,
                    (Some(_), false) => Some(std::borrow::Cow::Borrowed(bytes)),
                    (None, false) if g.total > KEEP => {
                        let mut all = g.head.clone();
                        all.extend(bytes.iter().skip(KEEP.saturating_sub(was)));
                        Some(std::borrow::Cow::Owned(all))
                    }
                    (None, false) => None,
                }
            };
            let Some(pending) = pending else { continue };
            let room = usize::try_from(limit.saturating_sub(written)).unwrap_or(usize::MAX);
            let slice = if pending.len() > room {
                c.lock().unwrap_or_else(PoisonError::into_inner).capped = true;
                pending.get(..room).unwrap_or_default()
            } else {
                &pending
            };
            if slice.is_empty() {
                continue;
            }
            written += slice.len() as u64;
            let opened = match file.take() {
                Some(f) => Ok(f),
                None => match &dir {
                    Ok(d) => spool_file(d, &name).await.map(|(path, f)| {
                        c.lock().unwrap_or_else(PoisonError::into_inner).file = Some(path);
                        f
                    }),
                    Err(e) => Err(e.clone()),
                },
            };
            let wrote = match opened {
                Ok(mut f) => match f.write_all(slice).await {
                    Ok(()) => Ok(f),
                    Err(e) => Err(e.to_string()),
                },
                Err(e) => Err(e),
            };
            match wrote {
                Ok(f) => file = Some(f),
                Err(e) => c.lock().unwrap_or_else(PoisonError::into_inner).lost = Some(e),
            }
        }
        if let Some(mut f) = file {
            f.flush().await.ok();
        }
    });
    (cap, h)
}

/// The text of `b` cut at the last whole character.
fn head_text(b: &[u8]) -> String {
    let end = match std::str::from_utf8(b) {
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        _ => b.len(),
    };
    decode(b.get(..end).unwrap_or_default())
}

/// Output as text: UTF-8 as it is. On Windows, bytes that are not UTF-8 are what a program wrote
/// in the system code page (cp932 on a Japanese system: Python without UTF-8 mode, `cmd`), so
/// they are decoded from it instead of becoming replacement characters. Binary output (it has
/// NULs) stays lossy.
pub(crate) fn decode(b: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(b) {
        return s.to_owned();
    }
    if b.contains(&0) {
        return String::from_utf8_lossy(b).into_owned();
    }
    // One program may write UTF-8 and the next the code page, so line by line.
    b.split_inclusive(|c| *c == b'\n')
        .map(|line| match std::str::from_utf8(line) {
            Ok(s) => s.to_owned(),
            #[cfg(windows)]
            Err(_) => crate::windows::ansi_to_string(line)
                .unwrap_or_else(|| String::from_utf8_lossy(line).into_owned()),
            #[cfg(not(windows))]
            Err(_) => String::from_utf8_lossy(line).into_owned(),
        })
        .collect()
}

/// The text of `b` from its first whole character.
fn tail_text(b: &[u8]) -> String {
    let skip = b.iter().take(3).take_while(|x| **x & 0xC0 == 0x80).count();
    decode(b.get(skip..).unwrap_or_default())
}

async fn cancelled(rx: &mut watch::Receiver<bool>) {
    if rx.wait_for(|v| *v).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Kill `pid` and everything it started: `taskkill /T` on Windows, the process group elsewhere.
async fn kill_tree(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    let mut k = if cfg!(windows) {
        let mut c = Command::new("taskkill");
        c.args(["/PID", &pid.to_string(), "/T", "/F"]);
        c
    } else {
        let mut c = Command::new("kill");
        c.args(["-KILL", "--", &format!("-{pid}")]);
        c
    };
    k.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    k.creation_flags(no_window_flag());
    k.status().await.ok();
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// Inside a Windows AppContainer there is no window station, so `CREATE_NO_WINDOW` causes
/// `user32.dll` `DllMain` (`0xC0000142` `STATUS_DLL_INIT_FAILED`) on binaries that link it (e.g. `brush`).
#[cfg(windows)]
fn no_window_flag() -> u32 {
    if in_appcontainer() {
        0
    } else {
        CREATE_NO_WINDOW
    }
}

fn timeout_secs(a: &Value) -> u64 {
    opt_u(a, "timeout_s").map_or(DEFAULT_TIMEOUT_S, |n| {
        u64::try_from(n).unwrap_or(u64::MAX).clamp(1, MAX_TIMEOUT_S)
    })
}

/// Every process the `Tools` (and its clones) started. A command may leave a background
/// process running after its call returns, but not after the session: dropping the last
/// clone kills them all (Windows: a `KILL_ON_JOB_CLOSE` job; Unix: the recorded process groups).
#[derive(Debug)]
pub(crate) struct Procs {
    /// Background jobs (see `jobs.rs`).
    jobs: Mutex<Vec<jobs::Entry>>,
    next_job: AtomicU64,
    /// Foreground commands running now: `tool` calls are served only while one runs.
    pub(crate) foreground: std::sync::atomic::AtomicUsize,
    /// Counts background jobs whose output ended (the job exited); the executor tells the host.
    pub(crate) exits: Arc<tokio::sync::watch::Sender<u64>>,
    #[cfg(windows)]
    job: Option<crate::job::Job>,
    /// shortcut: a process that leaves its group (`setsid`) escapes; the Linux cell's PID namespace still ends it.
    #[cfg(unix)]
    groups: Mutex<Vec<u32>>,
    /// Memory cap of each call (Windows: and of all of them together), bytes.
    memory: Option<u64>,
}

impl Procs {
    pub(crate) fn new(memory: Option<u64>) -> Self {
        Self {
            jobs: Mutex::new(Vec::new()),
            next_job: AtomicU64::new(1),
            foreground: std::sync::atomic::AtomicUsize::new(0),
            exits: Arc::new(tokio::sync::watch::Sender::new(0)),
            #[cfg(windows)]
            // Watched too: a call under its own cap can still pass the session's total.
            job: crate::job::Job::new(true, memory)
                .and_then(|j| if memory.is_some() { j.watched() } else { Some(j) }),
            #[cfg(unix)]
            groups: Mutex::new(Vec::new()),
            memory,
        }
    }

    /// Puts a child created suspended in the session job and in a fresh per-call job
    /// (nested, so a timeout kills only this call's tree; watched, so reaching the memory cap
    /// is reported), then resumes it.
    #[cfg(windows)]
    fn adopt(&self, child: &tokio::process::Child) -> Result<crate::job::Job, String> {
        let call = crate::job::Job::new(false, self.memory).and_then(|j| {
            if self.memory.is_some() {
                j.watched()
            } else {
                Some(j)
            }
        });
        match (&self.job, call, child.raw_handle(), child.id()) {
            (Some(session), Some(call), Some(h), Some(pid))
                if session.assign(h) && call.assign(h) && crate::job::resume(pid) =>
            {
                Ok(call)
            }
            _ => Err(format!(
                "cannot put the command in a job object ({}); not running it",
                std::io::Error::last_os_error()
            )),
        }
    }
}

#[cfg(unix)]
impl Drop for Procs {
    fn drop(&mut self) {
        // Job groups whose leader is still unreaped, plus the foreground groups that outlived their
        // call and still have a member. A group whose leader was reaped is forgotten: its number
        // could belong to someone else by now (the Linux cell's PID namespace ends any survivors).
        let mut groups: Vec<u32> = self
            .jobs
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .iter_mut()
            .filter_map(jobs::Entry::live_pgid)
            .collect();
        let left = self
            .groups
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        groups.extend(left.iter().copied().filter(|g| group_alive_sync(*g)));
        if groups.is_empty() {
            return;
        }
        std::process::Command::new("kill")
            .args(["-KILL", "--"])
            .args(groups.iter().map(|g| format!("-{g}")))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok();
    }
}

#[cfg(unix)]
fn group_alive_sync(pgid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", "--", &format!("-{pgid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Whether process group `pgid` still has a member.
#[cfg(unix)]
async fn group_alive(pgid: u32) -> bool {
    Command::new("kill")
        .args(["-0", "--", &format!("-{pgid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}
static SPOOL_SEQ: AtomicU64 = AtomicU64::new(0);

fn take(cap: &Mutex<Cap>) -> Cap {
    std::mem::take(&mut *cap.lock().unwrap_or_else(PoisonError::into_inner))
}

enum End {
    Done(Option<i32>),
    Timeout,
    Cancel,
}

/// What ends a call's process tree besides `kill_tree`: on Windows its per-call Job object.
#[derive(Debug)]
struct Guard {
    #[cfg(windows)]
    job: crate::job::Job,
    /// The session job's memory notifications before this call started.
    #[cfg(windows)]
    session_mark: u64,
    /// The call's memory cap, bytes.
    memory: Option<u64>,
    /// The file a long command runs from; deleted with the call (or job).
    _script: Option<Script>,
}

/// Longest command passed on the command line; longer ones run from a [`Script`].
const MAX_INLINE_COMMAND: usize = 30_000;

/// A command written to a file in the spool dir, removed on drop.
#[derive(Debug)]
struct Script(PathBuf);

impl Script {
    fn new(t: &Tools, cmd: &str) -> Result<Self, String> {
        use std::io::Write;
        t.real_inside(&t.spool_dir)?;
        std::fs::create_dir_all(&t.spool_dir).map_err(|e| e.to_string())?;
        let p = t.spool_dir.join(format!(
            "cmd-{}-{}.sh",
            std::process::id(),
            SPOOL_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)
            .map_err(|e| format!("{}: {e}", p.display()))?;
        let s = Self(p);
        f.write_all(cmd.as_bytes()).map_err(|e| e.to_string())?;
        Ok(s)
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

/// What a failed command prints when an allocation failed (lowercase): GNU tools, libc, Rust,
/// C++, Python, Go, Node, Java.
#[cfg(unix)]
const OOM_MARKS: [&str; 7] = [
    "memory exhausted",
    "cannot allocate memory",
    "out of memory",
    "memory allocation of",
    "bad_alloc",
    "memoryerror",
    "outofmemory",
];

impl Guard {
    fn kill(&self) {
        #[cfg(windows)]
        self.job.kill();
    }

    /// A line telling the model the call reached the memory cap, so it changes the approach
    /// instead of retrying. Windows: exact (the Job's notification). Unix: a guess from a
    /// failure whose output reports an allocation failure, and labelled as one. `failed`: `None`
    /// while the command runs, `Some(false)` after exit 0, `Some(true)` after any other end.
    /// "killed" is said only of a command that did not end with exit 0.
    fn memory_note(&self, procs: &Procs, failed: Option<bool>, output: &[u8]) -> Option<String> {
        let mib = self.memory? >> 20;
        let advice = "use less memory (a smaller input, a streaming tool, a simpler regex) \
                      instead of retrying the same command";
        #[cfg(windows)]
        let _ = output;
        #[cfg(windows)]
        let total = procs
            .job
            .as_ref()
            .is_some_and(|s| s.memory_hits() > self.session_mark);
        #[cfg(windows)]
        let mib = if total && !self.job.memory_hit() {
            format!("{mib} MiB of all this session's commands together")
        } else {
            format!("{mib} MiB")
        };
        #[cfg(windows)]
        return (total || self.job.memory_hit()).then(|| match failed {
            Some(true) => format!(
                "error: killed: memory limit {mib} reached (an allocation past it failed); {advice}"
            ),
            Some(false) => format!(
                "note: an allocation hit the memory limit {mib} (the command handled it and exited 0); its output may be incomplete"
            ),
            None => format!(
                "note: an allocation hit the memory limit {mib} (the command is still running); its output may be incomplete"
            ),
        });
        #[cfg(unix)]
        {
            let _ = procs;
            let text = String::from_utf8_lossy(output).to_lowercase();
            (failed == Some(true) && OOM_MARKS.iter().any(|m| text.contains(m))).then(|| {
                format!(
                    "error: probably killed by the memory limit ({mib} MiB per process; the output reports a failed allocation); {advice}"
                )
            })
        }
    }
}

/// Lowers `RLIMIT_DATA` (soft and hard, so the command cannot raise it back) of the child about
/// to exec. Not `RLIMIT_AS`: JVM, Go and V8 reserve far more address space than they use.
/// shortcut: per process, not per command tree (N processes may use N x the cap); move to a
/// delegated cgroup v2 `memory.max` per call once the cell gets a writable cgroup.
#[cfg(unix)]
#[allow(
    unsafe_code,
    reason = "pre_exec runs between fork and exec; setrlimit is async-signal-safe"
)]
fn limit_data(c: &mut Command, bytes: u64) {
    let mut now = libc::rlimit {
        rlim_cur: libc::RLIM_INFINITY,
        rlim_max: libc::RLIM_INFINITY,
    };
    // SAFETY: `now` is a valid out-struct. An existing lower hard limit is kept (raising it is EPERM).
    unsafe { libc::getrlimit(libc::RLIMIT_DATA, &mut now) };
    let cap = libc::rlim_t::try_from(bytes)
        .unwrap_or(libc::RLIM_INFINITY)
        .min(now.rlim_max);
    let lim = libc::rlimit {
        rlim_cur: cap,
        rlim_max: cap,
    };
    // SAFETY: the closure only calls setrlimit, which is async-signal-safe, on a local struct.
    unsafe {
        c.pre_exec(move || match libc::setrlimit(libc::RLIMIT_DATA, &lim) {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        });
    }
}

mod jobs;

/// What a call starts: a command line for the shell, or a program and its arguments as given
/// (no shell reads them: a command-line agent of a plan, design §3.9).
#[derive(Clone, Copy)]
pub(crate) enum Run<'a> {
    Shell(&'a str),
    Argv(&'a [String]),
}

impl Tools {
    /// Starts `run` in the root with the allow-listed environment, stdout and stderr piped, and
    /// `stdin` written to it (else no input).
    fn start(
        &self,
        run: Run<'_>,
        stdin: Option<String>,
    ) -> Result<(tokio::process::Child, Guard), String> {
        let mut script = None;
        let mut c = match run {
            // Past the OS limit of one command line (Windows 32767 UTF-16 units, Linux 128 KiB
            // per argument) a bash runs the command from a file instead.
            Run::Shell(cmd) if cmd.len() > MAX_INLINE_COMMAND => {
                if !matches!(self.shell.name(), "bash" | "sh") {
                    return Err(format!(
                        "the command is {} bytes, past the {} command-line limit; write it to a file and run that",
                        cmd.len(),
                        self.shell.name()
                    ));
                }
                let s = Script::new(self, cmd)?;
                let mut c = Command::new(&self.shell.program);
                c.arg(self.rel(&s.0));
                script = Some(s);
                c
            }
            Run::Shell(cmd) => {
                let mut c = Command::new(&self.shell.program);
                c.args(&self.shell.args).arg(cmd);
                c
            }
            Run::Argv(argv) => {
                let (program, args) = argv.split_first().ok_or("error: argv is empty")?;
                let mut c = Command::new(program);
                c.args(args);
                c
            }
        };
        c.current_dir(&self.root).env_clear();
        c.envs(
            ENV_ALLOW
                .iter()
                .filter_map(|k| std::env::var_os(k).map(|v| (*k, v))),
        );
        // Python reads and writes files in the system code page by default (cp932 on a Japanese
        // Windows), while everything a model writes is UTF-8; the launcher's `env` may override.
        c.env("PYTHONUTF8", "1");
        c.envs(self.env.iter().map(|(k, v)| (k, v)));
        c.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
        #[cfg(unix)]
        c.process_group(0);
        #[cfg(unix)]
        if let Some(b) = self.procs.memory {
            limit_data(&mut c, b);
        }
        // Suspended until it is in the jobs, so nothing it starts can escape them.
        #[cfg(windows)]
        c.creation_flags(no_window_flag() | CREATE_SUSPENDED);
        let program = match run {
            Run::Shell(_) => self.shell.program.display().to_string(),
            Run::Argv(a) => a.first().cloned().unwrap_or_default(),
        };
        let mut child = c.spawn().map_err(|e| {
            if self.root.is_dir() {
                format!("cannot start {program}: {e}")
            } else {
                format!(
                    "the workspace folder {} does not exist (deleted or moved); nothing can run in it",
                    self.root.display()
                )
            }
        })?;
        if let (Some(text), Some(mut w)) = (stdin, child.stdin.take()) {
            tokio::spawn(async move {
                w.write_all(text.as_bytes()).await.ok();
            });
        }
        #[cfg(windows)]
        let session_mark = self
            .procs
            .job
            .as_ref()
            .map_or(0, crate::job::Job::memory_hits);
        #[cfg(windows)]
        let guard = match self.procs.adopt(&child) {
            Ok(job) => Guard {
                job,
                memory: self.procs.memory,
                session_mark,
                _script: script,
            },
            Err(e) => {
                child.start_kill().ok();
                return Err(e);
            }
        };
        #[cfg(not(windows))]
        let guard = Guard {
            memory: self.procs.memory,
            _script: script,
        };
        Ok((child, guard))
    }

    /// True while a foreground command runs (background jobs do not count).
    pub(crate) fn in_foreground(&self) -> bool {
        self.procs.foreground.load(Ordering::Relaxed) > 0
    }

    /// `job` reads or stops a background job, `background` starts one, no `command` lists them.
    pub(crate) async fn bash(&self, a: &Value, cancel: watch::Receiver<bool>) -> Res {
        if let Some(id) = opt_s(a, "job") {
            let stop = a.get("stop").and_then(Value::as_bool).unwrap_or(false);
            let wait_s = u64::try_from(opt_u(a, "wait_s").unwrap_or(0))
                .unwrap_or(u64::MAX)
                .min(MAX_TIMEOUT_S);
            return self.job(id, stop, wait_s, cancel).await;
        }
        if let Some(argv) = a.get("argv").and_then(Value::as_array) {
            let argv: Vec<String> = argv
                .iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<_>>()
                .ok_or("error: argv holds only strings")?;
            let stdin = opt_s(a, "stdin").map(str::to_owned);
            return self
                .foreground(Run::Argv(&argv), stdin, timeout_secs(a), cancel)
                .await;
        }
        let Some(cmd) = opt_s(a, "command") else {
            return Ok(Output::text(self.job_list()));
        };
        if a.get("background").and_then(Value::as_bool) == Some(true) {
            return self.background(cmd).await;
        }
        self.foreground(Run::Shell(cmd), None, timeout_secs(a), cancel)
            .await
    }

    async fn foreground(
        &self,
        run: Run<'_>,
        stdin: Option<String>,
        secs: u64,
        mut cancel: watch::Receiver<bool>,
    ) -> Res {
        let _running = crate::nested::Running::enter(&self.procs.foreground);
        let (mut child, guard) = self.start(run, stdin)?;
        let pid = child.id();
        let stem = format!(
            "bash-{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis()),
            SPOOL_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let dir = self
            .real_inside(&self.spool_dir)
            .map(|()| self.spool_dir.clone());
        let (out, out_task) = capture(
            child.stdout.take(),
            dir.clone(),
            format!("{stem}.txt"),
            self.spool_cap,
        );
        let (err, err_task) = capture(
            child.stderr.take(),
            dir,
            format!("{stem}.stderr.tmp"),
            self.spool_cap,
        );

        let end = tokio::select! {
            r = child.wait() => End::Done(r.map_err(|e| format!("wait failed: {e}"))?.code()),
            () = sleep(Duration::from_secs(secs)) => End::Timeout,
            () = cancelled(&mut cancel) => End::Cancel,
        };
        if matches!(end, End::Done(_)) {
            // Background processes outlive the call; remember the group to end it with the session.
            #[cfg(unix)]
            if let Some(g) = pid
                && group_alive(g).await
            {
                self.procs
                    .groups
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(g);
            }
        } else {
            guard.kill();
            kill_tree(pid).await;
            child.start_kill().ok();
            child.wait().await.ok();
        }
        // A background grandchild may hold the pipes open; do not wait for it.
        for mut t in [out_task, err_task] {
            timeout(Duration::from_secs(1), &mut t).await.ok();
            t.abort();
        }
        let (out, err) = (take(&out), take(&err));
        let (header, exit) = match end {
            End::Done(Some(code)) => (format!("[exit {code}]"), Some(code)),
            End::Done(None) => ("[killed by signal]".to_owned(), None),
            End::Timeout => (
                format!("error: timed out after {secs}s; process tree killed"),
                None,
            ),
            End::Cancel => ("error: cancelled; process tree killed".to_owned(), None),
        };
        let errs: Vec<u8> = err.head.iter().chain(&err.tail).copied().collect();
        let header = match guard.memory_note(&self.procs, Some(exit != Some(0)), &errs) {
            Some(note) => format!("{header}\n{note}"),
            None => header,
        };
        let sep: &[u8] = match (err.total, out.tail.back()) {
            (0, _) => b"",
            (_, None | Some(b'\n')) => b"stderr:\n",
            _ => b"\nstderr:\n",
        };
        let model = if out.total <= KEEP && err.total <= KEEP {
            let mut body = out.head;
            body.extend_from_slice(sep);
            body.extend(err.head);
            let body = decode(&body);
            self.shape("bash", header, body).await
        } else {
            // Too long to hold: the model gets head and tail, the spool file has it all.
            let len = out.total + sep.len() + err.total;
            let head: Vec<u8> = (out.head.iter().chain(sep).chain(&err.head))
                .take(HEAD)
                .copied()
                .collect();
            let mut tail: Vec<u8> = (err.tail.iter().rev().chain(sep.iter().rev()))
                .chain(out.tail.iter().rev())
                .take(TAIL)
                .copied()
                .collect();
            tail.reverse();
            let capped = out.capped || err.capped;
            let saved = self.join_spool(&stem, out, sep, err).await;
            let mut note = self.note(saved);
            if capped {
                note = format!("{note}; {}", self.cap_note());
            }
            let omitted = len.saturating_sub(head.len() + tail.len());
            let (head, tail) = (head_text(&head), tail_text(&tail));
            format!("{header}\n{head}\n[... {omitted}{CUT}{note}]\n{tail}")
        };
        Ok(Output {
            model,
            display: None,
            exit,
            attachments: Vec::new(),
        })
    }

    /// Short output is returned as is; long output as head + tail with the full text in the spool dir.
    /// `prefix` names the spool file (`bash`, `mcp`).
    pub async fn shape(&self, prefix: &str, header: String, body: String) -> String {
        if body.len() <= INLINE_MAX {
            return match (header.is_empty(), body.is_empty()) {
                (_, true) => header,
                (true, false) => body,
                _ => format!("{header}\n{body}"),
            };
        }
        let header = if header.is_empty() {
            header
        } else {
            header + "\n"
        };
        let name = format!(
            "{prefix}-{}-{}.txt",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis()),
            SPOOL_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let path = self.spool_dir.join(name);
        let saved = self.spool(&path, &body).await;
        let head = body
            .get(..body.floor_char_boundary(HEAD))
            .unwrap_or_default();
        let tail = body
            .get(body.ceil_char_boundary(body.len() - TAIL)..)
            .unwrap_or_default();
        let omitted = body.len() - head.len() - tail.len();
        let note = self.note(saved.map(|()| path));
        format!("{header}{head}\n[... {omitted}{CUT}{note}]\n{tail}")
    }

    pub(crate) fn cap_note(&self) -> String {
        format!("[output truncated at {} MiB]", self.spool_cap >> 20)
    }

    /// Where the full output is and how to search it, or why it is not there.
    fn note(&self, saved: Result<PathBuf, String>) -> String {
        match saved {
            Ok(path) => {
                let p = self.rel(&path);
                let how = match self.shell.name() {
                    "powershell" => {
                        format!("bash `Select-String PATTERN {p}` or `Get-Content {p} -Tail 200`")
                    }
                    "cmd" => format!("bash `findstr PATTERN {p}`"),
                    _ => format!("bash `grep -n PATTERN {p}` or `tail -n 200 {p}`"),
                };
                format!("full output: {p}; search it with {how}, or read with offset/limit")
            }
            Err(e) => format!("full output could not be saved: {e}"),
        }
    }

    /// Makes `<stem>.txt` hold stdout, `sep` and stderr, from the streams' files or heads.
    async fn join_spool(
        &self,
        stem: &str,
        out: Cap,
        sep: &[u8],
        err: Cap,
    ) -> Result<PathBuf, String> {
        let capped = out.capped || err.capped;
        if let Some(e) = out.lost.or(err.lost) {
            return Err(e);
        }
        self.real_inside(&self.spool_dir)?;
        let e = |e: std::io::Error| e.to_string();
        let (path, mut f) = match out.file {
            Some(p) => {
                let f = tokio::fs::OpenOptions::new()
                    .append(true)
                    .open(&p)
                    .await
                    .map_err(e)?;
                (p, f)
            }
            None => {
                let (p, mut f) = spool_file(&self.spool_dir, &format!("{stem}.txt")).await?;
                f.write_all(&out.head).await.map_err(e)?;
                (p, f)
            }
        };
        f.write_all(sep).await.map_err(e)?;
        match err.file {
            Some(p) => {
                let mut src = tokio::fs::File::open(&p).await.map_err(e)?;
                tokio::io::copy(&mut src, &mut f).await.map_err(e)?;
                drop(src);
                tokio::fs::remove_file(&p).await.ok();
            }
            None => f.write_all(&err.head).await.map_err(e)?,
        }
        if capped {
            let note = format!("\n{}\n", self.cap_note());
            f.write_all(note.as_bytes()).await.map_err(e)?;
        }
        f.flush().await.map_err(e)?;
        Ok(path)
    }

    /// The spool dir and every directory above it must be real directories inside the root.
    async fn spool(&self, path: &std::path::Path, body: &str) -> Result<(), String> {
        self.real_inside(&self.spool_dir)?;
        tokio::fs::create_dir_all(&self.spool_dir)
            .await
            .map_err(|e| e.to_string())?;
        write_atomic(path, body.as_bytes()).await
    }
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use crate::{Shell, Tools};
    use serde_json::json;
    use std::time::{Duration, Instant};
    use tokio::sync::watch;

    fn ps(t: &Tools) -> bool {
        t.shell.args.first().is_some_and(|a| a == "-NoProfile")
    }

    #[tokio::test]
    async fn bash_separates_stdout_stderr_and_reports_exit() {
        let (_d, t) = tools();
        let cmd = if ps(&t) {
            "[Console]::Out.Write('out'); [Console]::Error.Write('err'); exit 3"
        } else {
            "echo out; echo err >&2; exit 3"
        };
        let o = call(&t, "bash", json!({"command": cmd})).await;
        assert_eq!(o.exit, Some(3));
        assert!(o.model.starts_with("[exit 3]\nout"), "{}", o.model);
        assert!(o.model.contains("stderr:\nerr"), "{}", o.model);
        let o = call(
            &t,
            "bash",
            json!({"command": if ps(&t) { "'fine'" } else { "echo fine" }}),
        )
        .await;
        assert_eq!((o.exit, o.model.trim_end()), (Some(0), "[exit 0]\nfine"));
    }

    #[tokio::test]
    async fn argv_starts_the_program_as_given_and_feeds_stdin() {
        let (_d, t) = tools();
        let script = if ps(&t) {
            "[Console]::Out.Write([Console]::In.ReadToEnd())"
        } else {
            "cat"
        };
        let mut argv = vec![t.shell.program.display().to_string()];
        argv.extend(t.shell.args.iter().cloned());
        argv.push(script.to_owned());
        let o = call(
            &t,
            "bash",
            json!({"argv": argv, "stdin": "a $HOME `x` & b"}),
        )
        .await;
        assert_eq!(o.exit, Some(0), "{}", o.model);
        assert!(o.model.contains("a $HOME `x` & b"), "{}", o.model);
        let o = call(&t, "bash", json!({"argv": []})).await;
        assert!(o.model.contains("argv is empty"), "{}", o.model);
    }

    #[test]
    fn shell_name_is_static_label() {
        assert!(["bash", "powershell", "sh"].contains(&Shell::detect().name()));
        let s = |p: &str| Shell {
            program: p.into(),
            args: vec![],
        };
        assert_eq!(s("C:/Git/bin/bash.exe").name(), "bash");
        assert_eq!(s("/bin/sh").name(), "sh");
        assert_eq!(s("powershell.exe").name(), "powershell");
    }

    #[tokio::test]
    async fn bash_runs_in_root_and_hides_credentials() {
        let (d, t) = tools();
        std::fs::write(d.path().join("marker.txt"), "x").expect("w");
        // CARGO_PKG_NAME is set by cargo for this test process and is not on the allowlist.
        let cmd = if ps(&t) {
            "(Test-Path marker.txt).ToString() + '[' + $env:CARGO_PKG_NAME + ']'"
        } else {
            "test -f marker.txt && echo yes[$CARGO_PKG_NAME]"
        };
        let o = call(&t, "bash", json!({"command": cmd})).await.model;
        assert!(
            o.contains("[]") && (o.contains("yes") || o.contains("True")),
            "{o}"
        );
    }

    #[tokio::test]
    async fn bash_long_output_is_spooled_and_readable() {
        let (_d, t) = tools();
        let cmd = if ps(&t) {
            "1..6000 | ForEach-Object { 'abcdefghi' }"
        } else {
            "yes abcdefghi | head -n 6000"
        };
        let o = call(&t, "bash", json!({"command": cmd})).await.model;
        let marker = o.find("[... ").expect("omission marker");
        assert!(o.len() < super::INLINE_MAX + 1500, "{}", o.len());
        let tail = o.get(marker..).unwrap_or_default();
        let path = tail
            .split("full output: ")
            .nth(1)
            .and_then(|r| r.split([';', ']']).next())
            .expect("path")
            .to_owned();
        assert!(path.starts_with(".log10/out/bash-"), "{path}");
        // Finding 7: the note says how to search the file instead of paging through it.
        let hint = if ps(&t) { "-Tail 200" } else { "tail -n 200" };
        assert!(
            tail.contains(hint) && tail.contains("offset/limit"),
            "{tail}"
        );
        let full = call(&t, "read", json!({"path": path})).await.model;
        assert!(
            full.contains("abcdefghi") && full.contains("of 6000"),
            "{}",
            full.len()
        );
        let g = call(&t, "grep", json!({"pattern": "abcdefghi", "path": path}))
            .await
            .model;
        assert!(g.contains("abcdefghi"));
    }

    /// Output within `INLINE_MAX` arrives whole without spooling.
    #[tokio::test]
    async fn bash_output_within_inline_limit_arrives_in_one_result() {
        let (_d, t) = tools();
        let cmd = if ps(&t) {
            "1..1200 | ForEach-Object { 'abcdefghi' }"
        } else {
            "yes abcdefghi | head -n 1200"
        };
        let o = call(&t, "bash", json!({"command": cmd})).await.model;
        assert!(!o.contains(crate::CUT), "{}", o.len());
        assert_eq!(o.matches("abcdefghi").count(), 1200);
    }

    /// Q4: `.log10/tmp` exists for read, write and bash, and git does not see it.
    #[tokio::test]
    async fn scratch_dir_is_usable_and_invisible_to_git() {
        let (d, t) = tools();
        let w = call(
            &t,
            "write",
            json!({"path": ".log10/tmp/x", "content": "hi"}),
        )
        .await;
        assert_eq!(w.model, "wrote .log10/tmp/x (2 bytes)");
        let r = call(&t, "read", json!({"path": ".log10/tmp/x"}))
            .await
            .model;
        assert_eq!(r, "hi");
        let cmd = if ps(&t) {
            "Set-Content .log10/tmp/y z; Get-Content .log10/tmp/y"
        } else {
            "echo z > .log10/tmp/y && cat .log10/tmp/y"
        };
        let o = call(&t, "bash", json!({"command": cmd})).await.model;
        assert!(o.contains("[exit 0]") && o.contains('z'), "{o}");
        std::fs::create_dir_all(d.path().join(".log10/out")).expect("d");
        std::fs::write(d.path().join(".log10/out/o"), "spooled").expect("w");
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(d.path())
                .output()
        };
        let Ok(init) = git(&["init", "-q"]) else {
            println!("SKIPPED: no git");
            return;
        };
        assert!(init.status.success());
        let st = git(&["status", "--porcelain"]).expect("git status");
        let st = String::from_utf8_lossy(&st.stdout);
        assert!(st.trim().is_empty(), "git sees: {st}");
    }

    /// L3: output past the in-memory share streams to the spool file, all of it, in order.
    #[tokio::test]
    async fn bash_huge_output_goes_whole_to_the_spool_file() {
        let (d, t) = tools();
        let n = 40_000_000;
        let cmd = if ps(&t) {
            // shortcut: PowerShell is too slow for 40 MB; 3 MB still passes the in-memory share.
            "$s = 'a' * 1000; 1..3000 | ForEach-Object { [Console]::Out.Write($s) }; [Console]::Error.Write('E')"
                .to_owned()
        } else {
            format!("head -c {n} /dev/zero | tr '\\0' a; printf E >&2")
        };
        let n = if ps(&t) { 3_000_000 } else { n };
        let o = call(&t, "bash", json!({"command": cmd, "timeout_s": 600})).await;
        assert_eq!(
            o.exit,
            Some(0),
            "{}",
            o.model.get(..300).unwrap_or_default()
        );
        assert!(o.model.len() < 49_500, "{}", o.model.len());
        assert!(o.model.ends_with("stderr:\nE"), "{}", o.model);
        let path = o
            .model
            .split("full output: ")
            .nth(1)
            .and_then(|r| r.split([';', ']']).next())
            .expect("path");
        let full = std::fs::read(d.path().join(path)).expect("spool");
        assert_eq!(full.len(), n + "\nstderr:\nE".len());
        assert!(full.iter().take(n).all(|b| *b == b'a'));
        assert!(full.ends_with(b"a\nstderr:\nE"));
        // Only the whole file is left in the spool dir.
        let left = std::fs::read_dir(d.path().join(".log10/out")).expect("dir");
        assert_eq!(left.count(), 1);
    }

    /// Finding 4: a link at the spool dir must not carry spooled output out of the workspace.
    #[tokio::test]
    async fn spool_dir_link_is_refused() {
        let (d, t) = tools();
        let out = temp();
        std::fs::create_dir_all(d.path().join(".log10")).expect("d");
        dir_link(out.path(), &d.path().join(".log10").join("out"));
        let o = t
            .shape("bash", "[exit 0]".into(), "A".repeat(super::INLINE_MAX + 1))
            .await;
        assert!(o.contains("full output could not be saved"), "{o}");
        assert_eq!(std::fs::read_dir(out.path()).expect("rd").count(), 0);
    }

    /// Waits for `ok` up to `limit`, checking every 50 ms: the tests wait for an event the
    /// command signals, never for a fixed time a loaded machine may not meet.
    async fn until(limit: Duration, mut ok: impl FnMut() -> bool) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < limit {
            if ok() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        ok()
    }

    /// Finding 5: a background process may outlive its call, but not the `Tools`.
    #[tokio::test]
    async fn background_process_survives_the_call_but_not_the_session() {
        let (d, t) = tools();
        let cmd = if ps(&t) {
            "Start-Process -WindowStyle Hidden powershell -ArgumentList '-NoProfile','-Command',\
             'while($true){[DateTime]::Now.Ticks | Set-Content tick.txt; Start-Sleep -Milliseconds 100}'"
        } else {
            "(while :; do date +%s%N > tick.txt; sleep 0.1; done) >/dev/null 2>&1 &"
        };
        let o = call(&t, "bash", json!({"command": cmd})).await;
        assert_eq!(o.exit, Some(0), "{}", o.model);
        let tick = d.path().join("tick.txt");
        let read = || std::fs::read_to_string(&tick).unwrap_or_default();
        // Alive after the call: two different ticks, however slowly a loaded machine forks.
        let mut first = String::new();
        let ticked = until(Duration::from_secs(60), || {
            let now = read();
            if first.is_empty() {
                first = now;
                return false;
            }
            !now.is_empty() && now != first
        })
        .await;
        assert!(ticked, "the background process did not run after the call");
        drop(t);
        // Dead after the Tools: the tick stops (a write already in flight may land once).
        let mut last = read();
        let mut same = 0;
        let stopped = until(Duration::from_secs(60), || {
            let now = read();
            same = if now == last { same + 1 } else { 0 };
            last = now;
            same >= 20
        })
        .await;
        assert!(stopped, "the background process outlived the Tools");
    }

    #[test]
    fn timeout_is_clamped() {
        let t = |v: serde_json::Value| super::timeout_secs(&v);
        assert_eq!(t(json!({})), 120);
        assert_eq!(t(json!({"timeout_s": 0})), 1);
        assert_eq!(t(json!({"timeout_s": 600})), 600);
        assert_eq!(t(json!({"timeout_s": 999_999_999u64})), 1800);
    }

    /// Only what holds whatever the load: the timer fires, and the tree dies long before its
    /// 30 s sleeps would end. (Output written before a kill is checked by the cancel test, which
    /// fires only after the command says it wrote; a 1 s timer can beat a cold shell's `echo`.)
    #[tokio::test]
    async fn bash_timeout_kills_the_tree() {
        let (_d, t) = tools();
        let cmd = if ps(&t) {
            "Start-Sleep 30"
        } else {
            "sleep 30 & sleep 30"
        };
        let t0 = Instant::now();
        let o = call(&t, "bash", json!({"command": cmd, "timeout_s": 1})).await;
        assert!(t0.elapsed() < Duration::from_secs(25), "{:?}", t0.elapsed());
        assert!(
            o.model.starts_with("error: timed out after 1s") && o.exit.is_none(),
            "{}",
            o.model
        );
    }

    #[tokio::test]
    async fn bash_cancel_stops_the_command_and_keeps_its_output() {
        let (d, t) = tools();
        let (tx, rx) = watch::channel(false);
        let cmd = if ps(&t) {
            "[Console]::Out.Write('before'); [Console]::Out.Flush(); Set-Content ready.txt 1; Start-Sleep 30"
        } else {
            "echo before; : > ready.txt; sleep 30 & sleep 30"
        };
        let run = t.run("bash", json!({"command": cmd}), rx);
        let ready = d.path().join("ready.txt");
        let stop = async {
            // `before` reached the pipe before `ready.txt` existed.
            until(Duration::from_secs(60), || ready.exists()).await;
            tx.send(true).ok();
        };
        let t0 = Instant::now();
        let (o, ()) = tokio::join!(run, stop);
        assert!(t0.elapsed() < Duration::from_secs(25), "{:?}", t0.elapsed());
        assert!(o.model.starts_with("error: cancelled"), "{}", o.model);
        assert!(
            o.model.contains("before") && o.exit.is_none(),
            "{}",
            o.model
        );
    }

    /// A background job returns at once, can be read while it runs, listed and stopped.
    #[tokio::test]
    async fn background_job_can_be_read_listed_and_stopped() {
        let (d, t) = tools();
        let cmd = if ps(&t) {
            "'hello'; [Console]::Error.Write('oops'); Start-Sleep 60"
        } else {
            "echo hello; echo oops >&2; sleep 60"
        };
        let t0 = Instant::now();
        let o = call(&t, "bash", json!({"command": cmd, "background": true})).await;
        assert!(o.model.starts_with("started job j1;"), "{}", o.model);
        assert!(t0.elapsed() < Duration::from_secs(30));
        let seen = |s: &str| s.contains("hello") && s.contains("oops");
        let mut last = String::new();
        let mut ok = false;
        for _ in 0..1200 {
            last = call(&t, "bash", json!({"job": "j1"})).await.model;
            if seen(&last) {
                ok = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(ok && last.starts_with("[job j1 running;"), "{last}");
        let list = call(&t, "bash", json!({})).await.model;
        assert!(list.starts_with("j1 [running] "), "{list}");
        let o = call(&t, "bash", json!({"job": "j1", "stop": true}))
            .await
            .model;
        assert!(o.starts_with("[job j1 stopped;") && seen(&o), "{o}");
        let list = call(&t, "bash", json!({})).await.model;
        assert!(list.starts_with("j1 [stopped] "), "{list}");
        // The output is a spool file in the workspace.
        let n = std::fs::read_dir(d.path().join(".log10/out"))
            .expect("dir")
            .count();
        assert_eq!(n, 1);
        let o = call(&t, "bash", json!({"job": "nope"})).await.model;
        assert!(o.starts_with("error: no job `nope`"), "{o}");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn stopping_finished_job_ends_its_surviving_child() {
        let d = temp();
        let t = Tools::new(d.path(), ".log10/out", Shell::powershell());
        let child = d.path().join("child.ps1");
        let ready = d.path().join("ready.txt");
        let survived = d.path().join("survived.txt");
        std::fs::write(
            &child,
            format!(
                "Set-Content '{}' ready; Start-Sleep -Seconds 5; Set-Content '{}' yes",
                ready.display(),
                survived.display()
            ),
        )
        .unwrap();
        call(
            &t,
            "bash",
            json!({"command": format!("Start-Process powershell.exe -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','{}'", child.display()), "background": true}),
        )
        .await;
        assert!(
            until(Duration::from_secs(15), || ready.exists()).await,
            "child did not start"
        );
        let mut state = String::new();
        for _ in 0..200 {
            state = call(&t, "bash", json!({"job": "j1"})).await.model;
            if state.contains("exit 0") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(state.contains("exit 0"), "{state}");
        call(&t, "bash", json!({"job": "j1", "stop": true})).await;
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert!(!survived.exists());
    }

    #[tokio::test]
    async fn finished_background_job_reports_its_exit_code() {
        let (_d, t) = tools();
        let cmd = if ps(&t) {
            "'done'; exit 7"
        } else {
            "echo done; exit 7"
        };
        call(&t, "bash", json!({"command": cmd, "background": true})).await;
        let mut last = String::new();
        for _ in 0..1200 {
            last = call(&t, "bash", json!({"job": "j1"})).await.model;
            if last.contains("exit 7") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            last.starts_with("[job j1 exit 7;") && last.contains("done"),
            "{last}"
        );
    }

    #[tokio::test]
    async fn background_job_wait_s_waits_for_completion() {
        let (_d, t) = tools();
        let cmd = if ps(&t) {
            "Start-Sleep -Milliseconds 150; 'waited'; exit 3"
        } else {
            "sleep 0.15; echo waited; exit 3"
        };
        call(&t, "bash", json!({"command": cmd, "background": true})).await;
        let out = call(&t, "bash", json!({"job": "j1", "wait_s": 10}))
            .await
            .model;
        assert!(
            out.starts_with("[job j1 exit 3;") && out.contains("waited"),
            "{out}"
        );
    }

    /// A runaway command stops filling the spool file at the cap but is still drained to the end.
    #[tokio::test]
    async fn spool_files_stop_at_the_cap_for_foreground_and_background() {
        let (d, mut t) = tools();
        t.spool_cap = 1 << 20;
        let cmd = if ps(&t) {
            "$s = 'a' * 1000; 1..3000 | ForEach-Object { [Console]::Out.Write($s) }; 'end'"
        } else {
            "head -c 3000000 /dev/zero | tr '\\0' a; echo end"
        };
        let o = call(&t, "bash", json!({"command": cmd, "timeout_s": 600})).await;
        assert_eq!(
            o.exit,
            Some(0),
            "{}",
            o.model.get(..300).unwrap_or_default()
        );
        assert!(
            o.model.contains("[output truncated at 1 MiB]"),
            "{}",
            o.model
        );
        let big = |dir: &std::path::Path| {
            std::fs::read_dir(dir)
                .expect("dir")
                .map(|e| e.expect("e").metadata().expect("m").len())
                .max()
                .unwrap_or(0)
        };
        let out = d.path().join(".log10/out");
        let n = big(&out);
        assert!(((1 << 20)..(1 << 20) + 100).contains(&n), "{n}");
        // Background: the job finishes (the pipe was drained) and says so.
        call(&t, "bash", json!({"command": cmd, "background": true})).await;
        let mut last = String::new();
        for _ in 0..1200 {
            last = call(&t, "bash", json!({"job": "j1"})).await.model;
            if last.starts_with("[job j1 exit 0") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(last.starts_with("[job j1 exit 0;"), "{last}");
        assert!(last.contains("[output truncated at 1 MiB]"), "{last}");
        let sizes: Vec<u64> = std::fs::read_dir(&out)
            .expect("dir")
            .map(|e| e.expect("e").metadata().expect("m").len())
            .collect();
        assert!(sizes.contains(&(1 << 20)), "{sizes:?}");
    }

    /// Builder-supplied variables reach children (and jobs); other host variables still do not.
    #[tokio::test]
    async fn extra_env_reaches_children_but_host_env_does_not_leak() {
        let (_d, t) = tools();
        let t = t.with_env([("LOG10_EXTRA".to_owned(), "granted".to_owned())]);
        let cmd = if ps(&t) {
            "'[' + $env:LOG10_EXTRA + '][' + $env:CARGO_PKG_NAME + ']'"
        } else {
            "echo [$LOG10_EXTRA][$CARGO_PKG_NAME]"
        };
        let o = call(&t, "bash", json!({"command": cmd})).await.model;
        assert!(o.contains("[granted][]"), "{o}");
        call(&t, "bash", json!({"command": cmd, "background": true})).await;
        let mut last = String::new();
        for _ in 0..1200 {
            last = call(&t, "bash", json!({"job": "j1"})).await.model;
            if last.contains("exit 0") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(last.contains("[granted][]"), "{last}");
    }

    /// Children run Python in UTF-8 mode, and the launcher may still override it.
    #[tokio::test]
    async fn children_get_python_utf8_mode_unless_the_launcher_says_otherwise() {
        let (_d, t) = tools();
        let cmd = if ps(&t) {
            "'[' + $env:PYTHONUTF8 + ']'"
        } else {
            "echo [$PYTHONUTF8]"
        };
        let o = call(&t, "bash", json!({"command": cmd})).await.model;
        assert!(o.contains("[1]"), "{o}");
        let t = t.with_env([("PYTHONUTF8".to_owned(), "0".to_owned())]);
        let o = call(&t, "bash", json!({"command": cmd})).await.model;
        assert!(o.contains("[0]"), "{o}");
    }

    #[test]
    fn output_is_text_in_utf8_or_the_system_code_page_never_guessed_for_binary() {
        use super::decode;
        assert_eq!(decode("新宿".as_bytes()), "新宿");
        assert!(decode(b"a\0\xff").contains('\u{FFFD}'));
        // cp932 bytes of 新宿, decodable only where the system code page is Japanese.
        #[cfg(windows)]
        if crate::windows::ansi_code_page() == 932 {
            assert_eq!(decode(b"\x90\x56\x8f\x68"), "新宿");
        }
    }

    /// L8: the job table is capped; finished jobs make room and their spool files are deleted.
    #[tokio::test]
    async fn job_cap_drops_finished_jobs_and_their_files() {
        let (d, t) = tools();
        let cmd = if ps(&t) { "'x'" } else { "echo x" };
        for _ in 0..16 {
            let o = call(&t, "bash", json!({"command": cmd, "background": true})).await;
            assert!(o.model.starts_with("started job"), "{}", o.model);
        }
        let mut list = String::new();
        for _ in 0..1200 {
            list = call(&t, "bash", json!({})).await.model;
            if list.lines().all(|l| l.contains("[exit 0]")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(list.lines().count(), 16, "{list}");
        let o = call(&t, "bash", json!({"command": cmd, "background": true})).await;
        assert!(o.model.starts_with("started job j17"), "{}", o.model);
        let list = call(&t, "bash", json!({})).await.model;
        assert_eq!(list.lines().count(), 16, "{list}");
        assert!(!list.contains("j1 "), "{list}");
        let files = std::fs::read_dir(d.path().join(".log10/out"))
            .expect("dir")
            .count();
        assert_eq!(files, 16);
    }

    /// L9: no proxy variable (they can carry credentials) is in the toolchain set.
    #[test]
    fn toolchain_env_forwards_no_proxy_settings() {
        assert!(
            super::ENV_TOOLCHAIN
                .iter()
                .all(|k| !k.to_ascii_lowercase().contains("proxy"))
        );
        assert!(super::ENV_TOOLCHAIN.contains(&"CARGO_HOME"));
    }

    #[test]
    fn shell_can_be_chosen_explicitly() {
        assert_eq!(Shell::bash("/opt/bash").name(), "bash");
        assert_eq!(Shell::bash("/bin/sh").name(), "sh");
        assert_eq!(Shell::powershell().name(), "powershell");
        assert_eq!(Shell::bash(r"C:\x\tools\brush.exe").name(), "bash");
        assert_eq!(Shell::cmd().name(), "cmd");
        assert_eq!(
            Shell::bash(r"C:\x\tools\brush.exe").note().is_some(),
            cfg!(windows)
        );
        // No `tools` folder next to the test binary: unconfined executor uses Shell::detect(),
        // confined Windows cell falls back to cmd.
        assert!(super::shipped_tools().is_none());
        assert_eq!(Shell::for_executor().name(), Shell::detect().name());
        let confined_want = if cfg!(windows) {
            "cmd"
        } else {
            Shell::detect().name()
        };
        assert_eq!(Shell::for_cell(true).name(), confined_want);
    }

    #[tokio::test]
    async fn cmd_spool_note_does_not_recommend_grep_or_tail() {
        let d = temp();
        let t = Tools::new(d.path(), ".log10/out", Shell::cmd());
        let body = "x".repeat(super::INLINE_MAX + 512);
        let shaped = t.shape("bash", String::new(), body).await;
        assert!(!shaped.contains("grep -n"), "{shaped}");
        assert!(!shaped.contains("tail -n"), "{shaped}");
        assert!(shaped.contains("findstr"), "{shaped}");
    }

    /// The shipped shell (C5): brush with uutils under their own names, as built in M0
    /// (`m0/tools/bin`; skipped where it is absent). Pipes, `$TEMP` and Windows paths work.
    #[cfg(windows)]
    #[tokio::test]
    async fn shipped_brush_runs_pipes_with_uutils() {
        let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(r"..\..\m0\tools\bin");
        if !bin.join("brush.exe").is_file() {
            return println!("SKIPPED: no m0/tools/bin/brush.exe");
        }
        let d = temp();
        let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let path = format!("{};{sys}\\System32", bin.display());
        let t = Tools::new(d.path(), ".log10/out", Shell::bash(bin.join("brush.exe")))
            .with_env([("PATH".to_owned(), path)]);
        std::fs::write(d.path().join("f.txt"), "b\na\nb\n").expect("w");
        let o = call(
            &t,
            "bash",
            json!({"command": "sort f.txt | uniq -c | grep b | tr -s ' ' && echo \"$TEMP\" | wc -l && pwd"}),
        )
        .await;
        assert_eq!(o.exit, Some(0), "{}", o.model);
        assert!(o.model.contains("2 b"), "{}", o.model);
        let root = d.path().display().to_string();
        assert!(
            o.model.contains(&root),
            "pwd is a Windows path: {}",
            o.model
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn explicit_powershell_runs_commands() {
        let d = temp();
        let t = Tools::new(d.path(), ".log10/out", Shell::powershell());
        let o = call(&t, "bash", json!({"command": "'hi'"})).await;
        assert_eq!((o.exit, o.model.trim_end()), (Some(0), "[exit 0]\nhi"));
    }

    /// An allocation past the cap fails and the result says so, foreground and background; a
    /// command under it is untouched. Unix needs python3 (skipped without it).
    #[tokio::test]
    async fn memory_cap_is_enforced_and_reported() {
        let d = temp();
        #[cfg(windows)]
        let (shell, big, small) = (
            Shell::powershell(),
            "$x = New-Object byte[] (512MB); if ($x) { 'ALLOC' + 'ATED' }",
            "$x = New-Object byte[] (16MB); 'small'",
        );
        #[cfg(unix)]
        let (shell, big, small) = (
            Shell::detect(),
            "python3 -c 'bytearray(512 << 20); print(\"ALLOC\" + \"ATED\")'",
            "python3 -c 'bytearray(16 << 20); print(\"small\")'",
        );
        #[cfg(unix)]
        if std::process::Command::new("python3")
            .arg("-V")
            .output()
            .is_err()
        {
            return;
        }
        let t = Tools::new(d.path(), ".log10/out", shell).with_memory(Some(256 << 20));
        let o = call(&t, "bash", json!({"command": big})).await;
        assert_ne!(o.exit, Some(0), "{}", o.model);
        assert!(!o.model.contains("ALLOCATED"), "{}", o.model);
        assert!(o.model.contains("killed"), "{}", o.model);
        assert!(
            o.model.contains("memory limit (256 MiB") || o.model.contains("memory limit 256 MiB"),
            "{}",
            o.model
        );
        let o = call(&t, "bash", json!({"command": small})).await;
        assert_eq!(o.exit, Some(0), "{}", o.model);
        assert!(!o.model.contains("memory limit"), "{}", o.model);
        call(&t, "bash", json!({"command": big, "background": true})).await;
        let o = call(&t, "bash", json!({"job": "j1", "wait_s": 60})).await;
        assert!(o.model.contains("killed"), "{}", o.model);
        assert!(o.model.contains("256 MiB"), "{}", o.model);
        // A command that survives the failed allocation and exits 0 is not called killed
        // (Windows only: Unix sees allocation failures only through a failed exit).
        #[cfg(windows)]
        {
            let o = call(&t, "bash", json!({"command": format!("{big}; exit 0")})).await;
            assert_eq!(o.exit, Some(0), "{}", o.model);
            assert!(!o.model.contains("killed"), "{}", o.model);
            assert!(
                o.model.contains("note: an allocation hit the memory limit 256 MiB (the command handled it and exited 0)"),
                "{}",
                o.model
            );
        }
    }
}
