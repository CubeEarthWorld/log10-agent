//! What the page may touch on disk (ui.md §5 "設定", "ビューア"). Settings pages edit the very
//! files the Host reads, so an edit here equals the same edit in an editor; every write of one goes
//! through a confirmation (a nonce, 500 ms, once), like a card. The page may also read workspace
//! files for the viewer, list the stored sessions and open http(s) links.
use crate::gate::MIN_SHOWN;
use crate::state::write_atomic;
use log10_ui::msg::{FILE_LIMIT, FileRef, SessionMeta};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

/// The screen's own data file: theme, keys, language, named layouts.
pub(crate) const GUI_FILE: &str = "gui.json";

/// `a/b` with plain components only: no root, `.`, `..`, drive or stream names.
fn plain(p: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = p.split('/').collect();
    let ok = !p.is_empty()
        && parts.iter().all(|c| {
            !c.is_empty()
                && *c != "."
                && *c != ".."
                && !c.contains(['\\', ':'])
                && !c.starts_with(' ')
        });
    ok.then_some(parts)
}

/// Home files the screen may read (and, through a confirmation, write).
fn home_file(p: &str, write: bool) -> bool {
    match plain(p).as_deref() {
        Some(["config.json" | "settings.json" | "models.toml" | "AGENTS.md" | "theme.css"]) => true,
        Some(["gui.json"]) => true,
        Some(["roles", f]) => f.ends_with(".toml"),
        Some(["roles", _, "AGENTS.md"]) => true,
        Some(["lang", f]) => f.ends_with(".json"),
        // A key is written once and never read back.
        Some(["keys", _]) => write,
        _ => false,
    }
}

/// The path for `file`, checked: inside its root, and of a kind the page may read or write.
pub(crate) fn resolve(file: &FileRef, home: &Path, write: bool) -> Result<PathBuf, String> {
    let refused = || "このファイルは扱えません".to_owned();
    match file {
        FileRef::Home(p) if home_file(p, write) => Ok(home.join(p)),
        FileRef::Home(_) => Err(refused()),
        FileRef::Place { workspace, path } => {
            let root = Path::new(workspace);
            let writable = matches!(path.as_str(), "AGENTS.md" | ".log10/settings.json");
            if !root.is_absolute() || plain(path).is_none() || (write && !writable) {
                return Err(refused());
            }
            let root = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
            let full = root.join(path);
            // A link inside the workspace must not lead out of it, even when the leaf does not exist yet.
            let mut cur = full.as_path();
            while !cur.exists() {
                if std::fs::symlink_metadata(cur).is_ok_and(|m| m.file_type().is_symlink()) {
                    return Err(refused());
                }
                cur = cur.parent().ok_or_else(refused)?;
            }
            let real = std::fs::canonicalize(cur).map_err(|e| e.to_string())?;
            if real.starts_with(&root)
                && full
                    .components()
                    .all(|c| !matches!(c, Component::ParentDir))
            {
                Ok(full)
            } else {
                Err(refused())
            }
        }
    }
}

/// The file's text, `None` when it does not exist.
pub(crate) fn read(path: &Path) -> Result<Option<String>, String> {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(m) if m.len() > FILE_LIMIT as u64 => return Err("ファイルが大きすぎます".into()),
        Ok(_) => {}
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Writes whole text; a `.json` file must parse first (the Host would refuse it anyway).
pub(crate) fn write(path: &Path, text: &str) -> Result<(), String> {
    if text.len() > FILE_LIMIT {
        return Err("ファイルが大きすぎます".into());
    }
    if path.extension().is_some_and(|e| e == "json")
        && serde_json::from_str::<serde_json::Value>(text).is_err()
    {
        return Err("JSON として読めません".into());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    write_atomic(path, text.as_bytes()).map_err(|e| e.to_string())
}

struct Pending {
    file: FileRef,
    path: PathBuf,
    text: String,
    shown: Instant,
}

/// Proposed settings writes waiting for their confirmation.
#[derive(Default)]
pub(crate) struct Writes {
    pending: HashMap<String, Pending>,
    n: u64,
}

impl Writes {
    pub(crate) fn propose(
        &mut self,
        file: FileRef,
        path: PathBuf,
        text: String,
        now: Instant,
    ) -> String {
        // One pending write per file: a newer proposal replaces the older one.
        self.pending.retain(|_, p| p.file != file);
        self.n += 1;
        let nonce = format!("w{}", self.n);
        self.pending.insert(
            nonce.clone(),
            Pending {
                file,
                path,
                text,
                shown: now,
            },
        );
        nonce
    }

    /// Writes a confirmed proposal (once, and not before it was shown 500 ms).
    pub(crate) fn commit(&mut self, nonce: &str, now: Instant) -> Result<FileRef, String> {
        let p = self
            .pending
            .get(nonce)
            .ok_or("この変更は、もう確定できません")?;
        if now.saturating_duration_since(p.shown) < MIN_SHOWN {
            return Err("変更が出てから 0.5 秒は確定できません".into());
        }
        let p = self
            .pending
            .remove(nonce)
            .ok_or("この変更は、もう確定できません")?;
        write(&p.path, &p.text)?;
        Ok(p.file)
    }
}

/// Stored sessions (`home/store/sessions/*.jsonl`), newest first, at most 500.
pub(crate) fn sessions(home: &Path) -> Vec<SessionMeta> {
    let Ok(dir) = std::fs::read_dir(home.join("store").join("sessions")) else {
        return Vec::new();
    };
    let mut list: Vec<SessionMeta> = dir
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".jsonl")?.to_owned();
            let modified = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            Some(SessionMeta { id, modified })
        })
        .collect();
    list.sort_by_key(|s| std::cmp::Reverse(s.modified));
    list.truncate(500);
    list
}

/// Opens an http(s) URL in the default browser. Anything else is refused.
pub(crate) fn open_url(url: &str) -> Result<(), String> {
    let ok = (url.starts_with("https://") || url.starts_with("http://"))
        && url.len() <= 2048
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"');
    if !ok {
        return Err("開けないリンクです".into());
    }
    #[cfg(windows)]
    let mut cmd = {
        let mut c = std::process::Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.spawn().map(drop).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_settings_files_and_workspace_files_resolve() {
        let home = Path::new("/h");
        let ok = |p: &str, w| resolve(&FileRef::Home(p.into()), home, w).is_ok();
        assert!(
            ok("settings.json", true)
                && ok("roles/code.toml", false)
                && ok("roles/lead/AGENTS.md", true)
        );
        assert!(
            ok("keys/main", true) && !ok("keys/main", false),
            "keys are write-only"
        );
        for bad in [
            "../x",
            "store/sessions/a.jsonl",
            "host.json",
            "/etc/passwd",
            "C:/x",
            "roles/../config.json",
            "",
        ] {
            assert!(!ok(bad, false), "{bad}");
        }
        let ws = std::env::temp_dir().join(format!("log10-files-{}", std::process::id()));
        std::fs::create_dir_all(ws.join("src")).unwrap();
        let place = |p: &str, w| {
            resolve(
                &FileRef::Place {
                    workspace: ws.to_string_lossy().into_owned(),
                    path: p.into(),
                },
                home,
                w,
            )
        };
        assert!(place("src/a.rs", false).is_ok());
        assert!(
            place("src/a.rs", true).is_err(),
            "only instructions and settings are written"
        );
        assert!(place("AGENTS.md", true).is_ok());
        assert!(place("../outside", false).is_err());
        std::fs::remove_dir_all(&ws).ok();
    }

    #[test]
    fn a_write_waits_for_its_confirmation_once() {
        let dir = std::env::temp_dir().join(format!("log10-writes-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut w = Writes::default();
        let t0 = Instant::now();
        let f = FileRef::Home("settings.json".into());
        let n = w.propose(f.clone(), path.clone(), "{\"rules\":[]}".into(), t0);
        assert!(w.commit(&n, t0).is_err(), "too early");
        assert_eq!(w.commit(&n, t0 + MIN_SHOWN), Ok(f.clone()));
        assert!(w.commit(&n, t0 + MIN_SHOWN).is_err(), "once");
        assert_eq!(read(&path).unwrap().as_deref(), Some("{\"rules\":[]}"));
        let bad = w.propose(f, path.clone(), "{not json".into(), t0);
        assert!(w.commit(&bad, t0 + MIN_SHOWN).is_err());
        std::fs::remove_dir_all(&dir).ok();
        assert!(open_url("javascript:alert(1)").is_err());
        assert!(open_url("https://a b").is_err());
    }
}
