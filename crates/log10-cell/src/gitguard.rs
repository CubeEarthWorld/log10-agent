//! Detect-and-restore guard for the files git executes (design §3.4 "`.git` と自動実行"):
//! `config`, `config.worktree`, `commondir`, `gitdir`, `hooks/**`, and the same under `modules/**`
//! and `worktrees/*/`. Pure file functions; links are recorded, never followed.
//!
//! Only locations recorded at [`snapshot`] time (plus `root/.git`) are ever scanned, and nothing
//! outside them is ever deleted. Repositories nested in the workspace are reported, not restored.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Files up to this size keep their bytes (to restore them); larger ones keep only a hash.
const KEEP_BYTES: u64 = 1 << 20;
const MAX_DEPTH: u8 = 8;
const GIT_FILES: [&str; 4] = ["config", "config.worktree", "commondir", "gitdir"];
/// Nested-repository search: directories visited and depth below the root.
const NEST_BUDGET: u32 = 20_000;
const NEST_DEPTH: u8 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Changed,
    Removed,
    /// Could not be read at snapshot time, so it cannot be checked; never restored or deleted.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub kind: ChangeKind,
    /// In a repository nested in the workspace: reported only, never restored.
    pub nested: bool,
}

/// Proof that every process of the cell has been stopped and reaped. [`GitGuard::restore`] needs it:
/// restoring while the cell can still write lets it swap a file back in behind the restore.
#[derive(Debug)]
pub struct Stopped(());

impl Stopped {
    /// Call only after the caller's kill step has ended every process of the cell
    /// (`windows::Child::stop` does this); the token must not be forgeable outside.
    #[cfg_attr(
        not(windows),
        allow(
            dead_code,
            reason = "only the Windows stop paths make it outside tests"
        )
    )]
    pub(crate) fn confirm() -> Self {
        Self(())
    }
}

#[derive(Debug, Clone)]
struct Rec {
    hash: [u8; 32],
    len: u64,
    bytes: Option<Vec<u8>>,
    link: Option<PathBuf>,
    /// Unix permission bits (git runs only an executable hook); 0 elsewhere.
    mode: u32,
    unknown: bool,
}

impl Rec {
    fn same(&self, o: &Self) -> bool {
        self.hash == o.hash
            && self.len == o.len
            && self.link == o.link
            && self.mode == o.mode
            && match (&self.bytes, &o.bytes) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }
}

type Files = BTreeMap<PathBuf, Rec>;

#[derive(Debug, Clone, Default)]
struct State {
    files: Files,
    /// Directories scanned at the top (`.git`, or the dirs a `.git` file led to); rescanned by `check`.
    tops: Vec<PathBuf>,
    /// Every git directory scanned.
    roots: Vec<PathBuf>,
    /// `root/.git` existed.
    present: bool,
    /// Config and hooks of repositories nested in the workspace.
    nested: Files,
}

#[derive(Debug, Clone)]
pub struct GitGuard(State);

fn record_meta(p: &Path, m: &std::fs::Metadata, out: &mut Files) {
    let unknown = || Rec {
        hash: [0; 32],
        len: 0,
        bytes: None,
        link: None,
        mode: 0,
        unknown: true,
    };
    #[cfg(unix)]
    let mode = std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o7777;
    #[cfg(not(unix))]
    let mode = 0;
    let rec = if m.file_type().is_symlink() {
        Rec {
            link: Some(std::fs::read_link(p).unwrap_or_default()),
            unknown: false,
            ..unknown()
        }
    } else if m.is_file() {
        match std::fs::read(p) {
            Ok(b) => Rec {
                hash: *blake3::hash(&b).as_bytes(),
                len: b.len() as u64,
                bytes: (b.len() as u64 <= KEEP_BYTES).then_some(b),
                link: None,
                mode,
                unknown: false,
            },
            Err(_) => unknown(),
        }
    } else {
        return;
    };
    out.insert(p.to_owned(), rec);
}

fn record(p: &Path, out: &mut Files) {
    let Ok(m) = std::fs::symlink_metadata(p) else {
        return;
    };
    record_meta(p, &m, out);
}

fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

fn dir_entries(p: &Path) -> Vec<(PathBuf, bool)> {
    let Ok(rd) = std::fs::read_dir(p) else {
        return Vec::new();
    };
    rd.filter_map(|e| {
        let e = e.ok()?;
        let is_dir = e
            .file_type()
            .ok()
            .is_some_and(|ft| ft.is_dir() && !ft.is_symlink());
        Some((e.path(), is_dir))
    })
    .collect()
}

fn walk(dir: &Path, depth: u8, out: &mut Files) {
    for (p, is_dir) in dir_entries(dir) {
        if is_dir {
            if depth < MAX_DEPTH {
                walk(&p, depth + 1, out);
            }
        } else {
            record(&p, out);
        }
    }
}

/// Git directories below `dir` (`modules`, `worktrees`): a directory with `HEAD` is one, any
/// other is a grouping directory (a submodule named `a/b`).
fn scan_children(dir: &Path, depth: u8, st: &mut State) {
    for (c, is_dir) in dir_entries(dir) {
        if !is_dir {
            record(&c, &mut st.files);
        } else if c.join("HEAD").is_file() {
            scan(&c, depth + 1, st);
        } else if depth < MAX_DEPTH {
            scan_children(&c, depth + 1, st);
        }
    }
}

fn scan(dir: &Path, depth: u8, st: &mut State) {
    if depth > MAX_DEPTH || st.roots.iter().any(|r| r == dir) {
        return;
    }
    st.roots.push(dir.to_owned());
    for n in GIT_FILES {
        record(&dir.join(n), &mut st.files);
    }
    if is_real_dir(&dir.join("hooks")) {
        walk(&dir.join("hooks"), 0, &mut st.files);
    }
    for sub in ["modules", "worktrees"] {
        if is_real_dir(&dir.join(sub)) {
            scan_children(&dir.join(sub), depth, st);
        }
    }
}

/// `config` and `hooks/**` of every repository nested below `dir`.
fn find_nested(dir: &Path, depth: u8, budget: &mut u32, out: &mut Files) {
    for (c, is_dir) in dir_entries(dir) {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        if !is_dir {
            continue;
        }
        let name = c.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if [".git", "node_modules", "target"].contains(&name) {
            continue;
        }
        let dot = c.join(".git");
        if let Ok(m) = std::fs::symlink_metadata(&dot) {
            if m.is_dir() {
                record(&dot.join("config"), out);
                let hooks = dot.join("hooks");
                if is_real_dir(&hooks) {
                    walk(&hooks, 0, out);
                }
            } else {
                record_meta(&dot, &m, out);
            }
        }
        if depth < NEST_DEPTH {
            find_nested(&c, depth + 1, budget, out);
        }
    }
}

/// The current state. With `prev`, only the directories it recorded (and `root/.git`) are scanned;
/// without it (a snapshot), a `.git` file's `gitdir:` is followed: to that directory and, when it
/// lies inside the common dir it names, to the common dir.
fn read_state(root: &Path, prev: Option<&State>, include_nested: bool) -> State {
    let mut st = State::default();
    if include_nested {
        find_nested(root, 0, &mut { NEST_BUDGET }, &mut st.nested);
    }
    let dot = root.join(".git");
    let Ok(m) = std::fs::symlink_metadata(&dot) else {
        return st;
    };
    st.present = true;
    let mut tops = Vec::new();
    if m.is_dir() {
        tops.push(dot);
    } else {
        record(&dot, &mut st.files);
        if prev.is_none() {
            tops = gitdir_tops(root, &dot);
        }
    }
    if let Some(p) = prev {
        for t in &p.tops {
            if !tops.contains(t) {
                tops.push(t.clone());
            }
        }
    }
    for t in &tops {
        scan(t, 0, &mut st);
    }
    st.tops = tops;
    st
}

fn gitdir_tops(root: &Path, dot: &Path) -> Vec<PathBuf> {
    let Some(g) = std::fs::read_to_string(dot)
        .ok()
        .and_then(|t| {
            t.trim()
                .strip_prefix("gitdir:")
                .map(|p| root.join(p.trim()))
        })
        .and_then(|g| std::fs::canonicalize(g).ok())
    else {
        return Vec::new();
    };
    let common = std::fs::read_to_string(g.join("commondir"))
        .ok()
        .and_then(|c| std::fs::canonicalize(g.join(c.trim())).ok())
        .filter(|c| g.starts_with(c));
    let mut v = vec![g];
    v.extend(common);
    v
}

/// Records the git-executed files of the repository at `root`.
pub fn snapshot(root: &Path) -> GitGuard {
    GitGuard(read_state(root, None, true))
}

/// `git` for the host's own use in `root` (design §3.4): hooks and fsmonitor off, no optional
/// locks, system and global config unread. Git cannot skip the repository's own config, so the
/// caller runs [`GitGuard::check`] (and restores) right before: the config git reads is then the
/// one recorded at session start, never one the cell wrote.
pub fn host_git(root: &Path) -> std::process::Command {
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut c = std::process::Command::new("git");
    c.current_dir(root)
        .arg("-c")
        .arg(format!("core.hooksPath={null}"))
        .args(["-c", "core.fsmonitor=false", "--no-optional-locks"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null);
    c
}

fn diff(old: &Files, new: &Files, nested: bool, out: &mut Vec<Change>) {
    let mut push = |p: &Path, kind| {
        out.push(Change {
            path: p.to_owned(),
            kind,
            nested,
        });
    };
    for (p, r) in old {
        match new.get(p) {
            _ if r.unknown => push(p, ChangeKind::Unknown),
            None => push(p, ChangeKind::Removed),
            Some(n) if n.unknown || !r.same(n) => push(p, ChangeKind::Changed),
            Some(_) => {}
        }
    }
    for p in new.keys().filter(|p| !old.contains_key(*p)) {
        push(p, ChangeKind::Added);
    }
}

impl GitGuard {
    fn check_inner(&self, root: &Path, include_nested: bool) -> Vec<Change> {
        let now = read_state(root, Some(&self.0), include_nested);
        let mut out = Vec::new();
        if self.0.present {
            diff(&self.0.files, &now.files, false, &mut out);
        } else if now.present {
            out.push(Change {
                path: root.join(".git"),
                kind: ChangeKind::Added,
                nested: false,
            });
        }
        if include_nested {
            diff(&self.0.nested, &now.nested, true, &mut out);
        }
        out
    }

    /// What differs from the snapshot. A `.git` that did not exist then is one `Added` entry.
    pub fn check(&self, root: &Path) -> Vec<Change> {
        self.check_inner(root, true)
    }

    /// Puts the recorded files back and deletes files added inside the recorded directories;
    /// returns what it undid. Never touches `Unknown` files, nested repositories, a `.git` created
    /// since the snapshot (the host reports it) or anything outside the recorded directories.
    /// Fails, after doing the rest, for a file too large to have kept its bytes.
    ///
    /// Precondition, proved by `_stopped`: no process of the cell is running. Before each write
    /// every ancestor is still checked for a swapped-in link.
    pub fn restore(&self, root: &Path, _stopped: &Stopped) -> Result<Vec<Change>, String> {
        if !self.0.present {
            return Ok(Vec::new());
        }
        let (mut done, mut errs) = (Vec::new(), Vec::new());
        let dot = root.join(".git");
        for c in self.check_inner(root, false) {
            if c.nested || c.kind == ChangeKind::Unknown {
                continue;
            }
            let r = match (c.kind, self.0.files.get(&c.path)) {
                (ChangeKind::Added, _) => {
                    let inside =
                        c.path == dot || self.0.roots.iter().any(|r| c.path.starts_with(r));
                    if inside {
                        self.clear_ancestors(root, &c.path, false)
                            .and_then(|()| std::fs::remove_file(&c.path).map_err(|e| e.to_string()))
                    } else {
                        Ok(())
                    }
                }
                (_, Some(rec)) => self.put_back(root, &c.path, rec),
                (_, None) => Ok(()),
            };
            match r {
                Ok(()) => done.push(c),
                Err(e) => errs.push(format!("{}: {e}", c.path.display())),
            }
        }
        if errs.is_empty() {
            Ok(done)
        } else {
            Err(errs.join("; "))
        }
    }

    /// Walks `p`'s ancestors from the workspace root inward: a link or file where a directory
    /// belongs must not carry the write elsewhere. `fix` removes it; otherwise it is an error.
    fn clear_ancestors(&self, root: &Path, p: &Path, fix: bool) -> Result<(), String> {
        let mut up: Vec<&Path> = p.ancestors().skip(1).take_while(|a| *a != root).collect();
        up.reverse();
        for a in up {
            match std::fs::symlink_metadata(a) {
                Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
                Ok(m) if fix => {
                    let r = if m.is_dir() {
                        std::fs::remove_dir(a)
                    } else {
                        std::fs::remove_file(a)
                    };
                    r.or_else(|_| std::fs::remove_dir(a))
                        .map_err(|e| e.to_string())?;
                }
                Ok(_) => return Err(format!("{} is not a plain directory", a.display())),
                Err(_) => break, // below here nothing exists yet
            }
        }
        Ok(())
    }

    fn put_back(&self, root: &Path, p: &Path, rec: &Rec) -> Result<(), String> {
        let e = |e: std::io::Error| e.to_string();
        self.clear_ancestors(root, p, true)?;
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(e)?;
        }
        // Re-check after creating directories, right before the write.
        self.clear_ancestors(root, p, false)?;
        match std::fs::symlink_metadata(p) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {
                std::fs::remove_dir_all(p).map_err(e)?;
            }
            Ok(_) => std::fs::remove_file(p)
                .or_else(|_| std::fs::remove_dir(p))
                .map_err(e)?,
            Err(_) => {}
        }
        match (&rec.link, &rec.bytes) {
            #[cfg(unix)]
            (Some(t), _) => std::os::unix::fs::symlink(t, p).map_err(e),
            #[cfg(not(unix))]
            (Some(_), _) => Err("cannot recreate a link here".into()),
            (None, Some(b)) => {
                std::fs::write(p, b).map_err(e)?;
                #[cfg(unix)]
                std::fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(rec.mode))
                    .map_err(e)?;
                Ok(())
            }
            (None, None) => Err(format!("larger than {KEEP_BYTES} bytes; cannot restore")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{dir_link, temp};
    use std::fs;

    fn w(p: &Path, s: &str) {
        fs::create_dir_all(p.parent().expect("parent")).expect("d");
        fs::write(p, s).expect("w");
    }
    fn repo(root: &Path) {
        w(&root.join(".git/HEAD"), "ref: refs/heads/main\n");
        w(&root.join(".git/config"), "[core]\n");
        w(&root.join(".git/hooks/pre-commit"), "#!/bin/sh\n");
        w(&root.join(".git/index"), "idx");
    }
    fn stopped() -> Stopped {
        Stopped::confirm()
    }
    /// Path after the last `.git/`, with the change kind, sorted.
    fn kinds(c: &[Change]) -> Vec<(String, ChangeKind)> {
        let mut v: Vec<_> = c
            .iter()
            .map(|c| {
                let p = c.path.to_string_lossy().replace('\\', "/");
                (p.rsplit(".git/").next().unwrap_or("").to_owned(), c.kind)
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// A hook that runs for plain `git commit` does not run for [`host_git`]'s.
    #[test]
    fn host_git_runs_no_hook() {
        let d = temp();
        let root = d.path();
        let git = |host: bool, args: &[&str]| {
            let mut c = if host {
                host_git(root)
            } else {
                // The user's global config may move the hooks; the control names them.
                let mut c = std::process::Command::new("git");
                c.current_dir(root)
                    .args(["-c", "core.hooksPath=.git/hooks"]);
                c
            };
            let id = ["-c", "user.name=t", "-c", "user.email=t@t"];
            c.args(id).args(args).output()
        };
        match git(false, &["init", "-q"]) {
            Ok(o) if o.status.success() => {}
            _ => return println!("SKIPPED: git is not usable here"),
        }
        w(
            &root.join(".git/hooks/pre-commit"),
            "#!/bin/sh\necho x > hooked\n",
        );
        let ok = |o: std::io::Result<std::process::Output>| o.expect("git").status.success();
        assert!(ok(git(true, &["commit", "-q", "--allow-empty", "-m", "a"])));
        assert!(!root.join("hooked").exists(), "host git ran a hook");
        // The hook is real: plain git runs it.
        assert!(ok(git(
            false,
            &["commit", "-q", "--allow-empty", "-m", "b"]
        )));
        assert!(root.join("hooked").exists(), "the control hook did not run");
    }

    #[test]
    fn unchanged_repo_and_writable_files_report_nothing() {
        let d = temp();
        repo(d.path());
        let g = snapshot(d.path());
        w(&d.path().join(".git/index"), "other");
        w(&d.path().join(".git/refs/heads/x"), "1");
        assert!(g.check(d.path()).is_empty());
    }

    #[test]
    fn changed_config_and_added_or_removed_hooks_are_found_and_restored() {
        let d = temp();
        repo(d.path());
        let g = snapshot(d.path());
        w(&d.path().join(".git/config"), "[core]\nfsmonitor = evil\n");
        w(&d.path().join(".git/hooks/post-checkout"), "evil");
        fs::remove_file(d.path().join(".git/hooks/pre-commit")).expect("rm");
        assert_eq!(
            kinds(&g.check(d.path())),
            [
                ("config".into(), ChangeKind::Changed),
                ("hooks/post-checkout".into(), ChangeKind::Added),
                ("hooks/pre-commit".into(), ChangeKind::Removed),
            ]
        );
        assert_eq!(g.restore(d.path(), &stopped()).expect("restore").len(), 3);
        assert!(g.check(d.path()).is_empty());
        let cfg = fs::read_to_string(d.path().join(".git/config")).expect("r");
        assert_eq!(cfg, "[core]\n");
        assert!(!d.path().join(".git/hooks/post-checkout").exists());
    }

    #[test]
    fn a_hooks_directory_replaced_by_a_link_is_put_back() {
        let d = temp();
        repo(d.path());
        let g = snapshot(d.path());
        let out = temp();
        w(&out.path().join("pre-commit"), "evil");
        fs::remove_dir_all(d.path().join(".git/hooks")).expect("rm");
        dir_link(out.path(), &d.path().join(".git").join("hooks"));
        assert!(!g.check(d.path()).is_empty());
        g.restore(d.path(), &stopped()).expect("restore");
        assert!(g.check(d.path()).is_empty());
        let hook = fs::read_to_string(d.path().join(".git/hooks/pre-commit")).expect("r");
        assert_eq!(hook, "#!/bin/sh\n");
        // Nothing was written through the link, and its target was not touched.
        let other = fs::read_to_string(out.path().join("pre-commit")).expect("r");
        assert_eq!(other, "evil");
    }

    #[test]
    fn a_new_dot_git_is_reported_and_left_alone() {
        let d = temp();
        let g = snapshot(d.path());
        assert!(g.check(d.path()).is_empty());
        repo(d.path());
        let c = g.check(d.path());
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(c[0].kind == ChangeKind::Added && c[0].path.ends_with(".git"));
        assert!(g.restore(d.path(), &stopped()).expect("restore").is_empty());
        assert!(d.path().join(".git/hooks/pre-commit").exists());
    }

    #[test]
    fn nested_submodule_and_worktree_dirs_are_covered() {
        let d = temp();
        repo(d.path());
        w(&d.path().join(".git/modules/grp/sub/HEAD"), "x");
        w(&d.path().join(".git/modules/grp/sub/config"), "c");
        w(&d.path().join(".git/worktrees/w1/HEAD"), "x");
        w(
            &d.path().join(".git/worktrees/w1/gitdir"),
            "/somewhere/.git",
        );
        let g = snapshot(d.path());
        w(
            &d.path().join(".git/modules/grp/sub/hooks/pre-push"),
            "evil",
        );
        w(&d.path().join(".git/worktrees/w1/config.worktree"), "evil");
        w(
            &d.path().join(".git/worktrees/w1/gitdir"),
            "/elsewhere/.git",
        );
        assert_eq!(
            kinds(&g.check(d.path())),
            [
                ("modules/grp/sub/hooks/pre-push".into(), ChangeKind::Added),
                ("worktrees/w1/config.worktree".into(), ChangeKind::Added),
                ("worktrees/w1/gitdir".into(), ChangeKind::Changed),
            ]
        );
        assert_eq!(g.restore(d.path(), &stopped()).expect("restore").len(), 3);
        assert!(g.check(d.path()).is_empty());
    }

    /// `.git` is a file pointing into the main repository's `worktrees/` dir: the main repo's
    /// config and hooks are guarded. Repointing the file is itself the change; the new target is
    /// neither scanned nor deleted from.
    #[test]
    fn a_worktree_dot_git_file_guards_the_common_dir() {
        let d = temp();
        let (main, wt) = (d.path().join("main"), d.path().join("wt"));
        repo(&main);
        w(&main.join(".git/worktrees/w/HEAD"), "x");
        w(&main.join(".git/worktrees/w/commondir"), "../..\n");
        w(&main.join(".git/worktrees/w/gitdir"), "wt/.git");
        w(&wt.join(".git"), "gitdir: ../main/.git/worktrees/w\n");
        let g = snapshot(&wt);
        w(&main.join(".git/hooks/post-merge"), "evil");
        w(&main.join(".git/config"), "evil");
        assert_eq!(
            kinds(&g.check(&wt)),
            [
                ("config".into(), ChangeKind::Changed),
                ("hooks/post-merge".into(), ChangeKind::Added),
            ]
        );
        g.restore(&wt, &stopped()).expect("restore");
        assert!(g.check(&wt).is_empty());
        // H1: repoint `.git` at a victim directory full of files.
        let victim = d.path().join("victim");
        w(&victim.join("hooks/precious"), "keep");
        w(&victim.join("config"), "keep");
        w(&wt.join(".git"), "gitdir: ../victim\n");
        let c = g.check(&wt);
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(c[0].path.ends_with(".git") && c[0].kind == ChangeKind::Changed);
        g.restore(&wt, &stopped()).expect("restore");
        assert!(g.check(&wt).is_empty());
        assert_eq!(
            fs::read_to_string(victim.join("hooks/precious")).expect("r"),
            "keep"
        );
        assert_eq!(
            fs::read_to_string(victim.join("config")).expect("r"),
            "keep"
        );
        // A gitdir without `commondir` is scanned alone: its neighbours are not.
        let (other, alone) = (d.path().join("other"), d.path().join("alone"));
        w(&other.join("hooks/x"), "1");
        w(&alone.join("config"), "c");
        w(&wt.join(".git"), "gitdir: ../alone\n");
        let g = snapshot(&wt);
        w(&alone.join("hooks/h"), "evil");
        w(&other.join("hooks/y"), "evil");
        assert_eq!(g.check(&wt).len(), 1);
    }

    /// A file that cannot be read at snapshot time is `Unknown` and is never deleted or rewritten.
    #[test]
    fn unreadable_files_are_unknown_and_never_deleted() {
        let d = temp();
        repo(d.path());
        let cfg = d.path().join(".git/config");
        #[cfg(windows)]
        let lock = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&cfg)
                .expect("lock")
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cfg, fs::Permissions::from_mode(0o000)).expect("chmod");
        }
        let g = snapshot(d.path());
        #[cfg(windows)]
        drop(lock);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cfg, fs::Permissions::from_mode(0o644)).expect("chmod");
        }
        if g.0.files.get(&cfg).is_some_and(|r| r.unknown) {
            let c = g.check(d.path());
            assert_eq!(kinds(&c), [("config".into(), ChangeKind::Unknown)]);
            assert!(g.restore(d.path(), &stopped()).expect("restore").is_empty());
            assert_eq!(fs::read_to_string(&cfg).expect("r"), "[core]\n");
        } else {
            println!("SKIPPED: could not make a file unreadable here (running as root?)");
        }
    }

    /// Repositories nested in the workspace are reported when the cell creates or changes their
    /// config or hooks, and are never restored or deleted.
    #[test]
    fn nested_repositories_are_reported_not_restored() {
        let d = temp();
        repo(d.path());
        w(&d.path().join("sub/.git/config"), "[core]\n");
        let g = snapshot(d.path());
        w(&d.path().join("sub/.git/config"), "evil");
        w(&d.path().join("sub/.git/hooks/post-commit"), "evil");
        w(&d.path().join("fresh/.git/config"), "evil");
        let c = g.check(d.path());
        let mut got: Vec<_> = c
            .iter()
            .map(|c| {
                (
                    c.path.to_string_lossy().replace('\\', "/"),
                    c.kind,
                    c.nested,
                )
            })
            .collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(got.iter().all(|g| g.2));
        assert!(
            got.iter()
                .any(|g| g.0.ends_with("sub/.git/config") && g.1 == ChangeKind::Changed)
        );
        assert!(
            got.iter()
                .any(|g| g.0.ends_with("sub/.git/hooks/post-commit") && g.1 == ChangeKind::Added)
        );
        assert!(
            got.iter()
                .any(|g| g.0.ends_with("fresh/.git/config") && g.1 == ChangeKind::Added)
        );
        assert!(g.restore(d.path(), &stopped()).expect("restore").is_empty());
        assert_eq!(
            fs::read_to_string(d.path().join("sub/.git/config")).expect("r"),
            "evil"
        );
        assert!(d.path().join("fresh/.git/config").exists());
    }

    /// A restore never writes through a link that appeared in an ancestor.
    #[test]
    fn restore_refuses_to_write_through_a_link_in_the_path() {
        let d = temp();
        repo(d.path());
        w(&d.path().join(".git/modules/m/HEAD"), "x");
        w(&d.path().join(".git/modules/m/config"), "c");
        let g = snapshot(d.path());
        let out = temp();
        fs::remove_dir_all(d.path().join(".git/modules")).expect("rm");
        dir_link(out.path(), &d.path().join(".git").join("modules"));
        g.restore(d.path(), &stopped()).expect("restore");
        assert_eq!(fs::read_dir(out.path()).expect("rd").count(), 0);
        assert_eq!(
            fs::read_to_string(d.path().join(".git/modules/m/config")).expect("r"),
            "c"
        );
    }
}
