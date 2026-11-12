//! `bash`: run a command, capture stdout and stderr separately, spool long output.

use crate::files::write_atomic;
use crate::{Output, Res, Tools, opt_u, s};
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

const INLINE_MAX: usize = 16 * 1024;
const HEAD: usize = 8 * 1024;
const TAIL: usize = 4 * 1024;
/// Bytes of a stream kept in memory (its head; the last `TAIL` are kept too). Past this the
/// whole stream goes to a file in the spool dir as it arrives, so a call holds at most
/// 2 x (KEEP + TAIL) bytes of output whatever the command prints (the 10 MB RSS contract).
const KEEP: usize = 64 * 1024;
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

/// The program and leading arguments that run a command string.
#[derive(Debug, Clone)]
pub struct Shell {
    program: PathBuf,
    args: Vec<String>,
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
            return git.map_or_else(
                || Self {
                    program: "powershell.exe".into(),
                    args: ["-NoProfile", "-NonInteractive", "-Command"]
                        .map(String::from)
                        .to_vec(),
                },
                sh,
            );
        }
        let bash = PathBuf::from("/bin/bash");
        sh(if bash.is_file() {
            bash
        } else {
            PathBuf::from("/bin/sh")
        })
    }

    /// "bash", "powershell" or "sh", from the program's file stem.
    pub fn name(&self) -> &'static str {
        match self.program.file_stem().and_then(|s| s.to_str()) {
            Some("bash") => "bash",
            Some("sh") => "sh",
            _ => "powershell",
        }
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
) -> (Arc<Mutex<Cap>>, tokio::task::JoinHandle<()>) {
    let cap = Arc::new(Mutex::new(Cap::default()));
    let c = cap.clone();
    let h = tokio::spawn(async move {
        let Some(mut r) = r else { return };
        let mut file: Option<tokio::fs::File> = None;
        let mut chunk = vec![0u8; 8192];
        while let Ok(n) = r.read(&mut chunk).await {
            let Some(bytes) = chunk.get(..n).filter(|b| !b.is_empty()) else {
                break;
            };
            // What has to reach the file now: the chunk, or the head plus it on overflow.
            let pending = {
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
                    (Some(_), false) => Some(bytes.to_vec()),
                    (None, false) if g.total > KEEP => {
                        let mut all = g.head.clone();
                        all.extend(bytes.iter().skip(KEEP.saturating_sub(was)));
                        Some(all)
                    }
                    (None, false) => None,
                }
            };
            let Some(pending) = pending else { continue };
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
                Ok(mut f) => match f.write_all(&pending).await {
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
    String::from_utf8_lossy(b.get(..end).unwrap_or_default()).into_owned()
}

/// The text of `b` from its first whole character.
fn tail_text(b: &[u8]) -> String {
    let skip = b.iter().take(3).take_while(|x| **x & 0xC0 == 0x80).count();
    String::from_utf8_lossy(b.get(skip..).unwrap_or_default()).into_owned()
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
    k.creation_flags(CREATE_NO_WINDOW);
    k.status().await.ok();
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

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
    #[cfg(windows)]
    job: Option<crate::job::Job>,
    /// shortcut: a process that leaves its group (`setsid`) escapes; the Linux cell's PID namespace still ends it.
    #[cfg(unix)]
    groups: Mutex<Vec<u32>>,
}

impl Procs {
    pub(crate) fn new() -> Self {
        Self {
            #[cfg(windows)]
            job: crate::job::Job::new(true),
            #[cfg(unix)]
            groups: Mutex::new(Vec::new()),
        }
    }

    /// Puts a child created suspended in the session job and in a fresh per-call job
    /// (nested, so a timeout kills only this call's tree), then resumes it.
    #[cfg(windows)]
    fn adopt(&self, child: &tokio::process::Child) -> Result<crate::job::Job, String> {
        let call = crate::job::Job::new(false);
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
        let groups = self
            .groups
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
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

impl Tools {
    pub(crate) async fn bash(&self, a: &Value, mut cancel: watch::Receiver<bool>) -> Res {
        let cmd = s(a, "command")?;
        let secs = timeout_secs(a);
        let mut c = Command::new(&self.shell.program);
        c.args(&self.shell.args)
            .arg(cmd)
            .current_dir(&self.root)
            .env_clear();
        c.envs(
            ENV_ALLOW
                .iter()
                .filter_map(|k| std::env::var_os(k).map(|v| (*k, v))),
        );
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        c.process_group(0);
        // Suspended until it is in the jobs, so nothing it starts can escape them.
        #[cfg(windows)]
        c.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        let mut child = c
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", self.shell.program.display()))?;
        let pid = child.id();
        #[cfg(windows)]
        let job = match self.procs.adopt(&child) {
            Ok(j) => j,
            Err(e) => {
                child.start_kill().ok();
                child.wait().await.ok();
                return Err(e);
            }
        };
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
        let (out, out_task) = capture(child.stdout.take(), dir.clone(), format!("{stem}.txt"));
        let (err, err_task) = capture(child.stderr.take(), dir, format!("{stem}.stderr.tmp"));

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
            #[cfg(windows)]
            job.kill();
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
        let sep: &[u8] = match (err.total, out.tail.back()) {
            (0, _) => b"",
            (_, None | Some(b'\n')) => b"stderr:\n",
            _ => b"\nstderr:\n",
        };
        let model = if out.total <= KEEP && err.total <= KEEP {
            let mut body = out.head;
            body.extend_from_slice(sep);
            body.extend(err.head);
            let body = String::from_utf8_lossy(&body).into_owned();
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
            let saved = self.join_spool(&stem, out, sep, err).await;
            let note = self.note(saved);
            let omitted = len.saturating_sub(head.len() + tail.len());
            let (head, tail) = (head_text(&head), tail_text(&tail));
            format!("{header}\n{head}\n[... {omitted} bytes omitted; {note}]\n{tail}")
        };
        Ok(Output {
            model,
            display: None,
            exit,
        })
    }

    /// Short output is returned as is; long output as head + tail with the full text in the spool dir.
    /// `prefix` names the spool file (`bash`, `mcp`).
    pub async fn shape(&self, prefix: &str, header: String, body: String) -> String {
        if body.len() <= INLINE_MAX {
            return if body.is_empty() {
                header
            } else {
                format!("{header}\n{body}")
            };
        }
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
        format!("{header}\n{head}\n[... {omitted} bytes omitted; {note}]\n{tail}")
    }

    /// Where the full output is and how to search it, or why it is not there.
    fn note(&self, saved: Result<PathBuf, String>) -> String {
        match saved {
            Ok(path) => {
                let p = self.rel(&path);
                let how = if self.shell.name() == "powershell" {
                    format!("bash `Select-String PATTERN {p}` or `Get-Content {p} -Tail 200`")
                } else {
                    format!("bash `grep -n PATTERN {p}` or `tail -n 200 {p}`")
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
            "1..3000 | ForEach-Object { 'abcdefghi' }"
        } else {
            "yes abcdefghi | head -n 3000"
        };
        let o = call(&t, "bash", json!({"command": cmd})).await.model;
        let marker = o.find("[... ").expect("omission marker");
        assert!(o.len() < 13_000, "{}", o.len());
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
            full.contains("abcdefghi") && full.contains("of 3000]") || full.contains("of 30"),
            "{}",
            full.len()
        );
        let g = call(&t, "grep", json!({"pattern": "abcdefghi", "path": path}))
            .await
            .model;
        assert!(g.contains("abcdefghi"));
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
        assert!(o.model.len() < 13_500, "{}", o.model.len());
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
        let o = t.shape("bash", "[exit 0]".into(), "A".repeat(20_000)).await;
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
}
