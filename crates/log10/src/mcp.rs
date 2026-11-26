//! Where MCP stdio servers run (design §3.6): in a cell of their own, never beside the Host's
//! credentials. The extension decides what may start (a person approved its hash); this says
//! how: in an OS cell when the session has one, as a plain process of the empty directory
//! `home/mcp-cwd` with only the server's own environment when the cell is `host` (a cell that
//! is already isolated from outside).

use log10_ext::mcp::{Pipes, Platform};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

pub(crate) struct CellPlatform {
    /// `os` or `host`, as the session's `<env>` names it.
    pub kind: &'static str,
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub session: String,
}

/// `p` without the `\\?\` prefix that `canonicalize` adds on Windows.
fn plain(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
}

fn find(command: &str) -> Option<PathBuf> {
    let p = Path::new(command);
    if p.is_absolute() || p.components().count() > 1 {
        return p.canonicalize().ok();
    }
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or(".EXE;.CMD;.BAT;.COM".into())
            .split(';')
            .map(str::to_owned)
            .collect()
    } else {
        vec![String::new()]
    };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|d| exts.iter().map(move |e| d.join(format!("{command}{e}"))))
        .find(|c| c.is_file())
        .and_then(|c| c.canonicalize().ok())
}

impl CellPlatform {
    /// For a process that serves many sessions (the resident Host, the TUI, `ext`): an OS cell
    /// when `workspace` is trusted and the platform has one, otherwise no cell, and then no MCP
    /// server starts (it never falls back to running unconfined).
    pub(crate) fn resident(home: &Path, workspace: PathBuf) -> Self {
        #[cfg(windows)]
        let kind = if log10_cell::windows::is_trusted(home, &workspace).unwrap_or(false) {
            "os"
        } else {
            "none"
        };
        #[cfg(not(windows))]
        let kind = "none";
        Self {
            kind,
            home: home.to_path_buf(),
            workspace,
            session: "resident".into(),
        }
    }
}

impl Platform for CellPlatform {
    fn resolve(&self, command: &str) -> Option<(String, String)> {
        let found = find(command)?;
        let hash = blake3::hash(&std::fs::read(&found).ok()?)
            .to_hex()
            .to_string();
        Some((plain(&found), hash))
    }

    fn spawn(
        &self,
        tag: &str,
        program: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> io::Result<Pipes> {
        match self.kind {
            "os" => self.in_os_cell(tag, program, args, env),
            "host" => self.as_process(program, args, env),
            _ => Err(io::Error::other(
                "this session has no cell to run an MCP server in",
            )),
        }
    }
}

impl CellPlatform {
    fn as_process(
        &self,
        program: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> io::Result<Pipes> {
        let cwd = self.home.join("mcp-cwd");
        std::fs::create_dir_all(&cwd)?;
        let mut c = tokio::process::Command::new(program);
        c.args(args).current_dir(&cwd).env_clear();
        c.envs(
            log10_cell::ENV_ALLOW
                .iter()
                .filter_map(|k| std::env::var_os(k).map(|v| (*k, v))),
        );
        c.envs(env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = c.spawn()?;
        let closed = || io::Error::other("no stdio");
        let read = child.stdout.take().ok_or_else(closed)?;
        let write = child.stdin.take().ok_or_else(closed)?;
        Ok(Pipes {
            read: Box::new(read),
            write: Box::new(write),
            guard: Box::new(child),
        })
    }

    #[cfg(windows)]
    fn in_os_cell(
        &self,
        tag: &str,
        program: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> io::Result<Pipes> {
        use log10_cell::windows;
        // A cell of its own (its own profile and job), so the server and the session's tools
        // cannot see each other's processes; no egress pipe, so it has no network.
        let id: String = if tag.is_empty() { &self.session } else { tag }
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(36)
            .collect();
        static MCP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = MCP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let session = format!("{id}-mcp-{seq}");
        let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> =
            env.iter().map(|(k, v)| (k.into(), v.into())).collect();
        if let Some(p) = std::env::var_os("PATH") {
            vars.push(("PATH".into(), p));
        }
        let spec = windows::CellSpec {
            home: self.home.clone(),
            session: session.clone(),
            workspace: self.workspace.clone(),
            env: vars,
            proxy: false,
            memory_bytes: log10_host::settings::cell_memory(&self.home)
                .map_err(io::Error::other)?,
            argv: std::iter::once(program.into())
                .chain(args.iter().map(Into::into))
                .collect(),
            ..windows::CellSpec::default()
        };
        let (mut child, _) = windows::enter(&spec)?;
        struct McpGuard {
            _child: windows::Child,
            session: String,
        }
        impl Drop for McpGuard {
            fn drop(&mut self) {
                windows::delete_session_profile(&self.session).ok();
            }
        }
        let closed = || io::Error::other("the cell has no stdio");
        let out = child.stdout.take().ok_or_else(closed)?;
        let inn = child.stdin.take().ok_or_else(closed)?;
        drop(child.stderr.take());
        Ok(Pipes {
            read: Box::new(tokio::fs::File::from_std(out)),
            write: Box::new(tokio::fs::File::from_std(inn)),
            guard: Box::new(McpGuard {
                _child: child,
                session,
            }),
        })
    }

    #[cfg(not(windows))]
    fn in_os_cell(
        &self,
        _: &str,
        _: &str,
        _: &[String],
        _: &BTreeMap<String, String>,
    ) -> io::Result<Pipes> {
        Err(io::Error::other("this platform has no OS cell yet"))
    }
}
