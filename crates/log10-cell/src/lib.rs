//! Tool executor that runs inside the per-session cell (design §3.4).
//! Paths are checked against the workspace root lexically and, through links and junctions,
//! by their real path; that is a guard for the unsandboxed local cell, the OS sandbox is the boundary.

mod bash;
#[cfg(test)]
mod edge_tests;
mod edit;
pub mod exec;
mod files;
#[cfg(windows)]
mod job;
#[cfg(target_os = "linux")]
pub mod linux;
pub mod nested;
pub mod plan;
#[cfg(windows)]
mod relay;
mod search;
pub mod seccomp;
#[cfg(windows)]
pub mod windows;

pub mod b64;
mod gitguard;
pub mod ipc;
pub use bash::{ENV_ALLOW, ENV_TOOLCHAIN, Shell, TOOLS_DIR, shipped_tools, tool_command};
pub use gitguard::{Change, ChangeKind, GitGuard, Stopped, host_git, snapshot};
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::sync::watch;

/// `model` goes to the model, `display` only to the screen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    pub model: String,
    pub display: Option<String>,
    pub exit: Option<i32>,
    /// Files the result carries (an image or a PDF from `read`): (media type, bytes). The Host
    /// shows them to a model that reads the type.
    pub attachments: Vec<(String, Vec<u8>)>,
}

impl Output {
    pub(crate) fn text(s: impl Into<String>) -> Self {
        Self {
            model: s.into(),
            ..Self::default()
        }
    }
}

pub(crate) type Res = Result<Output, String>;

/// In the note of a result cut by a limit: `[... N bytes cut; full output: PATH ...]`.
pub const CUT: &str = " bytes cut; ";

/// Commands on `path` that the OS cell cannot run (Windows: found only in PATH folders its
/// AppContainer cannot read and log10 cannot copy, see `windows::survey`); for `<env>`.
/// `home` is log10's home. Reads ACLs and folder listings, changes nothing. Empty elsewhere:
/// the Linux cell binds the system read-only.
pub fn unavailable_commands(home: &Path, path: &std::ffi::OsStr) -> Vec<String> {
    #[cfg(windows)]
    return windows::unavailable_commands(home, path);
    #[cfg(not(windows))]
    {
        let _ = (home, path);
        Vec::new()
    }
}

/// The executor's variable carrying the cell's memory cap in bytes (absent: none); see
/// [`Tools::with_memory`].
pub const MEMORY_ENV: &str = "LOG10_CELL_MEMORY";

/// Physical memory of this machine in bytes (Linux: `MemTotal`, the host's even inside a
/// container), `None` when the OS does not say.
pub fn total_memory() -> Option<u64> {
    #[cfg(windows)]
    return job::total_memory();
    #[cfg(not(windows))]
    std::fs::read_to_string("/proc/meminfo").ok().and_then(|m| {
        let kb = m.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
        kb.trim()
            .trim_end_matches("kB")
            .trim()
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    })
}

/// The memory limit of the container (or cgroup) this process runs in: cgroup v2 `memory.max`,
/// else v1 `memory.limit_in_bytes`. `None` when there is no limit or no cgroup (Windows too).
pub fn container_memory() -> Option<u64> {
    #[cfg(windows)]
    return None;
    #[cfg(not(windows))]
    [
        "/sys/fs/cgroup/memory.max",
        "/sys/fs/cgroup/memory/memory.limit_in_bytes",
    ]
    .iter()
    .find_map(|p| parse_limit(&std::fs::read_to_string(p).ok()?))
}

/// A cgroup limit file's content: a byte count, or `None` for "max" and for the near-`i64::MAX`
/// "unlimited" of cgroup v1.
#[cfg_attr(windows, allow(dead_code, reason = "no cgroups"))]
fn parse_limit(s: &str) -> Option<u64> {
    s.trim().parse::<u64>().ok().filter(|b| *b < 1 << 60)
}

/// Default tool set (pi parity): read, edit, write, bash. `grep`/`glob` did not reduce round trips
/// in the benchmark, so they are opt-in via [`definitions_with`]; `run` executes them only after
/// [`Tools::advertise`] (only advertised tools execute, design 3.4).
pub fn definitions() -> Value {
    definitions_with(&[])
}

/// Default tools plus the named extras (`"grep"`, `"glob"`); unknown names are ignored.
pub fn definitions_with(extra: &[&str]) -> Value {
    let t = |name: &str, desc: &str, props: Value, req: &[&str]| {
        json!({"name": name, "description": desc,
               "parameters": {"type": "object", "properties": props, "required": req}})
    };
    let (s, n, b) = (
        json!({"type": "string"}),
        json!({"type": "integer"}),
        json!({"type": "boolean"}),
    );
    let all = [
        t(
            "read",
            "Read a file or list a directory. Max 2000 lines/50KB; continue with offset. Shows images/PDFs.",
            json!({"path": s, "offset": n, "limit": n}),
            &["path"],
        ),
        t(
            "grep",
            "Regex search, honors .gitignore. Out: path:line:text.",
            json!({"pattern": s, "path": s, "glob": s, "context": n}),
            &["pattern"],
        ),
        t(
            "glob",
            "Find files by glob, honors .gitignore.",
            json!({"pattern": s, "path": s}),
            &["pattern"],
        ),
        t(
            "edit",
            "Apply edits in order, atomically; each old_string must match once unless replace_all.",
            json!({"path": s, "edits": {"type": "array", "items": {"type": "object",
                "properties": {"old_string": s, "new_string": s, "replace_all": b},}}}),
            &["path", "edits"],
        ),
        t(
            "write",
            "Write a file, making parent dirs.",
            json!({"path": s, "content": s}),
            &["path", "content"],
        ),
        t(
            "bash",
            "Run a shell command (timeout 120s, max 1800). background starts a job; job=id reads tail (+wait_s, stop); no args lists jobs. Long output is spooled to a file.",
            json!({"command": s, "timeout_s": n, "background": b, "job": s, "stop": b, "wait_s": n}),
            &[],
        ),
    ];
    let keep =
        |name: &str| ["read", "edit", "write", "bash"].contains(&name) || extra.contains(&name);
    Value::Array(
        all.into_iter()
            .filter(|d| d["name"].as_str().is_some_and(keep))
            .collect(),
    )
}

pub(crate) fn s<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    opt_s(a, k).ok_or_else(|| format!("missing string argument `{k}`"))
}
pub(crate) fn opt_s<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}
pub(crate) fn opt_u(a: &Value, k: &str) -> Option<usize> {
    a.get(k)
        .and_then(Value::as_u64)
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
}

/// Lexically normalise; `None` if `..` climbs above the start.
fn norm(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::CurDir => {}
            o => out.push(o.as_os_str()),
        }
    }
    Some(out)
}

/// `/c/foo` or `/cygdrive/c/foo` -> `C:\foo`; `None` for any other MSYS mount (`/tmp`, `/usr`, ...).
fn msys_drive(p: &str) -> Option<String> {
    let rest = p.strip_prefix("/cygdrive").unwrap_or(p).strip_prefix('/')?;
    let (d, tail) = rest.split_once('/').unwrap_or((rest, ""));
    let mut cs = d.chars();
    let c = cs
        .next()
        .filter(|c| c.is_ascii_alphabetic() && cs.next().is_none())?;
    Some(format!(
        "{}:\\{}",
        c.to_ascii_uppercase(),
        tail.replace('/', "\\")
    ))
}

#[derive(Debug, Clone)]
pub struct Tools {
    root: PathBuf,
    /// `root` with links resolved, resolved once here instead of per path check (the shortcut
    /// at `real_inside` already concedes a concurrent swap; the OS sandbox is the boundary).
    real_root: PathBuf,
    spool_dir: PathBuf,
    shell: Shell,
    /// Opt-in tools (`grep`, `glob`) the model was shown; the others are refused.
    extra: Vec<String>,
    /// Processes started by `bash`; they end when the last clone is dropped.
    procs: Arc<bash::Procs>,
    /// Most bytes of a stream kept in a spool file; the rest is drained and dropped.
    pub(crate) spool_cap: u64,
    /// Variables the builder passes to children on top of [`ENV_ALLOW`]; nothing else is inherited.
    env: Vec<(String, String)>,
}

impl Tools {
    /// `spool_dir` (relative to `root`) must lie inside `root`; spooling elsewhere is refused.
    pub fn new(root: impl Into<PathBuf>, spool_dir: impl Into<PathBuf>, shell: Shell) -> Self {
        let root: PathBuf = root.into();
        let root = norm(&root).unwrap_or(root);
        let spool_dir = root.join(spool_dir.into());
        let real_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        let t = Self {
            root,
            real_root,
            spool_dir,
            shell,
            extra: Vec::new(),
            procs: Arc::new(bash::Procs::new(None)),
            spool_cap: bash::SPOOL_CAP,
            env: Vec::new(),
        };
        t.scratch();
        t
    }

    /// `.log10/tmp`, the model's scratch place, and a `.log10/.gitignore` that keeps it, the
    /// spool dir and the rest of `.log10` (but not the shared `settings.json`) out of git, grep
    /// and glob. Best effort: a read-only workspace just has no scratch place.
    fn scratch(&self) {
        let dir = self.root.join(".log10");
        if self.real_inside(&dir).is_err() || std::fs::create_dir_all(dir.join("tmp")).is_err() {
            return;
        }
        // create_new fails on an existing file or link (even a dangling one), so neither is followed.
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(".gitignore"))
        {
            std::io::Write::write_all(&mut f, b"*\n!settings.json\n").ok();
        }
    }

    /// The tools `log10 --role cell-exec` serves in `root` (its working directory): the
    /// executor's shell ([`Shell::for_executor`]) with the shipped commands first on PATH, the
    /// toolchain locations and forced git settings the launcher put in this process's
    /// environment (never the rest of it), and grep/glob advertised.
    pub fn for_executor(root: impl Into<PathBuf>) -> Self {
        let mut vars: Vec<(String, String)> = ENV_TOOLCHAIN
            .iter()
            .chain(["GIT_CEILING_DIRECTORIES", "GIT_CONFIG_NOSYSTEM"].iter())
            .filter_map(|k| std::env::var(k).ok().map(|v| ((*k).to_owned(), v)))
            .collect();
        if let Some(dir) = shipped_tools() {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let path =
                std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&path)));
            if let Ok(p) = path {
                vars.push(("PATH".into(), p.to_string_lossy().into_owned()));
            }
        }
        let memory = std::env::var(MEMORY_ENV).ok().and_then(|v| v.parse().ok());
        Self::new(root, ".log10/out", Shell::for_executor())
            .with_env(vars)
            .with_memory(memory)
            .advertise(&["grep", "glob"])
    }

    /// Caps each command `bash` starts (foreground or background, with its descendants) at
    /// `bytes`, and reports a command that reached it. Windows: the commit charge of the call's
    /// Job (and of the session's Job, all commands together). Unix: `RLIMIT_DATA` of each process.
    /// Call before any command runs: it replaces the (still empty) process table.
    #[must_use]
    pub fn with_memory(mut self, bytes: Option<u64>) -> Self {
        self.procs = Arc::new(bash::Procs::new(bytes));
        self
    }

    /// Changes each time a background job's output ends (the job exited).
    pub fn job_exits(&self) -> watch::Receiver<u64> {
        self.procs.exits.subscribe()
    }

    /// Adds variables for `bash` children and jobs (e.g. [`ENV_TOOLCHAIN`] values the launcher read,
    /// proxy settings). Values come from the caller, never implicitly from this process.
    #[must_use]
    pub fn with_env(mut self, vars: impl IntoIterator<Item = (String, String)>) -> Self {
        self.env.extend(vars);
        self
    }

    /// The opt-in tools advertised to the model, as passed to [`definitions_with`].
    #[must_use]
    pub fn advertise(mut self, extra: &[&str]) -> Self {
        self.extra = extra.iter().map(|s| (*s).to_owned()).collect();
        self
    }

    pub async fn run(&self, name: &str, args: Value, cancel: watch::Receiver<bool>) -> Output {
        let shown = |n: &str| self.extra.iter().any(|e| e == n);
        let r = match name {
            "grep" | "glob" if !shown(name) => Err(format!("unknown tool `{name}`")),
            "read" => self.read(&args).await,
            "write" => self.write(&args).await,
            "edit" => self.edit(&args).await,
            "grep" => self.grep(&args).await,
            "glob" => self.glob(&args).await,
            // Not a model tool (never in `definitions`): the Host's `<files>` listing.
            "list" => self.list().await,
            "bash" => self.bash(&args, cancel).await,
            _ => Err(format!("unknown tool `{name}`")),
        };
        r.unwrap_or_else(|e| Output::text(format!("error: {e}")))
    }

    /// Absolute path inside the root, or an error if it escapes lexically or through a link.
    /// On Windows, MSYS forms (`/c/x`, `/cygdrive/c/x`) are translated; other `/...` mounts are refused.
    pub(crate) fn resolve(&self, shown: &str) -> Result<PathBuf, String> {
        let fail = |why: &str| {
            format!(
                "{why}: {shown}; the workspace root is {}; use a path relative to the workspace (scratch: .log10/tmp)",
                self.root.display()
            )
        };
        let translated;
        let mut p = shown;
        if cfg!(windows) && shown.starts_with('/') {
            match msys_drive(shown) {
                Some(w) => {
                    translated = w;
                    p = &translated;
                }
                None => return Err(fail("MSYS path is not a Windows path")),
            }
        }
        let p = Path::new(p);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root.join(p)
        };
        let n = norm(&joined)
            .and_then(|n| self.under_root(n))
            .ok_or_else(|| fail("path escapes the workspace"))?;
        self.real_inside(&n).map_err(|why| fail(&why))?;
        Ok(n)
    }

    /// `n` spelled from the root when it lies under it. Windows compares names without ASCII
    /// case (a model often writes `c:\users\...`); the real-path check still follows.
    fn under_root(&self, n: PathBuf) -> Option<PathBuf> {
        if n.starts_with(&self.root) {
            return Some(n);
        }
        if !cfg!(windows) {
            return None;
        }
        let mut rest = n.components();
        for r in self.root.components() {
            let c = rest.next()?;
            if !c.as_os_str().eq_ignore_ascii_case(r.as_os_str()) {
                return None;
            }
        }
        Some(self.root.join(rest.as_path()))
    }

    /// The real path (links and junctions resolved) of the deepest existing ancestor of `p`
    /// must lie under the real root. Fails closed on dangling links and unreadable entries.
    /// shortcut: checked before the operation, so a concurrent process could still swap a
    /// directory for a link; only `bash` could do that, and it is unconfined in the local cell anyway.
    pub(crate) fn real_inside(&self, p: &Path) -> Result<(), String> {
        let root = &self.real_root;
        let mut at = p;
        loop {
            match std::fs::symlink_metadata(at) {
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    at = at.parent().ok_or("no existing ancestor")?;
                }
                Err(e) => return Err(format!("cannot check {}: {e}", at.display())),
            }
        }
        match std::fs::canonicalize(at) {
            Ok(real) if real.starts_with(root) => Ok(()),
            Ok(_) => Err("path leads out of the workspace through a link or junction".into()),
            Err(e) => Err(format!("cannot resolve {}: {e}", at.display())),
        }
    }

    /// Root-relative path with `/` separators, for output.
    pub(crate) fn rel(&self, p: &Path) -> String {
        let r = p.strip_prefix(&self.root).unwrap_or(p);
        let s = r.to_string_lossy();
        if cfg!(windows) {
            s.replace('\\', "/")
        } else {
            s.into_owned()
        }
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;

    /// A fresh directory under target/ rather than %TEMP%, which some environments make unwritable.
    pub fn temp() -> tempfile::TempDir {
        // No `..` or `/` in the path: `mklink` (in `dir_link`) rejects them.
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace dir")
            .join("target")
            .join("cell-tests");
        std::fs::create_dir_all(&base).expect("mkdir");
        tempfile::tempdir_in(base).expect("tempdir")
    }

    pub fn tools() -> (tempfile::TempDir, Tools) {
        let d = temp();
        let t = Tools::new(d.path(), ".log10/out", Shell::detect()).advertise(&["grep", "glob"]);
        (d, t)
    }

    /// Directory link `link` -> `target`: a junction on Windows (no admin or developer mode
    /// needed), a symlink elsewhere. Removing the temp dir removes the link, not the target.
    pub fn dir_link(target: &Path, link: &Path) {
        #[cfg(windows)]
        {
            let o = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .expect("mklink");
            assert!(
                o.status.success(),
                "mklink /J: {}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).expect("symlink");
    }

    /// File symlink; `false` (with a note) where the OS does not permit it (Windows without developer mode).
    pub fn file_link(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        let r = std::os::windows::fs::symlink_file(target, link);
        #[cfg(unix)]
        let r = std::os::unix::fs::symlink(target, link);
        r.map_err(|e| println!("SKIPPED: file symlinks are not permitted here ({e})"))
            .is_ok()
    }

    pub async fn call(t: &Tools, name: &str, args: Value) -> Output {
        let (_tx, rx) = watch::channel(false);
        t.run(name, args, rx).await
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    #[test]
    fn a_cgroup_limit_is_a_number_and_unlimited_is_none() {
        assert_eq!(
            parse_limit(
                "8589934592
"
            ),
            Some(8 << 30)
        );
        assert_eq!(
            parse_limit(
                "max
"
            ),
            None
        );
        assert_eq!(
            parse_limit(
                "9223372036854771712
"
            ),
            None
        );
        assert_eq!(parse_limit(""), None);
    }

    #[test]
    fn definitions_fit_budget() {
        let n = definitions().to_string().len();
        println!("definitions bytes: {n}");
        assert!(n <= 1300, "definitions are {n} bytes");
    }

    #[test]
    fn default_definitions_are_pi_parity_and_smaller() {
        let names = |v: &Value| -> Vec<String> {
            v.as_array()
                .expect("arr")
                .iter()
                .map(|d| d["name"].as_str().expect("name").to_owned())
                .collect()
        };
        assert_eq!(names(&definitions()), ["read", "edit", "write", "bash"]);
        let (d, f) = (
            definitions().to_string().len(),
            definitions_with(&["grep", "glob"]).to_string().len(),
        );
        println!("default bytes: {d}, with grep+glob: {f}");
        assert!(d < f && d <= 1300, "{d}");
        assert_eq!(names(&definitions_with(&["glob"])).len(), 5);
    }

    #[test]
    fn scratch_leaves_an_existing_gitignore_or_link_alone() {
        let d = temp();
        let log = d.path().join(".log10");
        std::fs::create_dir_all(&log).expect("d");
        std::fs::write(log.join(".gitignore"), "mine\n").expect("w");
        Tools::new(d.path(), ".log10/out", Shell::detect());
        assert_eq!(
            std::fs::read_to_string(log.join(".gitignore")).expect("r"),
            "mine\n"
        );
        // A dangling link is not followed: nothing appears at its target.
        let d = temp();
        let log = d.path().join(".log10");
        std::fs::create_dir_all(&log).expect("d");
        let outside = d.path().join("outside.txt");
        if file_link(&outside, &log.join(".gitignore")) {
            Tools::new(d.path(), ".log10/out", Shell::detect());
            assert!(!outside.exists(), "the link was followed");
        }
    }

    #[test]
    fn msys_drive_forms_translate() {
        assert_eq!(msys_drive("/c/Users/x").as_deref(), Some(r"C:\Users\x"));
        assert_eq!(msys_drive("/cygdrive/d/a/b").as_deref(), Some(r"D:\a\b"));
        assert_eq!(msys_drive("/c").as_deref(), Some(r"C:\"));
        assert_eq!(msys_drive("/tmp/x"), None);
        assert_eq!(msys_drive("/usr"), None);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn msys_paths_are_translated_or_explained() {
        let (d, t) = tools();
        let root = t.root.display().to_string();
        let e = t.resolve("/tmp/x").unwrap_err();
        assert!(
            e.contains(&root) && e.contains("relative to the workspace"),
            "{e}"
        );
        let e = t.resolve("/c/definitely/elsewhere").unwrap_err();
        assert!(
            e.contains(&root) && e.contains("relative to the workspace"),
            "{e}"
        );
        // The root itself, written MSYS-style, resolves inside the workspace.
        let r = root.replace('\\', "/");
        let (drive, tail) = r.split_at(r.char_indices().nth(1).map_or(0, |(i, _)| i));
        let msys = format!("/{}{}", drive.to_lowercase(), tail.trim_start_matches(':'));
        std::fs::write(d.path().join("m.txt"), "hi").expect("w");
        let o = call(&t, "read", json!({"path": format!("{msys}/m.txt")})).await;
        assert_eq!(o.model, "hi");
    }

    #[tokio::test]
    async fn escape_error_names_root_and_hint() {
        let (_d, t) = tools();
        let e = t.resolve("../x").unwrap_err();
        assert!(e.contains(&t.root.display().to_string()), "{e}");
        assert!(e.contains("use a path relative to the workspace"), "{e}");
    }

    #[tokio::test]
    async fn paths_that_escape_are_rejected() {
        let (_d, t) = tools();
        for p in ["../x", "a/../../x", "/definitely/elsewhere/x"] {
            let o = call(&t, "read", json!({"path": p})).await;
            assert!(o.model.starts_with("error:"), "{p}: {}", o.model);
        }
        assert!(t.resolve("a/../b").is_ok());
    }

    /// Finding 2: a junction or symlink inside the workspace must not lead read/write outside it.
    #[tokio::test]
    async fn links_inside_the_workspace_do_not_escape_it() {
        let (d, t) = tools();
        let out = temp();
        std::fs::write(out.path().join("secret.txt"), "TOP-SECRET").expect("w");
        dir_link(out.path(), &d.path().join("j"));
        let o = call(&t, "read", json!({"path": "j/secret.txt"}))
            .await
            .model;
        assert!(o.starts_with("error:") && o.contains("link"), "{o}");
        for (tool, args) in [
            ("write", json!({"path": "j/planted.txt", "content": "x"})),
            (
                "write",
                json!({"path": "j/new/planted.txt", "content": "x"}),
            ),
            ("read", json!({"path": "j"})),
        ] {
            let o = call(&t, tool, args.clone()).await.model;
            assert!(o.starts_with("error:"), "{tool} {args}: {o}");
        }
        assert!(!out.path().join("planted.txt").exists());
        assert!(!out.path().join("new").exists());
        // A link that stays inside the workspace still works.
        std::fs::create_dir_all(d.path().join("real")).expect("d");
        std::fs::write(d.path().join("real/a.txt"), "in").expect("w");
        dir_link(&d.path().join("real"), &d.path().join("alias"));
        assert_eq!(
            call(&t, "read", json!({"path": "alias/a.txt"})).await.model,
            "in"
        );
    }

    #[tokio::test]
    async fn unadvertised_opt_in_tools_do_not_execute() {
        let (d, _) = tools();
        let t = Tools::new(d.path(), ".log10/out", Shell::detect());
        for n in ["grep", "glob"] {
            let o = call(&t, n, json!({"pattern": "x"})).await.model;
            assert_eq!(o, format!("error: unknown tool `{n}`"));
        }
        let g = t.advertise(&["glob"]);
        assert!(
            !call(&g, "glob", json!({"pattern": "*"}))
                .await
                .model
                .starts_with("error:")
        );
        assert!(
            call(&g, "grep", json!({"pattern": "x"}))
                .await
                .model
                .starts_with("error:")
        );
    }

    #[tokio::test]
    async fn unknown_tool_is_an_error_text() {
        let (_d, t) = tools();
        assert!(
            call(&t, "nope", json!({}))
                .await
                .model
                .starts_with("error:")
        );
        assert!(
            call(&t, "read", json!({}))
                .await
                .model
                .starts_with("error:")
        );
    }
}
