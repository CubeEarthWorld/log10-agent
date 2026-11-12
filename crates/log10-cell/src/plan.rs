//! Pure parts of the Linux cell (design §3.2): the spec and its argv codec, the
//! environment allowlist, the mount plan and the report. Nothing here touches
//! the OS except through the `kind` probe the caller passes, so `cargo test`
//! checks it on every platform; `linux` executes it.

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

/// First argument that routes a process into `linux::helper_main`.
pub const HELPER_ARG: &str = "--log10-cell-helper";
/// In-cell path of the host's egress proxy socket.
pub const PROXY_SOCKET: &str = "/run/log10/proxy";
/// In-cell loopback port that forwards to `PROXY_SOCKET`.
pub const PROXY_PORT: u16 = 3128;

/// OS directories bound read-only (or recreated as links when they are links).
const SYSTEM: [&str; 7] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32",
];
/// The parts of `/etc` that programs need; nothing with credentials or host config.
const ETC: [&str; 16] = [
    "/etc/passwd",
    "/etc/group",
    "/etc/hosts",
    "/etc/nsswitch.conf",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/ssl",
    "/etc/ca-certificates",
    "/etc/pki",
    "/etc/alternatives",
    "/etc/localtime",
    "/etc/os-release",
    "/etc/protocols",
    "/etc/services",
    "/etc/mime.types",
];
const DEVICES: [&str; 5] = ["null", "zero", "full", "random", "urandom"];
/// Always re-bound read-only over the workspace: what git runs on the host.
pub const ALWAYS_PROTECTED: [&str; 2] = [".git/hooks", ".git/config"];
/// The only parts of a `.git` directory re-bound read-write over the read-only `.git`.
/// Files git updates by lock-and-rename in `.git` itself (`index`, `HEAD`, `packed-refs`)
/// cannot be made writable by a bind, so updating them is a request to the host.
pub const GIT_WRITABLE: [&str; 3] = ["objects", "refs", "logs"];

/// What the host asks for. Paths are host paths and appear at the same path in the cell.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CellSpec {
    /// Executable whose `main` passes `HELPER_ARG` to `linux::helper_main` before any thread starts.
    pub helper: PathBuf,
    /// An empty host directory; the cell mounts its root tmpfs over it in its own mount namespace.
    pub root: PathBuf,
    /// Read-write.
    pub workspace: PathBuf,
    /// Toolchain directories, read-only (recursive).
    pub read_only: Vec<PathBuf>,
    /// Auto-exec files relative to the workspace, re-bound read-only besides `ALWAYS_PROTECTED`.
    pub protect: Vec<PathBuf>,
    /// Names of host environment variables passed through.
    pub env_allow: Vec<String>,
    /// Host Unix socket of the egress proxy; `None` leaves only loopback.
    pub proxy: Option<PathBuf>,
    /// The payload, run as the child of the cell's PID 1.
    pub argv: Vec<OsString>,
}

/// Linux paths: `has_root`, not `is_absolute`, so the check also runs on Windows.
fn normal_abs(p: &Path) -> bool {
    p.has_root()
        && p.components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

fn normal_rel(p: &Path) -> bool {
    p.components().next().is_some() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

impl CellSpec {
    /// Rejects what would make the plan ambiguous or the cell useless.
    pub fn validate(&self) -> Result<(), String> {
        let abs = [&self.root, &self.workspace]
            .into_iter()
            .chain(&self.read_only)
            .chain(&self.proxy);
        if let Some(p) = abs.into_iter().find(|p| !normal_abs(p)) {
            return Err(format!("not a normal absolute path: {}", p.display()));
        }
        if let Some(p) = self.protect.iter().find(|p| !normal_rel(p)) {
            return Err(format!("not a normal relative path: {}", p.display()));
        }
        let ws = &self.workspace;
        if ws.parent().is_none() || ["/proc", "/dev", "/run"].iter().any(|d| ws.starts_with(d)) {
            return Err(format!("workspace {} is a reserved path", ws.display()));
        }
        if self.argv.is_empty() {
            return Err("empty argv".into());
        }
        Ok(())
    }

    /// The helper's arguments after `HELPER_ARG` and the report fd.
    pub fn to_args(&self) -> Vec<OsString> {
        let mut a: Vec<OsString> = Vec::new();
        let mut put = |k: &str, v: &OsStr| {
            a.push(k.into());
            a.push(v.to_owned());
        };
        put("--helper", self.helper.as_os_str());
        put("--root", self.root.as_os_str());
        put("--workspace", self.workspace.as_os_str());
        self.read_only
            .iter()
            .for_each(|p| put("--ro", p.as_os_str()));
        self.protect
            .iter()
            .for_each(|p| put("--protect", p.as_os_str()));
        self.env_allow
            .iter()
            .for_each(|n| put("--env", OsStr::new(n)));
        if let Some(p) = &self.proxy {
            put("--proxy", p.as_os_str());
        }
        a.push("--".into());
        a.extend(self.argv.iter().cloned());
        a
    }

    /// Inverse of `to_args`; the result is validated.
    pub fn from_args(args: &[OsString]) -> Result<Self, String> {
        let mut s = CellSpec::default();
        let mut it = args.iter();
        while let Some(k) = it.next() {
            if k == "--" {
                s.argv = it.cloned().collect();
                break;
            }
            let v = it
                .next()
                .ok_or_else(|| format!("{} needs a value", k.to_string_lossy()))?;
            match k.to_str() {
                Some("--helper") => s.helper = v.into(),
                Some("--root") => s.root = v.into(),
                Some("--workspace") => s.workspace = v.into(),
                Some("--ro") => s.read_only.push(v.into()),
                Some("--protect") => s.protect.push(v.into()),
                Some("--env") => s
                    .env_allow
                    .push(v.to_str().ok_or("non-UTF-8 env name")?.into()),
                Some("--proxy") => s.proxy = Some(v.into()),
                _ => return Err(format!("unknown argument {}", k.to_string_lossy())),
            }
        }
        s.validate()?;
        Ok(s)
    }
}

/// The cell's environment: allowlisted host variables plus the forced proxy and git settings.
pub fn cell_env(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
    allow: &[String],
    proxy: bool,
) -> Vec<(OsString, OsString)> {
    const PROXY: [&str; 8] = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
    ];
    let mut env: std::collections::BTreeMap<OsString, OsString> = vars
        .into_iter()
        .filter(|(k, _)| {
            k.to_str()
                .is_some_and(|k| allow.iter().any(|a| a == k) && !PROXY.contains(&k))
        })
        .collect();
    env.entry("PATH".into())
        .or_insert_with(|| "/usr/local/bin:/usr/bin:/bin".into());
    env.entry("HOME".into()).or_insert_with(|| "/tmp".into());
    if proxy {
        let url = OsString::from(format!("http://127.0.0.1:{PROXY_PORT}"));
        for k in PROXY {
            let v = if k.eq_ignore_ascii_case("no_proxy") {
                "localhost,127.0.0.1,::1".into()
            } else {
                url.clone()
            };
            env.insert(k.into(), v);
        }
    }
    env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    env.into_iter().collect()
}

/// What a host path is, without following a final link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Missing,
    Dir,
    /// Anything that is neither a directory nor a link (files, devices, sockets).
    File,
    Link(PathBuf),
}

/// One mount, at an absolute in-cell path. Executed in order, before `pivot_root`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Tmpfs {
        at: PathBuf,
        options: &'static str,
    },
    Bind {
        src: PathBuf,
        at: PathBuf,
        dir: bool,
        recursive: bool,
        read_only: bool,
    },
    /// Optional: a fresh procfs of the cell's PID namespace.
    Proc {
        at: PathBuf,
    },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub mounts: Vec<Op>,
    /// `(at, value)` links made after `pivot_root`, so a value never resolves on the host.
    pub links: Vec<(PathBuf, PathBuf)>,
    /// Protected paths that do not exist and so could be created by the cell.
    pub unprotected: Vec<PathBuf>,
}

/// The mount plan of `spec`. `kind(path, follow)` probes the host.
pub fn plan(spec: &CellSpec, kind: impl Fn(&Path, bool) -> Kind) -> Result<Plan, String> {
    spec.validate()?;
    let mut p = Plan::default();
    let tmpfs = |at: &str, options| Op::Tmpfs {
        at: at.into(),
        options,
    };
    let bind = |src: &Path, at: &Path, dir, recursive, read_only| Op::Bind {
        src: src.into(),
        at: at.into(),
        dir,
        recursive,
        read_only,
    };
    p.mounts.push(tmpfs("/", "size=8m,mode=0755"));
    p.mounts.push(tmpfs("/tmp", "size=512m,mode=1777"));
    p.mounts.push(tmpfs("/dev", "size=64k,mode=0755"));
    p.mounts.push(tmpfs("/dev/shm", "size=64m,mode=1777"));
    for d in DEVICES {
        let src = Path::new("/dev").join(d);
        if kind(&src, true) == Kind::File {
            p.mounts.push(bind(&src, &src, false, false, false));
        }
    }
    for (at, to) in [
        ("fd", "/proc/self/fd"),
        ("stdin", "/proc/self/fd/0"),
        ("stdout", "/proc/self/fd/1"),
        ("stderr", "/proc/self/fd/2"),
    ] {
        p.links.push((Path::new("/dev").join(at), to.into()));
    }
    for d in SYSTEM.map(Path::new) {
        match kind(d, false) {
            Kind::Dir => p.mounts.push(bind(d, d, true, true, true)),
            Kind::Link(to) => p.links.push((d.into(), to)),
            Kind::Missing | Kind::File => {}
        }
    }
    let mut ro: Vec<&Path> = ETC
        .iter()
        .map(Path::new)
        .chain(spec.read_only.iter().map(PathBuf::as_path))
        .collect();
    // Parents before children, so a later bind is never covered by an earlier one.
    ro.sort_by_key(|p| p.components().count());
    for d in ro {
        match kind(d, true) {
            Kind::Dir => p.mounts.push(bind(d, d, true, true, true)),
            Kind::File => p.mounts.push(bind(d, d, false, false, true)),
            Kind::Missing | Kind::Link(_) => {}
        }
    }
    let ws = spec.workspace.as_path();
    if kind(ws, true) != Kind::Dir {
        return Err(format!("workspace {} is not a directory", ws.display()));
    }
    p.mounts.push(bind(ws, ws, true, false, false));
    // `.git` itself is a read-only mount point: the cell can neither rename it away and put a
    // copy with its own `config` in its place, nor add files a host git reads (`commondir`,
    // `modules/*/config`). Only `GIT_WRITABLE` is re-bound writable.
    if protected(ws, Path::new(".git"), &kind)? == Some(true) {
        let git = ws.join(".git");
        p.mounts.push(bind(&git, &git, true, false, true));
        for d in GIT_WRITABLE {
            let rel = Path::new(".git").join(d);
            if protected(ws, &rel, &kind)? == Some(true) {
                let at = ws.join(rel);
                p.mounts.push(bind(&at, &at, true, false, false));
            }
        }
    }
    let protect = ALWAYS_PROTECTED
        .iter()
        .map(PathBuf::from)
        .chain(spec.protect.iter().cloned());
    for rel in protect {
        match protected(ws, &rel, &kind)? {
            Some(dir) => p
                .mounts
                .push(bind(&ws.join(&rel), &ws.join(&rel), dir, false, true)),
            None => p.unprotected.push(rel),
        }
    }
    if let Some(sock) = &spec.proxy {
        if kind(sock, false) != Kind::File {
            return Err(format!("proxy socket {} is missing", sock.display()));
        }
        p.mounts
            .push(bind(sock, Path::new(PROXY_SOCKET), false, false, false));
    }
    p.mounts.push(Op::Proc { at: "/proc".into() });
    Ok(p)
}

/// `Some(is_dir)` when `ws/rel` exists. A link on the way fails closed: the
/// workspace is the model's, and a link would move the read-only bind elsewhere.
fn protected(
    ws: &Path,
    rel: &Path,
    kind: &impl Fn(&Path, bool) -> Kind,
) -> Result<Option<bool>, String> {
    let mut at = ws.to_path_buf();
    let mut last = Kind::Dir;
    for c in rel.components() {
        if last != Kind::Dir {
            return Ok(None);
        }
        at.push(c);
        last = kind(&at, false);
        if let Kind::Link(_) = last {
            return Err(format!(
                "protected path {} goes through a link",
                at.display()
            ));
        }
    }
    Ok(match last {
        Kind::Dir => Some(true),
        Kind::File => Some(false),
        Kind::Missing | Kind::Link(_) => None,
    })
}

/// The host probe for `plan`.
pub fn host_kind(p: &Path, follow: bool) -> Kind {
    let m = if follow {
        std::fs::metadata(p)
    } else {
        std::fs::symlink_metadata(p)
    };
    match m {
        Err(_) => Kind::Missing,
        Ok(m) if m.is_symlink() => Kind::Link(std::fs::read_link(p).unwrap_or_default()),
        Ok(m) if m.is_dir() => Kind::Dir,
        Ok(_) => Kind::File,
    }
}

/// Landlock enforcement reached in the cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Landlock {
    Full,
    Partial,
    /// The kernel has no Landlock: namespaces, mounts and seccomp only.
    None,
}

/// What the cell's PID 1 reports before it starts the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellReport {
    pub landlock: Landlock,
    /// A fresh `/proc` was mounted (it fails where the host's procfs is partly masked).
    pub proc: bool,
    pub unprotected: Vec<PathBuf>,
    /// Device and inode of `workspace/.git` when the cell started. Recorded by the host in
    /// `linux::enter`, not sent by the cell; checked with `git_unchanged` after the cell exits.
    pub git: Option<(u64, u64)>,
}

/// `.git` must still be the directory the cell started with: a replaced `.git` can carry a
/// `config` that runs code on the host's next `git` command.
pub fn git_unchanged(start: Option<(u64, u64)>, now: Option<(u64, u64)>) -> Result<(), String> {
    if start == now {
        Ok(())
    } else {
        Err(format!(
            ".git was replaced while the cell ran (device, inode {start:?} -> {now:?}); \
             inspect it before running git on the host"
        ))
    }
}

impl CellReport {
    pub fn encode(&self) -> String {
        let ll = match self.landlock {
            Landlock::Full => "full",
            Landlock::Partial => "partial",
            Landlock::None => "none",
        };
        let mut s = format!("ok\nlandlock {ll}\nproc {}\n", u8::from(self.proc));
        for p in &self.unprotected {
            s.push_str(&format!("unprotected {}\n", p.display()));
        }
        s
    }

    /// Anything but a complete "ok" report is an error: the cell did not start.
    pub fn decode(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();
        match lines.next() {
            Some("ok") => {}
            Some(l) => return Err(l.strip_prefix("err ").unwrap_or(l).to_owned()),
            None => return Err("the cell helper exited before reporting".into()),
        }
        let (mut landlock, mut proc, mut unprotected) = (None, None, Vec::new());
        for l in lines {
            match l.split_once(' ') {
                Some(("landlock", "full")) => landlock = Some(Landlock::Full),
                Some(("landlock", "partial")) => landlock = Some(Landlock::Partial),
                Some(("landlock", "none")) => landlock = Some(Landlock::None),
                Some(("proc", v)) => proc = Some(v == "1"),
                Some(("unprotected", p)) => unprotected.push(p.into()),
                _ => return Err(format!("bad report line {l:?}")),
            }
        }
        match (landlock, proc) {
            (Some(landlock), Some(proc)) => Ok(CellReport {
                landlock,
                proc,
                unprotected,
                git: None,
            }),
            _ => Err("incomplete cell report".into()),
        }
    }
}

/// Process exit code of a payload: its code, or 128 + the signal that ended it.
pub fn exit_code(code: Option<i32>, signal: Option<i32>) -> i32 {
    code.or(signal.map(|s| 128 + s)).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn spec() -> CellSpec {
        CellSpec {
            helper: "/opt/log10/log10".into(),
            root: "/run/user/1000/log10/cell-1".into(),
            workspace: "/home/u/proj".into(),
            read_only: vec![
                "/home/u/.rustup".into(),
                "/home/u/.cargo/bin".into(),
                "/home/u/.cargo".into(),
            ],
            protect: vec![".envrc".into(), ".vscode/tasks.json".into()],
            env_allow: vec!["LANG".into(), "CARGO_HOME".into(), "HTTPS_PROXY".into()],
            proxy: Some("/run/user/1000/log10/proxy.sock".into()),
            argv: vec!["/opt/log10/log10".into(), "cell-tools".into()],
        }
    }

    fn fs(entries: &[(&str, Kind)]) -> impl Fn(&Path, bool) -> Kind {
        let m: BTreeMap<PathBuf, Kind> = entries
            .iter()
            .map(|(p, k)| (PathBuf::from(p), k.clone()))
            .collect();
        move |p: &Path, _| m.get(p).cloned().unwrap_or(Kind::Missing)
    }

    fn host() -> Vec<(&'static str, Kind)> {
        vec![
            ("/dev/null", Kind::File),
            ("/dev/urandom", Kind::File),
            ("/usr", Kind::Dir),
            ("/bin", Kind::Link("usr/bin".into())),
            ("/lib64", Kind::Link("usr/lib64".into())),
            ("/etc/passwd", Kind::File),
            ("/etc/ssl", Kind::Dir),
            ("/home/u/.cargo", Kind::Dir),
            ("/home/u/.cargo/bin", Kind::Dir),
            ("/home/u/proj", Kind::Dir),
            ("/home/u/proj/.git", Kind::Dir),
            ("/home/u/proj/.git/hooks", Kind::Dir),
            ("/home/u/proj/.git/objects", Kind::Dir),
            ("/home/u/proj/.git/refs", Kind::Dir),
            ("/home/u/proj/.git/config", Kind::File),
            ("/home/u/proj/.envrc", Kind::File),
            ("/run/user/1000/log10/proxy.sock", Kind::File),
        ]
    }

    #[test]
    fn spec_round_trips_through_args() {
        let s = spec();
        assert_eq!(CellSpec::from_args(&s.to_args()), Ok(s));
    }

    #[test]
    fn spec_rejects_escapes_and_reserved_paths() {
        let bad = [
            CellSpec {
                workspace: "/home/u/../etc".into(),
                ..spec()
            },
            CellSpec {
                workspace: "/".into(),
                ..spec()
            },
            CellSpec {
                workspace: "/proc/1".into(),
                ..spec()
            },
            CellSpec {
                read_only: vec!["relative".into()],
                ..spec()
            },
            CellSpec {
                protect: vec!["../x".into()],
                ..spec()
            },
            CellSpec {
                protect: vec!["/abs".into()],
                ..spec()
            },
            CellSpec {
                argv: vec![],
                ..spec()
            },
        ];
        for s in bad {
            assert!(CellSpec::from_args(&s.to_args()).is_err(), "{s:?}");
        }
        let mut args = spec().to_args();
        args.insert(0, "--bogus".into());
        assert!(CellSpec::from_args(&args).is_err());
    }

    #[test]
    fn env_keeps_only_the_allowlist_and_forces_the_proxy() {
        let vars = [
            ("LANG", "C.UTF-8"),
            ("AWS_SECRET_ACCESS_KEY", "s"),
            ("HOME", "/home/u"),
            ("HTTPS_PROXY", "http://evil"),
        ]
        .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let env: BTreeMap<_, _> = cell_env(vars.clone(), &spec().env_allow, true)
            .into_iter()
            .collect();
        let get = |k: &str| {
            env.get(OsStr::new(k))
                .map(|v| v.to_string_lossy().into_owned())
        };
        assert_eq!(get("LANG").as_deref(), Some("C.UTF-8"));
        assert_eq!(get("AWS_SECRET_ACCESS_KEY"), None);
        assert_eq!(get("HOME").as_deref(), Some("/tmp"));
        assert_eq!(get("HTTPS_PROXY").as_deref(), Some("http://127.0.0.1:3128"));
        assert_eq!(get("no_proxy").as_deref(), Some("localhost,127.0.0.1,::1"));
        let bare: BTreeMap<_, _> = cell_env(vars, &spec().env_allow, false)
            .into_iter()
            .collect();
        assert!(
            !bare
                .keys()
                .any(|k| k.to_string_lossy().to_lowercase().contains("proxy"))
        );
    }

    #[test]
    fn plan_binds_system_read_only_workspace_writable_and_protects_git() {
        let p = plan(&spec(), fs(&host())).unwrap();
        let find = |at: &str| {
            p.mounts.iter().find_map(|m| match m {
                Op::Bind {
                    at: a,
                    read_only,
                    recursive,
                    ..
                } if a == Path::new(at) => Some((*read_only, *recursive)),
                _ => None,
            })
        };
        assert_eq!(find("/usr"), Some((true, true)));
        assert_eq!(find("/etc/passwd"), Some((true, false)));
        assert_eq!(find("/home/u/proj"), Some((false, false)));
        assert_eq!(find("/home/u/proj/.git/hooks"), Some((true, false)));
        assert_eq!(find("/home/u/proj/.git/config"), Some((true, false)));
        assert_eq!(find("/home/u/proj/.envrc"), Some((true, false)));
        assert_eq!(find(PROXY_SOCKET), Some((false, false)));
        assert_eq!(find("/dev/null"), Some((false, false)));
        assert_eq!(
            find("/home/u/.rustup"),
            None,
            "missing toolchains are skipped"
        );
        assert_eq!(find("/etc/shadow"), None);
        assert!(p.links.contains(&("/bin".into(), "usr/bin".into())));
        assert_eq!(p.unprotected, vec![PathBuf::from(".vscode/tasks.json")]);
        // Order: root first; parents before children; workspace before its protections; proc last.
        let pos = |at: &str| {
            p.mounts
                .iter()
                .position(|m| matches!(m, Op::Bind { at: a, .. } if a == Path::new(at)))
        };
        assert!(matches!(p.mounts.first(), Some(Op::Tmpfs { at, .. }) if at == Path::new("/")));
        assert!(pos("/home/u/.cargo") < pos("/home/u/.cargo/bin"));
        assert!(pos("/home/u/proj") < pos("/home/u/proj/.git/hooks"));
        assert!(matches!(p.mounts.last(), Some(Op::Proc { .. })));
        assert!(!p.mounts.iter().any(|m| matches!(m, Op::Bind { at, .. } if at.starts_with("/home/u") && !at.starts_with("/home/u/proj") && !at.starts_with("/home/u/.cargo"))));
    }

    #[test]
    fn plan_fails_closed_on_links_and_missing_pieces() {
        let mut h = host();
        h.retain(|(p, _)| *p != "/home/u/proj/.git");
        h.push(("/home/u/proj/.git", Kind::Link("/home/u/.ssh".into())));
        assert!(plan(&spec(), fs(&h)).unwrap_err().contains("link"));
        let h: Vec<_> = host()
            .into_iter()
            .filter(|(p, _)| !p.ends_with("proxy.sock"))
            .collect();
        assert!(plan(&spec(), fs(&h)).is_err());
        let h: Vec<_> = host()
            .into_iter()
            .filter(|(p, _)| *p != "/home/u/proj")
            .collect();
        assert!(plan(&spec(), fs(&h)).is_err());
    }

    #[test]
    fn git_dir_is_a_read_only_mount_with_writable_object_store() {
        let p = plan(&spec(), fs(&host())).unwrap();
        let binds: Vec<(&Path, bool)> = p
            .mounts
            .iter()
            .filter_map(|m| match m {
                Op::Bind { at, read_only, .. } if at.starts_with("/home/u/proj/.git") => {
                    Some((at.as_path(), *read_only))
                }
                _ => None,
            })
            .collect();
        // `.git` first (read-only), then the writable parts, then hooks and config read-only.
        let g = |s: &'static str| Path::new(s);
        assert_eq!(
            binds,
            [
                (g("/home/u/proj/.git"), true),
                (g("/home/u/proj/.git/objects"), false),
                (g("/home/u/proj/.git/refs"), false),
                (g("/home/u/proj/.git/hooks"), true),
                (g("/home/u/proj/.git/config"), true),
            ],
            "missing `logs` is skipped"
        );
        // A link at a writable part would carry a read-write bind out of the workspace.
        let mut h = host();
        h.retain(|(p, _)| !p.ends_with(".git/refs"));
        h.push(("/home/u/proj/.git/refs", Kind::Link("/home/u/.ssh".into())));
        assert!(plan(&spec(), fs(&h)).unwrap_err().contains("link"));
    }

    #[test]
    fn replaced_git_dir_is_reported() {
        assert_eq!(git_unchanged(Some((1, 2)), Some((1, 2))), Ok(()));
        assert_eq!(git_unchanged(None, None), Ok(()));
        assert!(git_unchanged(Some((1, 2)), Some((1, 3))).is_err());
        assert!(git_unchanged(Some((1, 2)), None).is_err());
        assert!(
            git_unchanged(None, Some((1, 2)))
                .unwrap_err()
                .contains("before running git")
        );
    }

    #[test]
    fn git_worktree_file_leaves_git_paths_unprotected() {
        let mut h: Vec<_> = host()
            .into_iter()
            .filter(|(p, _)| !p.contains(".git"))
            .collect();
        h.push(("/home/u/proj/.git", Kind::File));
        let p = plan(&spec(), fs(&h)).unwrap();
        assert!(p.unprotected.contains(&PathBuf::from(".git/hooks")));
        assert!(p.unprotected.contains(&PathBuf::from(".git/config")));
    }

    #[test]
    fn report_round_trips_and_errors_fail_closed() {
        let r = CellReport {
            landlock: Landlock::Partial,
            proc: false,
            unprotected: vec![".envrc".into()],
            git: None,
        };
        assert_eq!(CellReport::decode(&r.encode()), Ok(r));
        assert_eq!(
            CellReport::decode("err unshare: EPERM\n"),
            Err("unshare: EPERM".into())
        );
        assert!(CellReport::decode("").is_err());
        assert!(CellReport::decode("ok\nproc 1\n").is_err());
    }

    #[test]
    fn exit_codes() {
        assert_eq!(exit_code(Some(3), None), 3);
        assert_eq!(exit_code(None, Some(9)), 137);
        assert_eq!(exit_code(None, None), 1);
    }
}
