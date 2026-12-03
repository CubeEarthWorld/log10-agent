//! gui-state: what the window keeps between runs, in `home/gui-state.json`. The page's part
//! (layout, drafts) is its own JSON text, stored as given and bounded; the shell adds the window's
//! place. Written whole to a new file and renamed over, so a crash leaves the old or the new state.
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Place {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub maximized: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GuiState {
    #[serde(default)]
    pub window: Option<Place>,
    #[serde(default)]
    pub page: Option<String>,
    /// Folders the person picked in the OS dialog: the page may see inside them. The shell
    /// alone writes this (the page's part is `page`).
    #[serde(default)]
    pub roots: Vec<String>,
    /// The workspaces of the stored sessions, as last listed (not saved).
    #[serde(skip)]
    pub seen: Vec<String>,
}

pub(crate) fn path(home: &Path) -> std::path::PathBuf {
    home.join("gui-state.json")
}

/// The saved state; a missing or unreadable file is a fresh start.
pub(crate) fn load(path: &Path) -> GuiState {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub(crate) fn save(path: &Path, state: &GuiState) -> std::io::Result<()> {
    write_atomic(path, &serde_json::to_vec(state)?)
}

/// Writes a new file (owner-only on Unix) next to `path` and renames it over: a crash leaves the
/// old or the new bytes.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no parent folder"))?;
    for p in [parent, path] {
        if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(std::io::Error::other("refusing to write through a symlink"));
        }
    }
    let name = path
        .file_name()
        .map_or_else(Default::default, |n| n.to_string_lossy());
    let tmp = parent.join(format!(".{name}-{}.tmp", std::process::id()));
    std::fs::remove_file(&tmp).ok();
    let written = (|| {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut f = o.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        std::fs::remove_file(&tmp).ok();
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_and_a_bad_file_is_a_fresh_start() {
        let dir = std::env::temp_dir().join(format!("log10-gui-state-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = path(&dir);
        assert_eq!(load(&p), GuiState::default());
        let s = GuiState {
            window: Some(Place {
                x: -5,
                y: 10,
                w: 1200,
                h: 800,
                maximized: false,
            }),
            page: Some(r#"{"drafts":{"g1":"下書き"}}"#.into()),
            roots: vec!["C:/picked".into()],
            seen: Vec::new(),
        };
        save(&p, &s).unwrap();
        assert_eq!(load(&p), s);
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "no temporary file is left");
        std::fs::write(&p, b"{not json").unwrap();
        assert_eq!(load(&p), GuiState::default());
        std::fs::remove_dir_all(&dir).ok();
    }
}
