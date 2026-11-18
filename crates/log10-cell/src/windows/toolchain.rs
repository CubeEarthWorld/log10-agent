//! The folders on the cell's PATH (design §3.4). Each one's ACL decides how the cell reaches
//! it, read at `doctor` and at every session start (never found out by running something):
//!
//! - ALL APPLICATION PACKAGES may read it, directly or inherited (`C:\Program Files\Git`):
//!   visible as it is.
//! - log10's toolchain capability may read it (`log10 trust --toolchain`): granted.
//! - The user owns it and neither applies: unavailable until the person grants it with
//!   `log10 trust --toolchain` (a floor action; a session never widens the cell by itself).
//! - Someone else owns it and it is closed to packages (Node's MSI cuts inheritance and adds
//!   no package ACE): copied into `<home>\cell\copies`, which the toolchain capability may
//!   read and the cell may not write, and the copy goes on the cell's PATH instead. The copy's
//!   name carries a fingerprint of the source (file count, total size, newest mtime), so an
//!   updated source gets a fresh copy. A folder over `MAX_COPY_BYTES` or `MAX_COPY_FILES` is
//!   not copied.
//!
//! Limit: only the folder on PATH is copied. A program that loads files from beside that
//! folder (a JDK's `bin` needs `..\lib`) does not work from the copy.

use super::acl::{self, Entry, Scope, Sid};
use super::{TOOLCHAIN_CAPABILITY, capability_sid};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use windows_sys::Win32::Security::Authorization::GRANT_ACCESS;

/// The largest folder copied (Node.js 24 is about 110 MB).
pub const MAX_COPY_BYTES: u64 = 256 << 20;
/// The most files in a copied folder; also bounds the fingerprint walk at session start.
pub const MAX_COPY_FILES: u64 = 20_000;

/// How the cell reaches one folder of its PATH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    Visible,
    Granted,
    /// The cell uses `copy`; `current`: that copy exists already.
    Copied {
        bytes: u64,
        copy: PathBuf,
        current: bool,
    },
    Unavailable(String),
}

impl fmt::Display for Access {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Visible => f.write_str("visible"),
            Self::Granted => f.write_str("granted"),
            Self::Copied { bytes, current, .. } => write!(
                f,
                "copied{} ({} MB)",
                if *current {
                    ""
                } else {
                    " at the next session start"
                },
                bytes.div_ceil(1 << 20)
            ),
            Self::Unavailable(why) => write!(f, "unavailable: {why}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDir {
    pub dir: PathBuf,
    pub access: Access,
}

pub(crate) fn copies_root(home: &Path) -> PathBuf {
    home.join("cell").join("copies")
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// What changes when a folder is updated: file count, total size, newest mtime.
#[derive(Debug, Default)]
struct Print {
    files: u64,
    bytes: u64,
    newest: u128,
}

impl Print {
    fn over(&self) -> bool {
        self.bytes > MAX_COPY_BYTES || self.files > MAX_COPY_FILES
    }
}

/// Adds `dir`'s tree to `p` without following links; stops once over a limit.
fn fingerprint(dir: &Path, p: &mut Print) -> io::Result<()> {
    for e in fs::read_dir(dir)? {
        if p.over() {
            return Ok(());
        }
        let e = e?;
        // DirEntry::metadata does not follow links on Windows and costs no extra call.
        let m = e.metadata()?;
        if m.file_type().is_symlink() {
            continue;
        }
        let t = m
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        p.newest = p.newest.max(t);
        if m.is_dir() {
            fingerprint(&e.path(), p)?;
        } else {
            p.files += 1;
            p.bytes += m.len();
        }
    }
    Ok(())
}

/// `<8 hex of the source path><8 hex of its fingerprint>`: one name per version of a source.
fn copy_name(dir: &Path, p: &Print) -> String {
    let src = fnv(dir.to_string_lossy().to_lowercase().as_bytes());
    let ver = fnv(format!("{}/{}/{}", p.files, p.bytes, p.newest).as_bytes());
    format!("{:08x}{:08x}", src & 0xffff_ffff, ver & 0xffff_ffff)
}

/// How the cell reaches `dir`. Reads ACLs and, for a closed foreign folder, walks it; changes nothing.
pub fn classify(home: &Path, dir: &Path) -> Access {
    try_classify(home, dir).unwrap_or_else(|e| Access::Unavailable(format!("cannot read it: {e}")))
}

fn try_classify(home: &Path, dir: &Path) -> io::Result<Access> {
    if !fs::metadata(dir).is_ok_and(|m| m.is_dir()) {
        return Ok(Access::Unavailable("not a folder".into()));
    }
    // An MSYS/Cygwin runtime cannot start inside an AppContainer: its programs exit with a code
    // and no message (Git's `usr\bin`: awk, diff, tar, ...). Better missing, and said so, than
    // present and silently dead.
    if ["msys-2.0.dll", "cygwin1.dll"]
        .iter()
        .any(|d| dir.join(d).is_file())
    {
        return Ok(Access::Unavailable(
            "MSYS/Cygwin programs cannot start in the cell".into(),
        ));
    }
    if acl::allows_read(dir, &Sid::parse(acl::ALL_APP_PACKAGES)?)? {
        return Ok(Access::Visible);
    }
    if acl::allows_read(dir, &capability_sid(TOOLCHAIN_CAPABILITY)?)? {
        return Ok(Access::Granted);
    }
    if acl::owned_by_me(dir)? {
        return Ok(Access::Unavailable(
            "yours, not granted; `log10 trust --toolchain DIR FOLDER` grants it".into(),
        ));
    }
    let mut p = Print::default();
    fingerprint(dir, &mut p)?;
    if p.over() {
        return Ok(Access::Unavailable(format!(
            "closed to apps and over the copy limit ({} MB or {MAX_COPY_FILES} files); \
             an administrator can grant ALL APPLICATION PACKAGES read",
            MAX_COPY_BYTES >> 20
        )));
    }
    let copy = copies_root(home).join(copy_name(dir, &p));
    Ok(Access::Copied {
        bytes: p.bytes,
        current: copy.is_dir(),
        copy,
    })
}

/// Each absolute folder of `path` once (case-insensitive, trailing separators dropped), classified.
pub fn survey(home: &Path, path: &OsStr) -> Vec<ToolDir> {
    let mut seen = BTreeSet::new();
    std::env::split_paths(path)
        .map(|d| d.components().collect::<PathBuf>())
        .filter(|d| d.is_absolute() && seen.insert(d.to_string_lossy().to_lowercase()))
        .map(|dir| ToolDir {
            access: classify(home, &dir),
            dir,
        })
        .collect()
}

/// The cell's PATH: `path`'s folders with each copied one replaced by its copy, made or
/// refreshed now; plus how the cell reaches each folder. A failed copy makes that folder
/// unavailable; it never fails the session.
pub(crate) fn prepare(home: &Path, path: &OsStr) -> io::Result<(OsString, Vec<ToolDir>)> {
    let mut dirs = survey(home, path);
    if dirs
        .iter()
        .any(|t| matches!(t.access, Access::Copied { .. }))
    {
        readable_copies(home)?;
    }
    for t in &mut dirs {
        let failed = match &mut t.access {
            Access::Copied { copy, current, .. } if !*current => match make_copy(&t.dir, copy) {
                Ok(()) => {
                    *current = true;
                    None
                }
                Err(e) => Some(e),
            },
            _ => None,
        };
        if let Some(e) = failed {
            t.access = Access::Unavailable(format!("copy failed: {e}"));
        }
    }
    // An unavailable folder stays off the cell's PATH: some are readable yet hold programs that
    // die silently (MSYS), and the rest cannot be read at all, so a lookup finds nothing there.
    let on_path = dirs.iter().filter_map(|t| match &t.access {
        Access::Copied { copy, .. } => Some(copy.clone()),
        Access::Unavailable(_) => None,
        _ => Some(t.dir.clone()),
    });
    let path = std::env::join_paths(on_path).map_err(io::Error::other)?;
    Ok((path, dirs))
}

/// The toolchain capability may read (never write) `<home>\cell\copies`; inheritable, so every
/// copy made later is readable too. Recorded like any `install` grant; `uninstall` removes it.
fn readable_copies(home: &Path) -> io::Result<()> {
    let root = copies_root(home);
    fs::create_dir_all(&root)?;
    acl::checked(&root).map_err(io::Error::other)?;
    let cap = capability_sid(TOOLCHAIN_CAPABILITY)?;
    if acl::allows_read(&root, &cap)? {
        return Ok(());
    }
    let e = Entry::new(Scope::Tree, &cap.string()?, root);
    acl::grant(
        &acl::install_manifest(home),
        &e,
        &cap,
        acl::RX,
        GRANT_ACCESS,
    )
}

/// Copies `src` to `dest` through a temporary folder, then removes older copies of `src`.
fn make_copy(src: &Path, dest: &Path) -> io::Result<()> {
    let (Some(root), Some(name)) = (dest.parent(), dest.file_name().and_then(OsStr::to_str)) else {
        return Err(io::Error::other("bad copy path"));
    };
    // Unique per call: one resident host may start two sessions at once.
    let pid = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    // shortcut: a crashed copy leaves `<name>.tmp<pid>` behind until `doctor --uninstall`.
    let tmp = root.join(format!("{name}.tmp{pid}"));
    let _ignored = fs::remove_dir_all(&tmp);
    let made = copy_tree(src, &tmp)
        .and_then(|()| {
            let mut now = Print::default();
            fingerprint(src, &mut now)?;
            match copy_name(src, &now) == name {
                true => Ok(()),
                false => Err(io::Error::other("the folder changed while it was copied")),
            }
        })
        .and_then(|()| fs::rename(&tmp, dest));
    if let Err(e) = made {
        let _ignored = fs::remove_dir_all(&tmp);
        // Another session may have made the same copy first.
        return if dest.is_dir() { Ok(()) } else { Err(e) };
    }
    // Renaming a folder fails while a running cell holds a file in it: that copy stays.
    for e in fs::read_dir(root)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.len() == 16 && n != name && n.get(..8) == name.get(..8) {
            let old = root.join(format!("{n}.old{pid}"));
            if fs::rename(e.path(), &old).is_ok() {
                let _ignored = fs::remove_dir_all(&old);
            }
        }
    }
    Ok(())
}

/// Copies a tree; links are skipped, never followed (a copy must not expose what they point at).
/// New files take the inheritable ACEs of the destination, not the source's DACL.
fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let t = e.file_type()?;
        let to = dst.join(e.file_name());
        if t.is_symlink() {
            continue;
        } else if t.is_dir() {
            copy_tree(&e.path(), &to)?;
        } else {
            fs::copy(e.path(), to)?;
        }
    }
    Ok(())
}

/// Commands (`.exe`, `.com`, `.bat`, `.cmd` on `path`) the cell cannot run: found only in
/// unavailable folders. Lower-case, sorted, not capped. Reads ACLs and folder listings only.
pub fn unavailable_commands(home: &Path, path: &OsStr) -> Vec<String> {
    let names = |d: &Path| -> Vec<String> {
        let Ok(rd) = fs::read_dir(d) else {
            return Vec::new();
        };
        rd.flatten()
            .filter_map(|e| {
                let p = PathBuf::from(e.file_name());
                let ext = p.extension()?.to_str()?.to_ascii_lowercase();
                let stem = p.file_stem()?.to_str()?.to_lowercase();
                ["exe", "com", "bat", "cmd"]
                    .contains(&ext.as_str())
                    .then_some(stem)
            })
            .collect()
    };
    let (mut gone, mut ok) = (BTreeSet::new(), BTreeSet::new());
    for t in survey(home, path) {
        match t.access {
            Access::Unavailable(_) => gone.extend(names(&t.dir)),
            _ => ok.extend(names(&t.dir)),
        }
    }
    gone.difference(&ok).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("tempdir")
    }

    #[test]
    fn an_msys_runtime_folder_is_unavailable_even_when_the_cell_could_read_it() {
        let d = temp();
        let msys = d.path().join("usr-bin");
        fs::create_dir(&msys).expect("mkdir");
        fs::write(msys.join("awk.exe"), "").expect("write");
        fs::write(msys.join("msys-2.0.dll"), "").expect("write");
        assert!(matches!(classify(d.path(), &msys), Access::Unavailable(r) if r.contains("MSYS")));
        let path = std::env::join_paths([&msys]).expect("path");
        assert_eq!(unavailable_commands(d.path(), &path), ["awk"]);
    }

    #[test]
    fn system32_is_visible_and_a_folder_of_mine_needs_a_grant() {
        let d = temp();
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let sys = Path::new(&root).join("System32");
        assert_eq!(classify(d.path(), &sys), Access::Visible);
        let mine = d.path().join("bin");
        fs::create_dir(&mine).expect("mkdir");
        fs::write(mine.join("mytool.exe"), "").expect("write");
        fs::write(mine.join("notes.txt"), "").expect("write");
        fs::write(mine.join("cmd.exe"), "").expect("write");
        let a = classify(d.path(), &mine);
        assert!(
            matches!(&a, Access::Unavailable(w) if w.contains("trust --toolchain")),
            "{a}"
        );
        assert_eq!(
            classify(d.path(), &d.path().join("absent")),
            Access::Unavailable("not a folder".into())
        );
        // `cmd` is also in System32, so only `mytool` is missing; relative entries are ignored.
        let path = std::env::join_paths([sys, mine.clone(), "rel".into(), mine]).expect("join");
        assert_eq!(unavailable_commands(d.path(), &path), ["mytool"]);
        assert_eq!(survey(d.path(), &path).len(), 2, "deduplicated");
    }

    #[test]
    fn a_copy_is_made_once_per_version_and_old_versions_go() {
        let d = temp();
        let src = d.path().join("src");
        fs::create_dir_all(src.join("lib")).expect("mkdir");
        fs::write(src.join("tool.exe"), "v1").expect("write");
        fs::write(src.join("lib").join("a.js"), "a").expect("write");
        let root = d.path().join("copies");
        fs::create_dir(&root).expect("mkdir");
        let print = |p: &Path| {
            let mut x = Print::default();
            fingerprint(p, &mut x).expect("walk");
            x
        };
        let p1 = print(&src);
        assert_eq!((p1.files, p1.bytes), (2, 3));
        let v1 = root.join(copy_name(&src, &p1));
        make_copy(&src, &v1).expect("copy");
        assert_eq!(
            fs::read_to_string(v1.join("lib").join("a.js")).expect("r"),
            "a"
        );
        // An unchanged source keeps its name.
        assert_eq!(copy_name(&src, &print(&src)), copy_name(&src, &p1));
        fs::write(src.join("tool.exe"), "v2!").expect("write");
        let p2 = print(&src);
        let v2 = root.join(copy_name(&src, &p2));
        assert_ne!(v1, v2, "an update changes the fingerprint");
        make_copy(&src, &v2).expect("copy");
        assert_eq!(fs::read_to_string(v2.join("tool.exe")).expect("r"), "v2!");
        let left: Vec<_> = fs::read_dir(&root)
            .expect("ls")
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(
            left,
            std::slice::from_ref(&v2),
            "the old copy is removed, no temp left"
        );
        // A copy whose source moved on meanwhile is refused.
        let stale = root.join(copy_name(&src, &p1));
        assert!(make_copy(&src, &stale).is_err());
        assert!(!stale.exists());
    }

    #[test]
    fn a_folder_over_the_limit_is_measured_only_up_to_it() {
        let d = temp();
        let big = fs::File::create(d.path().join("big.bin")).expect("create");
        big.set_len(MAX_COPY_BYTES + 1).expect("len");
        fs::write(d.path().join("z.txt"), "x").expect("write");
        let mut p = Print::default();
        fingerprint(d.path(), &mut p).expect("walk");
        assert!(p.over() && p.files == 1, "{p:?}");
    }

    /// Reads only: on a machine with Node.js from its MSI, the folder is closed to packages,
    /// not the user's, and small enough to copy.
    #[test]
    fn node_from_its_installer_is_copied() {
        let node = Path::new(r"C:\Program Files\nodejs");
        if !node.join("node.exe").is_file() {
            return;
        }
        let d = temp();
        let a = classify(d.path(), node);
        println!("{}: {a}", node.display());
        assert!(
            matches!(a, Access::Copied { current: false, .. } | Access::Visible),
            "{a}"
        );
    }
}
