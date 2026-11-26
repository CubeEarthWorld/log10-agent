//! The cell port (design §3.4): where a session's tools run. The Host talks to the executor over
//! `log10_cell::exec` and trusts nothing it says; every call it carries went through the gate.

use crate::error::Error;
use futures_util::future::LocalBoxFuture;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use tokio::sync::watch;

/// Where full outputs are kept, relative to the cell root.
pub const SPILL_DIR: &str = ".log10/out";

pub trait Cell {
    /// The cell root as the model names it; paths in arguments are made relative to it.
    fn root(&self) -> &str;
    fn run<'a>(
        &'a self,
        tool: &'a str,
        args: Value,
        cancel: watch::Receiver<bool>,
    ) -> LocalBoxFuture<'a, log10_cell::Output>;
    /// Keeps a full output where the cell can read it; returns its path relative to the root.
    fn spill<'a>(
        &'a self,
        name: &'a str,
        body: &'a str,
    ) -> LocalBoxFuture<'a, Result<String, Error>>;
    /// Keeps a person's file where the cell can read it (`attachments/<name>`); returns its
    /// path relative to the root. The name is a plain file name.
    fn put<'a>(
        &'a self,
        _name: &'a str,
        _bytes: &'a [u8],
    ) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async { Err(Error::Cell("this cell cannot keep files".into())) })
    }
    /// Ends every process of the cell and proves it; restoring `.git` needs the proof (C7). The
    /// cell is unusable afterwards. A cell that cannot prove it refuses.
    fn stop(&self) -> LocalBoxFuture<'_, std::io::Result<log10_cell::Stopped>> {
        Box::pin(async { Err(std::io::Error::other("this cell cannot be stopped")) })
    }
    /// The next call a command in the cell made to one of the session's tools (`tool NAME ...`):
    /// (number, tool, arguments), all model-controlled. Pending for good in a cell without it.
    fn nested(&self) -> LocalBoxFuture<'_, (u64, String, Value)> {
        Box::pin(std::future::pending())
    }
    /// Answers call `k` of [`Cell::nested`].
    fn answer(&self, _k: u64, _model: String, _error: bool) {}
}

/// A cell whose executor speaks `log10_cell::exec` on the other end of `client`. `root` is the
/// workspace on the Host's side, where the Host itself writes spilled outputs.
pub struct ExecCell {
    client: log10_cell::exec::Client,
    root: PathBuf,
    name: String,
    /// What ends the executor and every process it started, when the launcher can prove it.
    stop: std::cell::RefCell<Option<Stop>>,
}

/// Ends a cell's processes and proves it (`windows::Child::stop`, `exec::stop_executor`).
pub type Stop = Box<dyn FnOnce() -> LocalBoxFuture<'static, std::io::Result<log10_cell::Stopped>>>;

impl ExecCell {
    pub fn new(client: log10_cell::exec::Client, root: PathBuf) -> Self {
        let name = root.to_string_lossy().into_owned();
        Self {
            client,
            root,
            name,
            stop: Default::default(),
        }
    }

    /// How [`Cell::stop`] ends this cell; without it the cell refuses to stop.
    #[must_use]
    pub fn with_stop(self, stop: Stop) -> Self {
        *self.stop.borrow_mut() = Some(stop);
        self
    }

    /// Changes when the executor reports a background job ended (C7 compares `.git` then).
    pub fn job_exits(&self) -> watch::Receiver<u64> {
        self.client.job_exits()
    }
}

pub struct Launch {
    pub cell: Rc<dyn Cell>,
    /// For `<env>`: `os` or `host`.
    pub kind: &'static str,
    /// The executor's background-job exits; the `.git` guard compares on each (C7).
    pub exits: Option<tokio::sync::watch::Receiver<u64>>,
    /// Serve the session's egress pipe (the OS cell's only way out, C3).
    pub egress: bool,
    /// The folder's files came from outside (or that was never answered): `external` from the start.
    pub external: bool,
}

/// The OS cell (design §3.4): Windows AppContainer + Job for a trusted folder, the executor in
/// it, egress only through the session's pipe. Anything missing refuses; it never falls back.
#[cfg(windows)]
pub fn launch_os(home: &Path, ws: &Path, session: &str) -> Result<Launch, String> {
    use log10_cell::windows;
    let trusted = windows::is_trusted(home, ws).map_err(|e| format!("trust check: {e}"))?;
    if !trusted {
        return Err(format!(
            "{} is not trusted, so there is no cell to run in. Run `log10 trust {}` once \
             (or use --cell host, only inside an already-isolated environment)",
            ws.display(),
            ws.display()
        ));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // The shipped commands first, then the user's PATH (what the cell cannot read it skips).
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = log10_cell::shipped_tools()
        .into_iter()
        .chain(std::env::split_paths(&path));
    let mut env = vec![(
        "PATH".into(),
        std::env::join_paths(dirs).map_err(|e| e.to_string())?,
    )];
    // The toolchain locations; CARGO_HOME stays the cell's own (it must be writable).
    for k in log10_cell::ENV_TOOLCHAIN
        .iter()
        .filter(|k| **k != "CARGO_HOME")
    {
        if let Some(v) = std::env::var_os(k) {
            env.push(((*k).into(), v));
        }
    }
    // The cell's USERPROFILE is its own, so rustup would not find the user's default toolchains.
    let rustup = std::env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join(".rustup"));
    if std::env::var_os("RUSTUP_HOME").is_none()
        && let Some(r) = rustup.filter(|r| r.is_dir())
    {
        env.push(("RUSTUP_HOME".into(), r.into()));
    }
    // The whole cell's commit is capped by its Job; the executor caps (and reports) each command.
    let memory = crate::settings::cell_memory(home)?;
    if let Some(b) = memory {
        env.push((log10_cell::MEMORY_ENV.into(), b.to_string().into()));
    }
    let spec = windows::CellSpec {
        home: home.to_path_buf(),
        session: session.to_owned(),
        workspace: ws.to_path_buf(),
        env,
        proxy: true,
        memory_bytes: memory,
        argv: vec![exe.into(), "--role".into(), "cell-exec".into()],
        ..windows::CellSpec::default()
    };
    let (mut child, _report) =
        windows::enter(&spec).map_err(|e| format!("cannot start the cell: {e}"))?;
    let out = child.stdout.take().ok_or("the cell has no stdout")?;
    let inn = child.stdin.take().ok_or("the cell has no stdin")?;
    drop(child.stderr.take());
    let client = log10_cell::exec::Client::new(
        tokio::fs::File::from_std(out),
        tokio::fs::File::from_std(inn),
    );
    // The job ends every process of the cell; C7 restores `.git` only after that.
    let cell = ExecCell::new(client, ws.to_path_buf()).with_stop(Box::new(move || {
        let mut child = child;
        let r = child.stop();
        Box::pin(async move { r })
    }));
    let external = windows::origin(home, ws).map_err(|e| e.to_string())? != Some(false);
    Ok(Launch {
        exits: Some(cell.job_exits()),
        cell: Rc::new(cell),
        kind: "os",
        egress: true,
        external,
    })
}

#[cfg(not(windows))]
pub fn launch_os(_: &Path, _: &Path, _: &str) -> Result<Launch, String> {
    Err(
        "the OS cell is not wired on this platform yet (unit C2); use --cell host only inside \
         an already-isolated environment"
            .into(),
    )
}

impl Cell for ExecCell {
    fn root(&self) -> &str {
        &self.name
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        args: Value,
        cancel: watch::Receiver<bool>,
    ) -> LocalBoxFuture<'a, log10_cell::Output> {
        Box::pin(self.client.run(tool, args, cancel))
    }

    fn spill<'a>(
        &'a self,
        name: &'a str,
        body: &'a str,
    ) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async move {
            let ok = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                && !name.starts_with('.');
            if !ok {
                return Err(Error::Cell(format!("bad spill name {name:?}")));
            }
            let dir = self.root.join(SPILL_DIR);
            tokio::fs::create_dir_all(&dir).await?;
            tokio::fs::write(dir.join(name), body).await?;
            Ok(format!("{SPILL_DIR}/{name}"))
        })
    }

    fn put<'a>(
        &'a self,
        name: &'a str,
        bytes: &'a [u8],
    ) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async move {
            let ok = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                && !name.starts_with('.');
            if !ok {
                return Err(Error::Cell(format!("bad attachment name {name:?}")));
            }
            let dir = self.root.join("attachments");
            tokio::fs::create_dir_all(&dir).await?;
            tokio::fs::write(dir.join(name), bytes).await?;
            Ok(format!("attachments/{name}"))
        })
    }

    fn nested(&self) -> LocalBoxFuture<'_, (u64, String, Value)> {
        Box::pin(self.client.nested())
    }

    fn answer(&self, k: u64, model: String, error: bool) {
        self.client.answer(k, &model, error);
    }

    fn stop(&self) -> LocalBoxFuture<'_, std::io::Result<log10_cell::Stopped>> {
        let stop = self.stop.borrow_mut().take();
        match stop {
            Some(f) => f(),
            None => Box::pin(async { Err(std::io::Error::other("this cell cannot be stopped")) }),
        }
    }
}

/// The `none` cell: no files, no processes (a conversation-only role).
pub struct NoCell;

impl Cell for NoCell {
    fn root(&self) -> &str {
        ""
    }

    fn run<'a>(
        &'a self,
        _: &'a str,
        _: Value,
        _: watch::Receiver<bool>,
    ) -> LocalBoxFuture<'a, log10_cell::Output> {
        Box::pin(async {
            log10_cell::Output {
                model: "error: this session has no cell".into(),
                display: None,
                exit: None,
                attachments: Vec::new(),
            }
        })
    }

    fn spill<'a>(&'a self, _: &'a str, _: &'a str) -> LocalBoxFuture<'a, Result<String, Error>> {
        Box::pin(async { Err(Error::Cell("this session has no cell".into())) })
    }
}
