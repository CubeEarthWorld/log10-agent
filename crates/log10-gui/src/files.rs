//! What the page may touch on disk (ui.md §5 "設定", "ビューア"). Settings pages edit the very
//! files the Host reads, so an edit here equals the same edit in an editor; every write of one goes
//! through a confirmation (a nonce, once), like a card. The page may also read workspace files for
//! the viewer, list the stored sessions and open http(s) links.
use crate::state::write_atomic;
use log10_ui::msg::{FILE_LIMIT, FileRef, SessionMeta};
use std::path::{Component, Path, PathBuf};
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
fn home_file(p: &str) -> bool {
    match plain(p).as_deref() {
        Some(
            [
                "config.json" | "settings.json" | "providers.toml" | "models.toml" | "AGENTS.md"
                | "SYSTEM.md" | "theme.css",
            ],
        ) => true,
        Some(["gui.json"]) => true,
        Some(["roles", f]) => f.ends_with(".toml"),
        Some(["roles", _, "AGENTS.md" | "SYSTEM.md"]) => true,
        Some(["lang", f]) => f.ends_with(".json"),
        // Keys are never files: `keys/<id>` goes to the secret store (shell.rs).
        _ => false,
    }
}

/// The path for `file`, checked: inside its root, and of a kind the page may read or write.
pub(crate) fn resolve(file: &FileRef, home: &Path, write: bool) -> Result<PathBuf, String> {
    let refused = || "このファイルは扱えません".to_owned();
    match file {
        FileRef::Home(p) if home_file(p) => Ok(home.join(p)),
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

/// The media type of a picture or a sound the viewer shows (extensions.md §6.7).
fn media(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        _ => return None,
    })
}

/// A workspace file for the viewer: a picture or a sound as a `data:` URL, else its text.
pub(crate) fn read_view(path: &Path) -> Result<Option<String>, String> {
    use base64::Engine;
    let Some(kind) = media(path) else {
        return read(path);
    };
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(m) if m.len() > 4 * FILE_LIMIT as u64 => return Err("ファイルが大きすぎます".into()),
        Ok(_) => {}
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(Some(format!(
        "data:{kind};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )))
}

/// Writes whole text; an empty non-JSON file removes the override so the built-in default takes effect.
pub(crate) fn write(path: &Path, text: &str) -> Result<(), String> {
    if text.len() > FILE_LIMIT {
        return Err("ファイルが大きすぎます".into());
    }
    let is_json = path.extension().is_some_and(|e| e == "json");
    if !is_json && text.trim().is_empty() {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        };
    }
    if is_json && serde_json::from_str::<serde_json::Value>(text).is_err() {
        return Err("JSON として読めません".into());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    write_atomic(path, text.as_bytes()).map_err(|e| e.to_string())
}

/// How writes that raise trust are confirmed (extensions.md §3.2): an OS dialog the page cannot
/// answer. The browser-served shell has none and refuses them.
#[derive(Default)]
pub(crate) struct Writes {
    pub(crate) confirm: Option<crate::ext::Confirm>,
}

impl Writes {
    /// The desktop window's: the OS dialog.
    #[cfg_attr(
        not(any(windows, target_os = "linux")),
        allow(dead_code, reason = "used by window")
    )]
    pub(crate) fn desktop() -> Self {
        Self {
            confirm: crate::ext::dialog(),
        }
    }
}

/// A file whose change can raise trust (rules, connections and their addresses, keys, roles,
/// the model table): written only after the person's yes outside the page. Instruction texts,
/// the theme and translations are the person's words to the model and screen, written directly.
pub(crate) fn trusted(file: &FileRef) -> bool {
    match file {
        FileRef::Home(p) => !matches!(
            plain(p).as_deref(),
            Some(["AGENTS.md" | "SYSTEM.md" | "theme.css"] | ["lang", _])
                | Some(["roles", _, "AGENTS.md" | "SYSTEM.md"])
        ),
        FileRef::Place { path, .. } => path != "AGENTS.md",
    }
}

fn format_title(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(60).collect()
}

fn session_summary(path: &Path) -> (String, String) {
    use std::io::{BufRead, BufReader};
    let head_title = std::fs::read_to_string(path.with_extension("head"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| {
            v.get("title")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty() && !t.starts_with('/'))
                .map(format_title)
        })
        .unwrap_or_default();
    let Ok(f) = std::fs::File::open(path) else {
        return (String::new(), head_title);
    };
    let mut ws = String::new();
    let mut title = String::new();
    for line in BufReader::new(f).lines().take(60).flatten() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let entry_v = v.get("e").unwrap_or(&v);
        if let Some(w) = entry_v
            .get("admin")
            .and_then(|a| a.get("config"))
            .and_then(|c| c.get("workspace"))
            .and_then(serde_json::Value::as_str)
        {
            ws = w.to_owned();
        }
        if title.is_empty()
            && entry_v.get("said").is_some()
            && let Ok(log10_proto::Entry::Said {
                speaker: log10_proto::Speaker::Operator { .. } | log10_proto::Speaker::Party { .. },
                parts,
                ..
            }) = serde_json::from_value::<log10_proto::Entry>(entry_v.clone())
        {
            for p in parts {
                if let log10_proto::Part::Text(s) = p {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with('/') {
                        title = format_title(trimmed);
                        break;
                    }
                }
            }
        }
        if !ws.is_empty() && !title.is_empty() {
            break;
        }
    }
    if title.is_empty() {
        title = head_title;
    }
    (ws, title)
}

/// Stored sessions (`home/store/sessions/*.jsonl`), newest first, at most 500.
pub(crate) fn sessions(home: &Path) -> Vec<SessionMeta> {
    let Ok(dir) = std::fs::read_dir(home.join("store").join("sessions")) else {
        return Vec::new();
    };
    let mut raw: Vec<(String, u64, PathBuf)> = dir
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
            Some((id, modified, e.path()))
        })
        .collect();
    raw.sort_by_key(|(_, modified, _)| std::cmp::Reverse(*modified));
    raw.truncate(500);
    raw.into_iter()
        .map(|(id, modified, path)| {
            let (workspace, title) = session_summary(&path);
            SessionMeta {
                id,
                modified,
                workspace,
                title,
            }
        })
        .collect()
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

fn clean_dir_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
}

/// `path`, canonical, if it is an existing folder inside one of `roots` (the folders the page may
/// see: the workspaces and what the person picked in the OS dialog, extensions.md §6.7).
pub(crate) fn within(path: &str, roots: &[String]) -> Option<String> {
    let p = Path::new(path);
    if path.is_empty() || !p.is_absolute() {
        return None;
    }
    let real = clean_dir_path(&std::fs::canonicalize(p).ok()?);
    (Path::new(&real).is_dir() && roots.iter().any(|r| Path::new(&real).starts_with(r)))
        .then_some(real)
}

/// Lists non-hidden child directories of `path`, inside the roots (the first root otherwise).
pub(crate) fn list_dirs(path: &str, roots: &[String]) -> (String, Option<String>, Vec<String>) {
    let Some(clean) = within(path, roots).or_else(|| roots.first().cloned()) else {
        return (String::new(), None, Vec::new());
    };
    let p = Path::new(&clean);
    let parent = p
        .parent()
        .filter(|par| roots.iter().any(|r| par.starts_with(r)))
        .map(clean_dir_path);
    let mut dirs: Vec<String> = std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| clean_dir_path(&e.path()))
        .collect();
    dirs.sort_by_key(|a| a.to_lowercase());
    dirs.truncate(200);
    (clean, parent, dirs)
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
                && ok("SYSTEM.md", true)
                && ok("roles/code.toml", false)
                && ok("roles/lead/AGENTS.md", true)
                && ok("roles/lead/SYSTEM.md", true)
        );
        assert!(
            !ok("keys/main", true) && !ok("keys/main", false),
            "keys are never home files"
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
    fn writes_check_json_and_only_instruction_texts_skip_the_confirmation() {
        let dir = std::env::temp_dir().join(format!("log10-writes-{}", std::process::id()));
        let path = dir.join("settings.json");
        write(&path, "{\"rules\":[]}").unwrap();
        assert_eq!(read(&path).unwrap().as_deref(), Some("{\"rules\":[]}"));
        assert!(write(&path, "{not json").is_err());
        // Restoring a non-JSON file to default (empty text) removes the override file.
        let sys_path = dir.join("SYSTEM.md");
        write(&sys_path, "custom").unwrap();
        assert_eq!(read(&sys_path).unwrap().as_deref(), Some("custom"));
        write(&sys_path, "   \n").unwrap();
        assert_eq!(read(&sys_path).unwrap(), None);
        let h = |p: &str| trusted(&FileRef::Home(p.into()));
        for t in [
            "settings.json",
            "providers.toml",
            "config.json",
            "models.toml",
            "roles/code.toml",
            "keys/openai",
        ] {
            assert!(h(t), "{t}");
        }
        for t in [
            "AGENTS.md",
            "SYSTEM.md",
            "roles/lead/SYSTEM.md",
            "lang/fr.json",
        ] {
            assert!(!h(t), "{t}");
        }
        let place = |p: &str| {
            trusted(&FileRef::Place {
                workspace: "/w".into(),
                path: p.into(),
            })
        };
        assert!(place(".log10/settings.json") && !place("AGENTS.md"));
        std::fs::remove_dir_all(&dir).ok();
        assert!(open_url("javascript:alert(1)").is_err());
        assert!(open_url("https://a b").is_err());
    }

    #[test]
    fn sessions_reads_workspace_from_wrapped_log_entry() {
        let dir = std::env::temp_dir().join(format!("log10-sessions-{}", std::process::id()));
        let sdir = dir.join("store").join("sessions");
        std::fs::create_dir_all(&sdir).unwrap();
        let slash = serde_json::json!({
            "e": log10_proto::Entry::Said {
                speaker: log10_proto::Speaker::Operator {
                    id: log10_proto::OperatorId("op".into()),
                    role: log10_proto::RoleName("general".into()),
                },
                parts: vec![log10_proto::Part::Text("/provider opencode".into())],
                labels: log10_proto::Labels::default(),
            },
            "h": "01"
        });
        let ask = serde_json::json!({
            "e": log10_proto::Entry::Said {
                speaker: log10_proto::Speaker::Operator {
                    id: log10_proto::OperatorId("op".into()),
                    role: log10_proto::RoleName("general".into()),
                },
                parts: vec![log10_proto::Part::Text("Fix   the layout\nnow".into())],
                labels: log10_proto::Labels::default(),
            },
            "h": "02"
        });
        std::fs::write(
            sdir.join("s1.jsonl"),
            format!(
                "{{\"e\":{{\"admin\":{{\"config\":{{\"workspace\":\"C:/proj\"}}}}}},\"h\":\"00\"}}\n{slash}\n{ask}\n"
            ),
        )
        .unwrap();
        let list = sessions(&dir);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "s1");
        assert_eq!(list[0].workspace, "C:/proj");
        assert_eq!(list[0].title, "Fix the layout now");
    }

    #[test]
    fn list_dirs_stays_inside_the_roots() {
        let dir = std::env::temp_dir().join(format!("log10-dirs-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("beta")).unwrap();
        std::fs::create_dir_all(dir.join("alpha")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        std::fs::write(dir.join("file.txt"), "x").unwrap();
        let root = clean_dir_path(&std::fs::canonicalize(&dir).unwrap());
        let roots = [root.clone()];
        let (path, parent, dirs) = list_dirs(&dir.to_string_lossy(), &roots);
        // A folder outside the roots shows the first root instead; the root has no parent here.
        let outside = list_dirs(&std::env::temp_dir().to_string_lossy(), &roots);
        let (inner, inner_parent, _) = list_dirs(&dir.join("alpha").to_string_lossy(), &roots);
        assert!(within(&std::env::temp_dir().to_string_lossy(), &roots).is_none());
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(outside.0, root);
        assert!(parent.is_none());
        assert!(inner.ends_with("alpha") && inner_parent == Some(root));
        assert!(path.ends_with(&format!("log10-dirs-{}", std::process::id())));
        let names: Vec<_> = dirs
            .iter()
            .filter_map(|d| {
                Path::new(d)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .collect();
        assert_eq!(names, ["alpha", "beta"]);
    }

    #[test]
    #[ignore]
    fn perf_bench() {
        use std::hint::black_box;
        use std::io::Write;
        use std::time::Instant;
        let dir = std::env::temp_dir().join(format!("log10-gui-perf-{}", std::process::id()));
        let sess = dir.join("store").join("sessions");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&sess).ok();
        let line_ws = r#"{"e":{"admin":{"config":{"workspace":"C:/proj"}}},"h":"00"}"#;
        let line_turn = r#"{"e":{"turn":{"text":"working","reasoning":[],"calls":[],"usage":{"input":0,"output":0,"cache_read":0,"cache_write":0},"model":"m"}},"h":"01"}"#;
        let line_said = r#"{"e":{"said":{"speaker":{"operator":{"id":"o","role":"owner"}},"parts":[{"text":"Fix layout"}],"labels":[]}},"h":"02"}"#;
        let mut body = String::new();
        body.push_str(line_ws);
        body.push('\n');
        for _ in 0..30 {
            body.push_str(line_turn);
            body.push('\n');
        }
        body.push_str(line_said);
        body.push('\n');
        for i in 0..600 {
            std::fs::write(sess.join(format!("s{i:04}.jsonl")), &body).ok();
        }
        let t0 = Instant::now();
        for _ in 0..3 {
            let list = sessions(&dir);
            black_box(list.len());
        }
        let sessions_us = t0.elapsed().as_micros();
        std::fs::remove_dir_all(&dir).ok();
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "gui_sessions_600_files (3x)        {sessions_us:>8} us"
        )
        .ok();
    }
}
