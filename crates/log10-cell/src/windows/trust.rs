//! Per-folder trust (design §3.4, C4): the one-time ACL work, recorded so `doctor` can
//! revoke exactly what was added. Sessions do no ACL walk: `enter` only re-counts the
//! secret-looking files and hides any new ones.

use super::acl::{
    Entry, Scope, Sid, capability_sid, checked, folder_capability, grant, grant_if_allowed, hide,
    needs_low_label, read_manifest, revoke_all, revoke_entry, set_label, trust_manifest,
};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows_sys::Win32::Security::Authorization::GRANT_ACCESS;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
    SYNCHRONIZE,
};

const MODIFY: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE;
const ATTR: u32 = FILE_READ_ATTRIBUTES | SYNCHRONIZE;
/// Low integrity, inherited by children: lets the Low cell write existing and new files.
const LOW_LABEL: &str = "S:(ML;OICI;NW;;;LW)";

/// What `trust` did. `granted` is `Some` only when the Modify walk ran (first trust).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustReport {
    pub capability_sid: String,
    pub granted: Option<Duration>,
    /// Ancestors that took the attribute-read ACE (`C:\Users` refuses it; the cell's
    /// `GIT_CEILING_DIRECTORIES` covers that).
    pub ancestors: Vec<PathBuf>,
    /// A Low integrity label was set (an ancestor carries an inherited Medium+ label).
    pub labeled: bool,
    /// Secret-looking files hidden from the cell, relative to the folder.
    pub hidden: Vec<PathBuf>,
}

/// Grants the folder's capability Modify on the tree, attribute-read on the user-owned
/// ancestors, a Low label when an ancestor's inherited Medium+ label would block writes,
/// and hides the secret-looking files. Everything is recorded before it is applied, so a
/// crash leaves at most a manifest line without its ACE; [`revoke`] is exact either way.
pub fn trust(home: &Path, folder: &Path) -> io::Result<TrustReport> {
    checked(folder).map_err(io::Error::other)?;
    if !fs::symlink_metadata(folder)?.is_dir() {
        return Err(io::Error::other(format!(
            "not a directory (or is a link): {}",
            folder.display()
        )));
    }
    let cap = capability_sid(&folder_capability(folder))?;
    let sid = cap.string()?;
    let m = trust_manifest(home, folder);
    let have = read_manifest(&m)?;
    let ws = Entry::new(Scope::Tree, &sid, folder.into());
    let granted = match have.contains(&ws) {
        true => None, // already trusted: no walk
        false => {
            let t = Instant::now();
            grant(&m, &ws, &cap, MODIFY, GRANT_ACCESS)?;
            Some(t.elapsed())
        }
    };
    let mut ancestors = Vec::new();
    for a in folder.ancestors().skip(1).filter(|d| d.parent().is_some()) {
        let e = Entry::new(Scope::Here, &sid, a.to_path_buf());
        if grant_if_allowed(&m, &e, &cap, ATTR, GRANT_ACCESS)? {
            ancestors.push(a.to_path_buf());
        }
    }
    let mut labeled = have
        .iter()
        .any(|e| e.scope == Scope::Label && e.path == folder);
    if !labeled && needs_low_label(folder)? {
        set_label(&m, folder, &sid, LOW_LABEL)?;
        labeled = true;
    }
    let hidden = hide_secrets(&m, folder, &cap)?;
    Ok(TrustReport {
        capability_sid: sid,
        granted,
        ancestors,
        labeled,
        hidden,
    })
}

/// Removes exactly what `trust` recorded: the ACEs, the label and the hidden-file DACLs.
pub fn revoke(home: &Path, folder: &Path) -> io::Result<()> {
    revoke_all(&trust_manifest(home, folder))?;
    match fs::remove_file(origin_file(home, folder)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Where a trusted folder's answer to "your own files or from outside?" is kept, next to its
/// trust record.
fn origin_file(home: &Path, folder: &Path) -> PathBuf {
    trust_manifest(home, folder).with_extension("origin")
}

/// Records the person's answer at trust time: `external` means the files came from outside
/// (another person's repository...), so every session there starts `external` (design §3.4).
pub fn set_origin(home: &Path, folder: &Path, external: bool) -> io::Result<()> {
    let f = origin_file(home, folder);
    if let Some(d) = f.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(f, if external { "external\n" } else { "own\n" })
}

/// The recorded answer: `Some(true)` from outside, `Some(false)` the person's own, `None` never
/// asked (a folder trusted before the question existed; callers treat it as outside).
pub fn origin(home: &Path, folder: &Path) -> io::Result<Option<bool>> {
    match fs::read_to_string(origin_file(home, folder)) {
        Ok(s) => Ok(match s.trim() {
            "own" => Some(false),
            "external" => Some(true),
            _ => None,
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// True when `trust` has granted the folder's capability on the tree.
pub fn is_trusted(home: &Path, folder: &Path) -> io::Result<bool> {
    has(home, folder, Scope::Tree)
}

/// True when `trust_read` has granted the folder's capability read and execute.
pub fn is_trusted_read(home: &Path, folder: &Path) -> io::Result<bool> {
    has(home, folder, Scope::Read)
}

fn has(home: &Path, folder: &Path, scope: Scope) -> io::Result<bool> {
    let sid = capability_sid(&folder_capability(folder))?.string()?;
    let e = Entry::new(scope, &sid, folder.into());
    Ok(read_manifest(&trust_manifest(home, folder))?.contains(&e))
}

/// Lets a cell read (and run) a folder and never change it (extensions §6.4: the local model
/// engine reads `home/models`). Recorded like `trust`, undone by [`revoke`]. Unlike `trust` it
/// touches no ancestor and sets no label: the cell needs neither to read. A folder trusted for
/// writing is refused, so a cell meant to only read never runs with write access.
pub fn trust_read(home: &Path, folder: &Path) -> io::Result<()> {
    checked(folder).map_err(io::Error::other)?;
    if !fs::symlink_metadata(folder)?.is_dir() {
        return Err(io::Error::other(format!(
            "not a directory (or is a link): {}",
            folder.display()
        )));
    }
    if is_trusted(home, folder)? {
        return Err(io::Error::other(format!(
            "{} is trusted for writing; revoke it before granting read only",
            folder.display()
        )));
    }
    let cap = capability_sid(&folder_capability(folder))?;
    let e = Entry::new(Scope::Read, &cap.string()?, folder.into());
    grant(
        &trust_manifest(home, folder),
        &e,
        &cap,
        super::acl::RX,
        GRANT_ACCESS,
    )
}

/// The folders with a trust record, for `doctor`.
pub fn trusted_folders(home: &Path) -> io::Result<Vec<PathBuf>> {
    let dir = home.join("cell").join("trust");
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for f in rd {
        let p = f?.path();
        if p.extension().is_some_and(|e| e == "acl")
            && let Some(e) = read_manifest(&p)?
                .into_iter()
                .find(|e| e.scope == Scope::Tree)
        {
            out.push(e.path);
        }
    }
    out.sort();
    Ok(out)
}

/// Re-counts the secret-looking files (design §3.4: every session start): restores hides
/// whose file is gone or no longer secret, hides new ones. Returns the hidden paths,
/// relative to `folder`. Links are never followed: a hide must not reach outside.
pub(crate) fn hide_secrets(m: &Path, folder: &Path, cap: &Sid) -> io::Result<Vec<PathBuf>> {
    let sid = cap.string()?;
    for e in read_manifest(m)? {
        if e.scope != Scope::Hide || e.sid != sid {
            continue;
        }
        let rel = e.path.strip_prefix(folder).unwrap_or(&e.path);
        let gone = fs::symlink_metadata(&e.path).is_err();
        if gone || !is_secret(rel) {
            revoke_entry(m, &e)?;
        }
    }
    let mut secrets = Vec::new();
    scan(folder, folder, &mut secrets)?;
    for p in secrets {
        hide(m, &p, cap)?;
    }
    let mut hidden: Vec<PathBuf> = read_manifest(m)?
        .into_iter()
        .filter(|e| e.scope == Scope::Hide && e.sid == sid)
        .map(|e| e.path.strip_prefix(folder).unwrap_or(&e.path).to_path_buf())
        .collect();
    hidden.sort();
    Ok(hidden)
}

/// Depth-first walk; `.git` (history cannot be hidden anyway) and the cell's own state are
/// skipped, links are never followed.
fn scan(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for f in fs::read_dir(dir)? {
        let p = f?.path();
        let md = fs::symlink_metadata(&p)?;
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            let skip = p.file_name().is_some_and(|n| n == ".git" || n == ".log10");
            if !skip {
                scan(root, &p, out)?;
            }
        } else if is_secret(p.strip_prefix(root).unwrap_or(&p)) {
            out.push(p);
        }
    }
    Ok(())
}

/// Secret-looking files (design §3.3): `.env*`, keys and certificates, the credential
/// dotfiles, `*.tfvars`, `.docker/config.json` and the credential folders' files.
pub(crate) fn is_secret(rel: &Path) -> bool {
    let name = rel
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name.starts_with(".env")
        || matches!(
            name.as_str(),
            ".npmrc" | ".netrc" | ".pypirc" | ".git-credentials" | "credentials"
        )
    {
        return true;
    }
    let ext = rel
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "pem" | "key" | "pfx" | "p12" | "tfvars") {
        return true;
    }
    if !name.ends_with(".pub")
        && ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"]
            .iter()
            .any(|k| name.starts_with(k))
    {
        return true;
    }
    let parent = rel
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(
        (parent.as_str(), name.as_str()),
        (".docker", "config.json") | (".kube", "config")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_patterns() {
        for p in [
            ".env",
            ".env.local",
            ".envrc",
            "sub/.env.production",
            "server.key",
            "cert.pem",
            "store.pfx",
            "id_ed25519",
            "id_rsa.old",
            ".npmrc",
            ".netrc",
            ".pypirc",
            ".git-credentials",
            "main.tfvars",
            ".docker/config.json",
            ".kube/config",
            ".aws/credentials",
        ] {
            assert!(is_secret(Path::new(p)), "{p}");
        }
        for p in [
            "main.rs",
            "env.txt",
            "id_ed25519.pub",
            "README.md",
            "src/keys.rs",
            "docker/config.json",
            ".envx/../ok.txt",
        ] {
            assert!(!is_secret(Path::new(p)), "{p}");
        }
    }

    /// The trust-time answer round-trips and goes with `revoke`; no ACL is touched here.
    #[test]
    fn origin_is_recorded_and_revoked() {
        let d = crate::testutil::temp();
        let (home, folder) = (d.path().join("home"), d.path().join("ws"));
        assert_eq!(origin(&home, &folder).expect("read"), None);
        set_origin(&home, &folder, true).expect("set");
        assert_eq!(origin(&home, &folder).expect("read"), Some(true));
        set_origin(&home, &folder, false).expect("set");
        assert_eq!(origin(&home, &folder).expect("read"), Some(false));
        revoke(&home, &folder).expect("revoke");
        assert_eq!(origin(&home, &folder).expect("read"), None);
    }
}
