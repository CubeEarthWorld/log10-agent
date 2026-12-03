//! The CDP engine's launch (design §3.12): a cell of its own (not the session's), a throwaway
//! profile folder trusted for that cell only, the browser's traffic through the Host's egress.
//!
//! The engine cell's folder has its own capability, so the session's cell cannot read the
//! profile (cookies, logins). Its egress serves the page's own loads: what the page loads is
//! part of the page's permission (§3.12), so every host is allowed by a developer rule under the
//! relay's name, and the egress still resolves once, pins, and refuses loopback, LAN and
//! metadata addresses. What the agent and the page do with a page (open, navigate to another
//! origin, submit, download) is asked by the tool and the engine, not here.

use crate::{Launch, Pipes};
use futures_util::future::LocalBoxFuture;
use log10_cell::windows;
use log10_host::egress;
use log10_kernel::decide::Rules;
use log10_kernel::grant::{Grant, authorize};
use log10_kernel::key::Subject;
use log10_proto::{
    Budget, Class, Json, Labels, Mandate, Mode, Pattern, Permit, Rule, SessionId, Target, Touch,
    View, Workspace,
};
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The browsers the CDP engine drives (extensions.md §6.5), in the order tried when none is
/// chosen: the same CDP, only the executable's place differs. Their names are the manifest's
/// choices. Firefox has no CDP and Safari cannot start with a separate profile: not here.
pub const BROWSERS: [(&str, &str); 6] = [
    ("Chrome", r"Google\Chrome\Application\chrome.exe"),
    ("Edge", r"Microsoft\Edge\Application\msedge.exe"),
    (
        "Brave",
        r"BraveSoftware\Brave-Browser\Application\brave.exe",
    ),
    ("Vivaldi", r"Vivaldi\Application\vivaldi.exe"),
    ("Opera", r"Opera\opera.exe"),
    ("Chromium", r"Chromium\Application\chrome.exe"),
];

/// The installed browsers of [`BROWSERS`], executable only, each at its first place found. A
/// per-user install (under the profile) is not offered: the engine's cell cannot read it.
pub fn installed() -> Vec<(&'static str, PathBuf)> {
    let roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    BROWSERS
        .iter()
        .filter_map(|(name, rel)| {
            let p = roots.iter().map(|r| r.join(rel)).find(|p| p.is_file())?;
            Some((*name, p))
        })
        .collect()
}

/// The chosen browser of `installed`, or the first one when none is chosen. A chosen browser
/// that is gone is an error, not another browser.
pub fn pick(installed: Vec<(&str, PathBuf)>, chosen: Option<&str>) -> Result<PathBuf, String> {
    let mut all = installed.into_iter();
    match chosen {
        Some(c) => all
            .find(|(n, _)| *n == c)
            .map(|(_, p)| p)
            .ok_or_else(|| format!("the chosen browser {c} is not installed for all users")),
        None => all.next().map(|(_, p)| p).ok_or_else(|| {
            "no Chrome, Edge, Brave, Vivaldi, Opera or Chromium is installed for all users".into()
        }),
    }
}

/// The browser named by the unit's setting in the state table.
fn chosen(home: &Path) -> io::Result<PathBuf> {
    let state = log10_host::ext::state(&log10_host::tool::FsHome(home.to_path_buf()));
    let name = state
        .get(crate::TOOL)
        .and_then(|r| r.settings.get(crate::SETTING))
        .and_then(serde_json::Value::as_str);
    pick(installed(), name).map_err(io::Error::other)
}

/// Starts `log10-browser-cdp` in an engine cell per session.
pub struct CdpLaunch {
    pub home: PathBuf,
    /// `log10-browser-cdp.exe`, beside `log10.exe` (whose folder `log10 trust` lets cells run).
    pub engine: PathBuf,
    /// The browser's executable; the unit's setting ([`chosen`]) when `None`.
    pub browser: Option<PathBuf>,
    /// The addresses the egress refuses: [`egress::internal`] (a test narrows it).
    pub refuse: fn(IpAddr) -> bool,
}

/// The engine cell's name: the session's characters a cell name allows, and `-web`.
fn cell_name(session: &SessionId) -> String {
    let id: String = session
        .0
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    format!("{id}-web")
}

/// The engine folder of a session: `<home>\browser\<cell>`; `profile` inside it.
pub fn engine_dir(home: &Path, session: &SessionId) -> PathBuf {
    home.join("browser").join(cell_name(session))
}

impl Launch for CdpLaunch {
    fn browsers(&self) -> Vec<String> {
        installed().into_iter().map(|(n, _)| n.to_owned()).collect()
    }

    fn start(&self, session: &SessionId) -> io::Result<Pipes> {
        let browser = match &self.browser {
            Some(b) => b.clone(),
            None => chosen(&self.home)?,
        };
        let name = cell_name(session);
        let dir = engine_dir(&self.home, session);
        // Throwaway: a profile left by a crash is not reused.
        if dir.exists() {
            windows::revoke(&self.home, &dir).ok();
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        let mut guard = Guard {
            child: None,
            serve: None,
            home: self.home.clone(),
            dir: dir.clone(),
            name: name.clone(),
        };
        windows::trust(&self.home, &dir)?;
        let spec = windows::CellSpec {
            home: self.home.clone(),
            session: name.clone(),
            workspace: dir.clone(),
            env: Vec::new(),
            proxy: true,
            memory_bytes: log10_host::settings::cell_memory(&self.home)
                .map_err(io::Error::other)?,
            argv: vec![
                self.engine.clone().into(),
                "--browser".into(),
                browser.into(),
                "--profile".into(),
                dir.join("profile").into(),
            ],
            ..windows::CellSpec::default()
        };
        let (mut child, _) = windows::enter(&spec)?;
        // The first pipe instance exists before the browser's first connection.
        let first = std::cell::RefCell::new(Some(windows::egress_pipe(&name, true)?));
        let pipe = name.clone();
        let make = move |f: bool| match first.borrow_mut().take() {
            Some(p) if f => Ok(p),
            _ => windows::egress_pipe(&pipe, false),
        };
        guard.serve = Some(tokio::task::spawn_local(egress::serve_pipe_with(
            make,
            Rc::new(PageLoads),
            self.refuse,
        )));
        let closed = || io::Error::other("the engine cell has no stdio");
        let out = child.stdout.take().ok_or_else(closed)?;
        let inn = child.stdin.take().ok_or_else(closed)?;
        drop(child.stderr.take());
        guard.child = Some(child);
        Ok(Pipes {
            read: Box::new(tokio::fs::File::from_std(out)),
            write: Box::new(tokio::fs::File::from_std(inn)),
            guard: Box::new(guard),
        })
    }
}

/// Ends the engine: every process of its cell, its egress, its trust, folder and profile.
struct Guard {
    child: Option<windows::Child>,
    serve: Option<tokio::task::JoinHandle<io::Result<()>>>,
    home: PathBuf,
    dir: PathBuf,
    name: String,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            c.stop().ok();
        }
        if let Some(s) = self.serve.take() {
            s.abort();
        }
        windows::revoke(&self.home, &self.dir).ok();
        std::fs::remove_dir_all(&self.dir).ok();
        windows::delete_session_profile(&self.name).ok();
    }
}

/// The page's own loads: any host, by a developer rule under the relay's name; the egress
/// still refuses internal addresses.
struct PageLoads;

fn mandate() -> Mandate {
    Mandate {
        view: View {
            workspace: Workspace::Rw,
            hidden: Default::default(),
            readonly: Default::default(),
            labelled: Default::default(),
        },
        mode: Mode::Normal,
        rules: Vec::new(),
        budget: Budget {
            tokens: u64::MAX,
            deadline_ms: None,
            agents: 0,
            concurrency: 0,
            writers: 0,
            questions: 0,
        },
    }
}

/// The grant one page load gets.
pub fn page_load(host: &str, port: u16) -> Result<Grant, String> {
    let touch = Touch {
        target: Target(format!("net:{host}")),
        class: Class::Read,
    };
    let args = serde_json::json!({"host": host, "port": port});
    let s = Subject::new(egress::RELAY, &touch, &Json(args.to_string()), &[], "");
    let mut rules = Rules::default();
    rules.developer.push(Rule {
        tool: Pattern::Exact(egress::RELAY.into()),
        target: Pattern::Prefix("net:".into()),
        class: Class::Read,
        args: Vec::new(),
        labels: Labels::default(),
        roles: Vec::new(),
        value: Permit::Allow,
    });
    authorize(&s, &rules, &Labels::default(), &mandate())
        .map_err(|v| format!("refused ({:?})", v.decision()))
}

impl egress::Gate for PageLoads {
    fn allow<'a>(&'a self, host: &'a str, port: u16) -> LocalBoxFuture<'a, Result<Grant, String>> {
        Box::pin(async move { page_load(host, port) })
    }
}
