//! Extension units (extensions.md §2–§3): one folder with a manifest is one unit, built in or
//! installed. The state table `home/extensions.json` is the only place their state lives; it is
//! written by the functions here alone ([`crate::settings::update`]). Which units work is one
//! function, [`active`]: the tool list, a person's calls and `session_context` all go through it.
//!
//! An installed unit is read only from the folder of its approved version
//! (`home/extensions/<id>/<hash>/`), and every file is compared with the table of hashes made
//! at approval ([`Approved`]): a file changed after approval is not read.

use crate::settings;
use crate::tool::Home;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// `home/extensions.json`.
pub const STATE_FILE: &str = "extensions.json";
/// The tool names of the extensions a Host shares between generations (built in), written by
/// the Host at every generation: a front that builds no registry checks a unit against it.
pub const REGISTERED: &str = "cache/registered-tools.json";

/// The names in [`REGISTERED`]; none when no Host has written it yet (then the Host's own load
/// still leaves a clashing unit out, §2.2).
pub fn registered_tools(home: &Path) -> BTreeSet<String> {
    crate::tool::read_text(&home.join(REGISTERED))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Writes [`REGISTERED`] (whole, or not at all).
pub fn write_registered(home: &Path, names: &BTreeSet<String>) -> Result<(), String> {
    let path = home.join(REGISTERED);
    let fail = |e: std::io::Error| format!("{REGISTERED}: {}", e.kind());
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(fail)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(names).map_err(|e| e.to_string())?).map_err(fail)?;
    std::fs::rename(&tmp, &path).map_err(fail)
}
/// `home/extensions/<id>/<hash>/`.
pub const DIR: &str = "extensions";
/// The group of an installed unit's tools: `unit:<id>`.
pub const GROUP: &str = "unit:";
/// The built-in unit whose row holds the approvals of the home's own MCP servers.
pub const MCP: &str = "mcp";

/// Parses a version (a folder) as loading does and refuses names that clash with what is
/// registered (tools, roles, MCP servers); returns the hashes of its MCP servers' commands, which
/// the approval pins (§2.2). Install runs it too, so a version that would not load is not kept.
pub type Check<'a> = dyn Fn(&Path) -> Result<BTreeSet<String>, String> + 'a;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnOff {
    #[default]
    On,
    Off,
}

/// One item of a unit's settings page; the value is in the state table, a `secret` in the
/// secrets port (`ext/<id>/<key>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub choices: Vec<String>,
}

/// `extension.toml` (§2.1). Every text in it is untrusted: cut and cleaned on parse.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: OnOff,
    #[serde(default)]
    pub needs: Vec<String>,
    /// A screen part only (statistics...). Built-in units only.
    #[serde(default)]
    pub front: bool,
    #[serde(default)]
    pub settings: Vec<Setting>,
    /// Built-in units only: connections, downloadable models, engines the Host starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<toml::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<toml::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub engines: Vec<toml::Value>,
    /// The unit casts votes (a Rust `Extension::vote`): only a person turns it off, and it may
    /// not have `needs`. Set by the build, never read from a file.
    #[serde(skip)]
    pub votes: bool,
    /// The unit registers tools (a built-in unit's, set by the build like `votes`): turning it
    /// on is a person's (§2.4).
    #[serde(skip)]
    pub tools: bool,
}

/// The setting types of §2.1; a manifest naming another is refused.
pub const SETTING_KINDS: [&str; 8] = [
    "string",
    "bool",
    "int",
    "choice",
    "secret",
    "file",
    "embed-model",
    "model",
];

/// `^[a-z0-9-]{1,48}$`.
pub fn id_ok(id: &str) -> bool {
    (1..=48).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Manifest {
    /// A built-in unit with nothing but its id (a Rust extension that brings no manifest).
    pub fn builtin(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            name: id.to_owned(),
            ..Self::default()
        }
    }

    /// Parses an installed unit's manifest: the built-in-only fields are refused.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut m: Self =
            toml::from_str(text).map_err(|e| format!("extension.toml: {}", e.message()))?;
        if !id_ok(&m.id) {
            return Err(format!("extension.toml: invalid id `{}`", clean(&m.id, 48)));
        }
        if m.front || !m.models.is_empty() || !m.engines.is_empty() {
            return Err(
                "extension.toml: `front`, `models` and `engines` are for built-in units".into(),
            );
        }
        if let Some(s) = m
            .settings
            .iter()
            .find(|s| !SETTING_KINDS.contains(&s.kind.as_str()))
        {
            return Err(format!(
                "extension.toml: setting `{}` has an unknown type `{}`",
                clean(&s.key, 48),
                clean(&s.kind, 24)
            ));
        }
        m.name = clean(&m.name, 80);
        m.description = clean(&m.description, 160);
        m.version = clean(&m.version, 40);
        for s in &mut m.settings {
            s.label = clean(&s.label, 80);
        }
        Ok(m)
    }
}

/// Untrusted text for a list or a dialog: control and direction-changing characters become
/// spaces, cut to `max` bytes.
pub fn clean(s: &str, max: usize) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let s: String = s.chars().map(|c| if hidden(c) { ' ' } else { c }).collect();
    let mut n = max.min(s.len());
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s.get(..n).unwrap_or_default().trim().to_owned()
}

fn yes() -> bool {
    true
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_true(b: &bool) -> bool {
    *b
}

/// One unit's row of the state table (§2.3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// `None`: the manifest's `default` (built-in units).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// False: nothing of the unit is shown to the model (its tools, skills, instructions).
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub model: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, Value>,
    /// Installed units: where it came from, a random id made at install, the newest version
    /// installed and the approved one, and the approved version's file hashes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
    /// The approved MCP commands (their hashes): an installed unit's servers, pinned with its
    /// approval; on the `mcp` row, the home's own servers (`/mcp-approve`).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub mcp: BTreeSet<String>,
    /// An approved version whose files changed after approval: not read until installed again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tampered: Option<String>,
    /// The names (`SecretName` text) of the secrets stored for it, each recorded before it is
    /// stored: a store may not list its entries, so a removal deletes by these (§5.1).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub secrets: BTreeSet<String>,
    /// A removal that could not delete a secret yet: nothing of the unit works, and the next
    /// start tries again ([`finish_removals`]).
    #[serde(default, skip_serializing_if = "is_false")]
    pub removing: bool,
}

pub type State = BTreeMap<String, Row>;

pub fn state_path(home: &Path) -> PathBuf {
    home.join(STATE_FILE)
}

/// The table as a [`Home`] reads it; a broken file reads as empty (nothing installed works).
pub fn state(home: &dyn Home) -> State {
    home.read(STATE_FILE)
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The hash of one file's bytes.
pub fn file_hash(bytes: &[u8]) -> String {
    format!("b3:{}", blake3::hash(bytes).to_hex())
}

/// Every file under `dir` (relative paths with `/`, sorted) and its hash. Links are not
/// followed.
pub fn files(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) -> Result<(), String> {
        let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {}", dir.display(), e.kind()))?;
        for e in rd {
            let e = e.map_err(|e| e.kind().to_string())?;
            let t = e.file_type().map_err(|e| e.kind().to_string())?;
            let p = e.path();
            if t.is_dir() {
                walk(root, &p, out)?;
            } else if t.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .map_err(|_| "path".to_owned())?
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                let bytes = std::fs::read(&p).map_err(|e| format!("{rel}: {}", e.kind()))?;
                out.insert(rel, file_hash(&bytes));
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
}

/// A unit's hash: blake3 over every file's path and hash, in path order (§2.2).
pub fn unit_hash(files: &BTreeMap<String, String>) -> String {
    let mut h = blake3::Hasher::new();
    for (path, hash) in files {
        h.update(&(path.len() as u64).to_le_bytes());
        h.update(path.as_bytes());
        h.update(hash.as_bytes());
    }
    format!("b3:{}", h.finalize().to_hex())
}

/// The folder name of a version: the hash without its `b3:`.
pub fn version_dir(id: &str, hash: &str) -> String {
    format!("{DIR}/{id}/{}", hash.trim_start_matches("b3:"))
}

/// An installed unit's approved version, as the declared extensions read it. Every read is
/// checked against the table made at approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approved {
    pub id: String,
    /// `extensions/<id>/<hash>` under the home.
    pub dir: String,
    files: BTreeMap<String, String>,
    /// The hashes of its MCP servers' commands approved with it.
    pub mcp: BTreeSet<String>,
}

impl Approved {
    /// The text of `rel` (a path inside the unit), when it is in the table and unchanged.
    pub fn read(&self, home: &dyn Home, rel: &str) -> Option<String> {
        let want = self.files.get(rel)?;
        let bytes = home.read_bytes(&format!("{}/{rel}", self.dir))?;
        if file_hash(&bytes) != *want {
            return None;
        }
        let body = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(&bytes);
        String::from_utf8(body.to_vec()).ok()
    }

    /// The names directly under `rel` that the table holds files for, sorted.
    pub fn list(&self, rel: &str) -> Vec<String> {
        let prefix = if rel.is_empty() {
            String::new()
        } else {
            format!("{rel}/")
        };
        let names: BTreeSet<String> = self
            .files
            .keys()
            .filter_map(|p| p.strip_prefix(&prefix))
            .filter_map(|r| r.split('/').next())
            .map(str::to_owned)
            .collect();
        names.into_iter().collect()
    }

    /// Every file of the version is as approved (before a command or a server runs).
    pub fn intact(&self, home: &dyn Home) -> bool {
        self.files.iter().all(|(rel, want)| {
            home.read_bytes(&format!("{}/{rel}", self.dir))
                .is_some_and(|b| file_hash(&b) == *want)
        })
    }
}

/// The installed units that have an approved, untampered version, by id. Whether they work in
/// a session is [`active`]'s question.
pub fn approved(home: &dyn Home) -> Vec<Approved> {
    state(home)
        .into_iter()
        .filter_map(|(id, r)| {
            let hash = r.approved?;
            if !id_ok(&id) || r.removing || r.tampered.as_deref() == Some(hash.as_str()) {
                return None;
            }
            Some(Approved {
                dir: version_dir(&id, &hash),
                id,
                files: r.files,
                mcp: r.mcp,
            })
        })
        .collect()
}

/// One unit as the lists show it.
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub manifest: Manifest,
    pub builtin: bool,
    pub row: Row,
}

impl Unit {
    pub fn enabled(&self) -> bool {
        self.row
            .enabled
            .unwrap_or(self.builtin && self.manifest.default == OnOff::On)
    }

    /// The name its `secret` setting `key` is kept under. An installed unit's holds its
    /// `install` id: a unit removed and installed again under the same id never reads it.
    pub fn secret(&self, home: &Path, key: &str) -> Result<crate::secrets::SecretName, String> {
        let hid = crate::secrets::HomeId::load(home)?;
        Ok(crate::secrets::SecretName::unit(
            &hid,
            &self.manifest.id,
            self.row.install.as_deref(),
            key,
        ))
    }

    /// An installed unit has an approved version not changed since.
    pub fn usable(&self) -> bool {
        self.builtin
            || !self.row.removing
                && self
                    .row
                    .approved
                    .as_ref()
                    .is_some_and(|a| self.row.tampered.as_ref() != Some(a))
    }
}

/// Built-in units (from the build) and installed ones (the state table and the manifest of each
/// one's newest version). An installed row whose id is also built in is left out: the built-in
/// unit wins (§2.2).
pub fn units(home: &Path, builtins: &[Manifest]) -> Vec<Unit> {
    let st: State = settings_load(home);
    let mut out: Vec<Unit> = builtins
        .iter()
        .map(|m| Unit {
            manifest: m.clone(),
            builtin: true,
            row: st.get(&m.id).cloned().unwrap_or_else(|| Row {
                model: true,
                ..Row::default()
            }),
        })
        .collect();
    for (id, row) in st {
        if builtins.iter().any(|m| m.id == id) || !id_ok(&id) {
            continue;
        }
        let shown = row.approved.as_ref().or(row.hash.as_ref());
        let manifest = shown
            .and_then(|h| {
                crate::tool::read_text(&home.join(version_dir(&id, h)).join("extension.toml")).ok()
            })
            .and_then(|t| Manifest::parse(&t).ok())
            .unwrap_or_else(|| Manifest::builtin(&id));
        out.push(Unit {
            manifest,
            builtin: false,
            row,
        });
    }
    out
}

fn settings_load(home: &Path) -> State {
    crate::tool::read_text(&state_path(home))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The ids of the units that work (§2.3): enabled, usable, and every `needs` working. A unit in
/// a `needs` cycle does not work (approval refuses cycles, so this is a backstop).
pub fn active(units: &[Unit]) -> BTreeSet<String> {
    fn go<'a>(
        id: &'a str,
        by: &BTreeMap<&'a str, &'a Unit>,
        seen: &mut BTreeMap<&'a str, Option<bool>>,
    ) -> bool {
        match seen.get(id) {
            Some(Some(v)) => return *v,
            Some(None) => return false,
            None => {}
        }
        seen.insert(id, None);
        let v = by.get(id).is_some_and(|u| {
            u.enabled() && u.usable() && u.manifest.needs.iter().all(|n| go(n.as_str(), by, seen))
        });
        seen.insert(id, Some(v));
        v
    }
    let by: BTreeMap<&str, &Unit> = units.iter().map(|u| (u.manifest.id.as_str(), u)).collect();
    let mut seen = BTreeMap::new();
    units
        .iter()
        .map(|u| u.manifest.id.as_str())
        .filter(|id| go(id, &by, &mut seen))
        .map(str::to_owned)
        .collect()
}

/// The working units whose text the model is shown (`model = true`).
pub fn shown(units: &[Unit]) -> BTreeSet<String> {
    let on = active(units);
    units
        .iter()
        .filter(|u| u.row.model && on.contains(&u.manifest.id))
        .map(|u| u.manifest.id.clone())
        .collect()
}

/// Who asks for an operation (§2.4): a person through a confirmation outside the screen, or a
/// front (a screen, a CLI without a terminal) that may only lower trust.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    Person,
    Front,
}

fn find<'a>(units: &'a [Unit], id: &str) -> Result<&'a Unit, String> {
    units
        .iter()
        .find(|u| u.manifest.id == id)
        .ok_or_else(|| format!("no extension `{id}`"))
}

/// What a unit's files bring, in the order the screens show it.
pub fn brings(files: &[String]) -> Vec<String> {
    let kinds = [
        ("tools", "tools/"),
        ("skills", "skills/"),
        ("roles", "roles/"),
        ("bin", "bin/"),
    ];
    let mut out: Vec<String> = kinds
        .iter()
        .filter(|(_, p)| files.iter().any(|f| f.starts_with(p)))
        .map(|(k, _)| (*k).to_owned())
        .collect();
    if files.iter().any(|f| f == "mcp.toml" || f == ".mcp.json") {
        out.push("mcp".into());
    }
    if files.iter().any(|f| f == "AGENTS.md") {
        out.push("instructions".into());
    }
    out
}

/// A command that fetches what it runs anew each time (`npx`, `uvx`...): its content is not
/// pinned by any approval (§2.2: the card says so).
pub fn unpinned(program: &str) -> bool {
    let first = program.split_whitespace().next().unwrap_or_default();
    let stem = Path::new(first)
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase());
    matches!(
        stem.as_deref(),
        Some("npx" | "uvx" | "bunx" | "pnpx" | "pipx")
    )
}

/// `brings` holds something that runs or reaches outside (tools, `bin/`, MCP).
pub fn runs(brings: &[String]) -> bool {
    brings
        .iter()
        .any(|b| matches!(b.as_str(), "tools" | "bin" | "mcp"))
}

/// What a unit brings that runs or reaches outside (tools, MCP, `bin/`): turning it on is a
/// person's (§2.4). A built-in unit's is told by the build (`votes` or tools); an installed one's
/// by its approved files.
pub fn brings_code(u: &Unit) -> bool {
    if u.builtin {
        return u.manifest.votes || u.manifest.tools;
    }
    let files: Vec<String> = u.row.files.keys().cloned().collect();
    runs(&brings(&files))
}

/// Turns a unit on or off for new sessions.
pub fn set_enabled(
    home: &Path,
    builtins: &[Manifest],
    who: Who,
    id: &str,
    on: bool,
) -> Result<(), String> {
    let all = units(home, builtins);
    let u = find(&all, id)?;
    if on {
        if !u.usable() {
            return Err(format!("`{id}` is not approved"));
        }
        if who == Who::Front && brings_code(u) {
            return Err(format!("turning on `{id}` needs a person's confirmation"));
        }
    } else if who == Who::Front && u.builtin && u.manifest.votes {
        return Err(format!(
            "turning off `{id}` removes its votes: a person must confirm"
        ));
    }
    settings::update(&state_path(home), |s: &mut State| {
        s.entry(id.to_owned())
            .or_insert_with(|| Row {
                model: true,
                ..Row::default()
            })
            .enabled = Some(on);
        Ok(())
    })
}

/// Shows a unit to the model or not, for new sessions. Votes are not touched.
pub fn set_model(home: &Path, builtins: &[Manifest], id: &str, on: bool) -> Result<(), String> {
    find(&units(home, builtins), id)?;
    settings::update(&state_path(home), |s: &mut State| {
        s.entry(id.to_owned())
            .or_insert_with(|| Row {
                model: true,
                ..Row::default()
            })
            .model = on;
        Ok(())
    })
}

/// A key-looking value (a long run of letters and digits with a known prefix or no spaces).
fn looks_like_key(s: &str) -> bool {
    let s = s.trim();
    let known = [
        "sk-", "sk_", "ghp_", "gho_", "xoxb-", "xoxp-", "AIza", "hf_", "glpat-",
    ];
    known.iter().any(|p| s.starts_with(p))
        || (s.len() >= 32
            && !s.contains(char::is_whitespace)
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)))
}

/// Sets a value of the unit's settings page, checked against the manifest's type. A `secret`
/// goes to the secrets port, never here.
pub fn set_setting(
    home: &Path,
    builtins: &[Manifest],
    id: &str,
    key: &str,
    value: Value,
) -> Result<(), String> {
    let all = units(home, builtins);
    let u = find(&all, id)?;
    let s = u
        .manifest
        .settings
        .iter()
        .find(|s| s.key == key)
        .ok_or_else(|| format!("`{id}` has no setting `{key}`"))?;
    let ok = match s.kind.as_str() {
        "secret" => {
            return Err(format!(
                "`{key}` is a secret: it is kept in the secrets store"
            ));
        }
        "bool" => value.is_boolean(),
        "int" => value.is_i64() || value.is_u64(),
        "choice" => value
            .as_str()
            .is_some_and(|v| s.choices.iter().any(|c| c == v)),
        _ => value.is_string(),
    };
    if !ok {
        return Err(format!("`{key}` takes a {}", s.kind));
    }
    // Every text but a manifest's own choices: a key typed into any of them stays in plain text.
    if s.kind != "choice" && value.as_str().is_some_and(looks_like_key) {
        return Err(format!(
            "`{key}` looks like a key: keys go to the secrets store"
        ));
    }
    settings::update(&state_path(home), |st: &mut State| {
        st.entry(id.to_owned())
            .or_insert_with(|| Row {
                model: true,
                ..Row::default()
            })
            .settings
            .insert(key.to_owned(), value);
        Ok(())
    })
}

/// An installed unit's version as a not yet approved one (the version `hash` of unit `id`), for
/// [`Check`]s that load it the way an approved one is loaded.
pub fn candidate(home: &Path, id: &str, hash: &str) -> Result<Approved, String> {
    let dir = version_dir(id, hash);
    Ok(Approved {
        id: id.to_owned(),
        files: files(&home.join(&dir))?,
        dir,
        mcp: BTreeSet::new(),
    })
}

/// Approves the version whose hash the person saw (§2.2): refused when the folder's hash is not
/// `hash` now, when a `needs` cycle would form among approved versions, or when `check` refuses
/// it (a name clash). Records the file table and the MCP commands `check` returned; the unit is
/// enabled.
pub fn approve(
    home: &Path,
    builtins: &[Manifest],
    id: &str,
    hash: &str,
    check: &Check<'_>,
) -> Result<(), String> {
    if builtins.iter().any(|m| m.id == id) {
        return Err(format!("`{id}` is built in"));
    }
    let dir = home.join(version_dir(id, hash));
    let table = files(&dir)?;
    if unit_hash(&table) != hash {
        return Err(format!(
            "`{id}` changed since it was shown: look at it again"
        ));
    }
    let manifest = crate::tool::read_text(&dir.join("extension.toml"))
        .map_err(|e| format!("extension.toml: {}", e.kind()))
        .and_then(|t| Manifest::parse(&t))?;
    if manifest.id != id {
        return Err(format!("the manifest names `{}`, not `{id}`", manifest.id));
    }
    let mcp = check(&dir)?;
    // A cycle among approved versions, counting this one.
    let mut all = units(home, builtins);
    all.retain(|u| u.usable() || u.manifest.id == id);
    if let Some(u) = all.iter_mut().find(|u| u.manifest.id == id) {
        u.manifest = manifest.clone();
    }
    if cycle(&all, id) {
        return Err(format!("`{id}` would need itself through `needs`"));
    }
    settings::update(&state_path(home), |s: &mut State| {
        let r = s
            .get_mut(id)
            .ok_or_else(|| format!("`{id}` is not installed"))?;
        // Only the newest version: an older folder left on disk is not a version to approve.
        if r.hash.as_deref() != Some(hash) {
            return Err(format!(
                "`{id}` {hash} is not its newest version: look at it again"
            ));
        }
        if r.removing {
            return Err(format!("`{id}` is being removed"));
        }
        r.approved = Some(hash.to_owned());
        r.files = table;
        r.mcp = mcp;
        r.tampered = None;
        r.enabled = Some(true);
        Ok(())
    })
}

/// Deletes the version folders nothing needs (§2.2): not a unit's approved or newest version,
/// nor one in `in_use` (`extensions/<id>/<hash>`, read by a live session's generation), and
/// what an interrupted removal left. The Host calls it at each new generation (its start
/// included). It holds the state table's lock (writing the table back unchanged), and an
/// install records its folder under that lock only if the folder is still there: no row ever
/// names a missing version (an update placed at that moment says "try again").
pub fn prune_versions(home: &Path, in_use: &BTreeSet<String>) -> Result<(), String> {
    // No table, nothing installed: no table is written either.
    if !state_path(home).exists() {
        return Ok(());
    }
    settings::update(&state_path(home), |st: &mut State| {
        let Ok(rd) = std::fs::read_dir(home.join(DIR)) else {
            return Ok(());
        };
        for unit in rd.flatten() {
            let name = unit.file_name().to_string_lossy().into_owned();
            if name.starts_with(".trash-") {
                std::fs::remove_dir_all(unit.path()).ok();
                continue;
            }
            // An install in progress (`.tmp-`, or a first version not yet recorded): left.
            let Some(row) = st.get(&name) else {
                continue;
            };
            let keep: Vec<String> = [&row.approved, &row.hash]
                .into_iter()
                .flatten()
                .map(|h| version_dir(&name, h))
                .collect();
            for v in std::fs::read_dir(unit.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let rel = format!("{DIR}/{name}/{}", v.file_name().to_string_lossy());
                if !keep.contains(&rel) && !in_use.contains(&rel) {
                    std::fs::remove_dir_all(v.path()).ok();
                }
            }
        }
        Ok(())
    })
}

/// Version `hash` of the installed unit `id` as its approval card shows it (§2.2): that
/// version's own manifest and file list, read from its folder (refused when the folder's hash
/// is not `hash`).
pub fn version(home: &Path, id: &str, hash: &str) -> Result<(Manifest, Vec<String>), String> {
    let dir = home.join(version_dir(id, hash));
    let table = files(&dir)?;
    if unit_hash(&table) != hash {
        return Err(format!(
            "`{id}` changed since it was shown: look at it again"
        ));
    }
    let m = crate::tool::read_text(&dir.join("extension.toml"))
        .map_err(|e| format!("extension.toml: {}", e.kind()))
        .and_then(|t| Manifest::parse(&t))?;
    Ok((m, table.into_keys().collect()))
}

fn cycle(units: &[Unit], start: &str) -> bool {
    let by: BTreeMap<&str, &Unit> = units.iter().map(|u| (u.manifest.id.as_str(), u)).collect();
    let mut stack: Vec<&str> = by
        .get(start)
        .map(|u| u.manifest.needs.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let mut seen = BTreeSet::new();
    while let Some(n) = stack.pop() {
        if n == start {
            return true;
        }
        if seen.insert(n)
            && let Some(u) = by.get(n)
        {
            stack.extend(u.manifest.needs.iter().map(String::as_str));
        }
    }
    false
}

/// A path inside a unit that every OS stores as written (§4.3): relative, `/`-separated, no
/// `..`, drive, reserved name, trailing dot or space, `:` or control character.
pub fn path_ok(p: &str) -> bool {
    const RESERVED: [&str; 22] = [
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
        "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];
    !p.is_empty()
        && p.len() <= 240
        && !p.starts_with('/')
        && p.split('/').all(|s| {
            let stem = s.split('.').next().unwrap_or_default().to_ascii_lowercase();
            !s.is_empty()
                && s != "."
                && s != ".."
                && !s.ends_with(['.', ' '])
                && !s.contains([':', '\\', '*', '?', '"', '<', '>', '|'])
                && !s.chars().any(char::is_control)
                && !RESERVED.contains(&stem.as_str())
        })
}

/// [`install_checked`] without a [`Check`]: for tests and callers that check nothing the
/// registry holds.
pub fn install_files(
    home: &Path,
    builtins: &[Manifest],
    source: &str,
    files: &BTreeMap<String, Vec<u8>>,
    update: bool,
) -> Result<(String, String), String> {
    install_checked(home, builtins, source, files, update, &|_| {
        Ok(BTreeSet::new())
    })
}

/// Places a version's files as a pending version (§2.4 install and update): nothing of it is
/// read until a person approves its hash. `update` false refuses a unit that is installed
/// already; true refuses one that is not, and keeps the approved version in use meanwhile.
/// `check` loads the placed version as loading would; when it refuses, the folder is taken away
/// again and nothing is recorded. Returns the unit's id and the version's hash.
pub fn install_checked(
    home: &Path,
    builtins: &[Manifest],
    source: &str,
    files: &BTreeMap<String, Vec<u8>>,
    update: bool,
    check: &Check<'_>,
) -> Result<(String, String), String> {
    let text = files
        .get("extension.toml")
        .ok_or("no extension.toml")
        .and_then(|b| std::str::from_utf8(b).map_err(|_| "extension.toml is not UTF-8"))?;
    let m = Manifest::parse(text)?;
    if builtins.iter().any(|b| b.id == m.id) {
        return Err(format!("`{}` is a built-in unit's id", m.id));
    }
    if let Some(bad) = files.keys().find(|p| !path_ok(p)) {
        return Err(format!("a file path is not allowed: {}", clean(bad, 80)));
    }
    let st = settings_load(home);
    if st.get(&m.id).is_some_and(|r| r.removing) {
        return Err(format!(
            "`{}` is being removed: run its removal again first",
            m.id
        ));
    }
    let installed = st.contains_key(&m.id);
    if installed && !update {
        return Err(format!("`{}` is installed already: use update", m.id));
    }
    if !installed && update {
        return Err(format!("`{}` is not installed", m.id));
    }
    let table: BTreeMap<String, String> = files
        .iter()
        .map(|(p, b)| (p.clone(), file_hash(b)))
        .collect();
    let hash = unit_hash(&table);
    let dir = home.join(version_dir(&m.id, &hash));
    let placed_now = !dir.is_dir();
    if placed_now {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
        let tmp = home.join(DIR).join(format!(
            ".tmp-{}",
            nonce.iter().map(|b| format!("{b:02x}")).collect::<String>()
        ));
        let fail = |e: std::io::Error| format!("{}: {}", m.id, e.kind());
        let placed = (|| {
            for (p, b) in files {
                let f = tmp.join(p);
                if let Some(d) = f.parent() {
                    std::fs::create_dir_all(d).map_err(fail)?;
                }
                std::fs::write(&f, b).map_err(fail)?;
            }
            std::fs::create_dir_all(home.join(DIR).join(&m.id)).map_err(fail)?;
            std::fs::rename(&tmp, &dir).map_err(fail)
        })();
        if placed.is_err() {
            std::fs::remove_dir_all(&tmp).ok();
        }
        placed?;
    }
    if let Err(e) = check(&dir) {
        if placed_now {
            std::fs::remove_dir_all(&dir).ok();
            // The unit's folder too, when this was its only version.
            std::fs::remove_dir(home.join(DIR).join(&m.id)).ok();
        }
        return Err(e);
    }
    let mut install = [0u8; 8];
    getrandom::fill(&mut install).map_err(|e| e.to_string())?;
    let install: String = install.iter().map(|b| format!("{b:02x}")).collect();
    settings::update(&state_path(home), |s: &mut State| {
        // A pruning in between took it (it was not recorded yet): nothing is recorded.
        if !dir.is_dir() {
            return Err(format!("`{}` was not placed: try again", m.id));
        }
        let r = s.entry(m.id.clone()).or_insert_with(|| Row {
            model: true,
            install: Some(install),
            ..Row::default()
        });
        r.source = Some(source.to_owned());
        r.version = Some(m.version.clone());
        r.hash = Some(hash.clone());
        Ok(())
    })?;
    Ok((m.id, hash))
}

/// Marks an approved version as changed after approval: it is not read again until installed
/// anew. The approval record stays.
pub fn mark_tampered(home: &Path, id: &str, hash: &str) {
    settings::update(&state_path(home), |s: &mut State| {
        if let Some(r) = s.get_mut(id)
            && r.approved.as_deref() == Some(hash)
        {
            r.tampered = Some(hash.to_owned());
        }
        Ok(())
    })
    .ok();
}

/// Removes an installed unit's folders, then its row ([`remove_unit`] deletes its secrets
/// first). The folders are moved aside before the row goes: a folder that cannot be moved (a
/// file held open) leaves everything as it was, so running it again retries.
pub(crate) fn remove(home: &Path, builtins: &[Manifest], id: &str) -> Result<(), String> {
    if builtins.iter().any(|m| m.id == id) {
        return Err(format!("`{id}` is built in: turn it off instead"));
    }
    find(&units(home, builtins), id)?;
    let dir = home.join(DIR).join(id);
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
    let trash = home.join(DIR).join(format!(
        ".trash-{}",
        nonce.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ));
    let moved = match std::fs::rename(&dir, &trash) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(format!("{id}: {}", e.kind())),
    };
    if let Err(e) = settings::update(&state_path(home), |s: &mut State| {
        s.remove(id);
        Ok(())
    }) {
        if moved {
            std::fs::rename(&trash, &dir).ok();
        }
        return Err(e);
    }
    // The row is gone, so nothing reads the moved folder; a failure here only leaves it behind.
    std::fs::remove_dir_all(&trash).ok();
    Ok(())
}

/// Records that a secret is about to be stored for unit `id` (§5.1): called before the store
/// is written, so a removal finds it even in a store that cannot list its entries.
pub fn record_secret(
    home: &Path,
    id: &str,
    name: &crate::secrets::SecretName,
) -> Result<(), String> {
    settings::update(&state_path(home), |s: &mut State| {
        s.entry(id.to_owned())
            .or_insert_with(|| Row {
                model: true,
                ..Row::default()
            })
            .secrets
            .insert(name.as_str().to_owned());
        Ok(())
    })
}

/// Removes an installed unit (§2.4, §5.1). The row is marked `removing` first (nothing of the
/// unit works from then on); then every secret recorded for it, its settings' and its
/// connections' keys are deleted; then its folders and its row ([`remove`]). When a secret
/// cannot be deleted the row stays `removing` and the error says so: running it again, or the
/// next start ([`finish_removals`]), tries again.
pub async fn remove_unit(
    home: &Path,
    builtins: &[Manifest],
    id: &str,
    secrets: &dyn crate::secrets::Secrets,
) -> Result<(), String> {
    use crate::secrets::{HomeId, SecretName};
    if builtins.iter().any(|m| m.id == id) {
        return Err(format!("`{id}` is built in: turn it off instead"));
    }
    let all = units(home, builtins);
    let u = find(&all, id)?;
    let hid = HomeId::load(home)?;
    let mut names: Vec<(String, SecretName)> = u
        .row
        .secrets
        .iter()
        .map(|n| ("a recorded one".to_owned(), SecretName::recorded(n)))
        .collect();
    for s in u.manifest.settings.iter().filter(|s| s.kind == "secret") {
        names.push((s.key.clone(), u.secret(home, &s.key)?));
    }
    for p in &u.manifest.providers {
        let (Some(n), Some(url)) = (
            p.get("name").and_then(toml::Value::as_str),
            p.get("base_url").and_then(toml::Value::as_str),
        ) else {
            continue;
        };
        let conn = format!("{id}/{n}");
        if let Ok(sn) = SecretName::provider(&hid, &conn, url) {
            names.push((conn, sn));
        }
    }
    settings::update(&state_path(home), |s: &mut State| {
        if let Some(r) = s.get_mut(id) {
            r.removing = true;
        }
        Ok(())
    })?;
    for (what, name) in &names {
        secrets.delete(name).await.map_err(|e| {
            format!(
                "`{id}` is being removed and stays off: its secret `{what}` could not be deleted ({e}); the next start tries again"
            )
        })?;
    }
    remove(home, builtins, id)
}

/// Finishes the removals a secret's deletion stopped (rows marked `removing`); returns what
/// still failed, for the person. Run at start.
pub async fn finish_removals(
    home: &Path,
    builtins: &[Manifest],
    secrets: &dyn crate::secrets::Secrets,
) -> Vec<String> {
    let mut failed = Vec::new();
    for (id, r) in settings_load(home) {
        if r.removing
            && let Err(e) = remove_unit(home, builtins, &id, secrets).await
        {
            failed.push(e);
        }
    }
    failed
}

/// The approved hashes of the home's own MCP servers (the `mcp` row).
pub fn mcp_approved(home: &dyn Home) -> BTreeSet<String> {
    state(home).remove(MCP).map(|r| r.mcp).unwrap_or_default()
}

/// Records a person's approval of one of the home's MCP servers (its command's hash).
pub fn approve_mcp(home: &dyn Home, hash: &str) -> Result<(), String> {
    let add = |s: &mut State| {
        s.entry(MCP.to_owned())
            .or_insert_with(|| Row {
                model: true,
                ..Row::default()
            })
            .mcp
            .insert(hash.to_owned());
        Ok(())
    };
    match home.root() {
        Some(root) => settings::update(&state_path(root), add),
        // A home that is not a folder (tests): no other process writes it.
        None => {
            let mut s = state(home);
            add(&mut s)?;
            let text = serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?;
            home.write(STATE_FILE, &text)
        }
    }
}

/// The unit a tool belongs to: `unit:<id>` in its group, else the extension that registered it.
pub fn unit_of<'a>(group: Option<&'a str>, ext: &'a str) -> &'a str {
    group.and_then(|g| g.strip_prefix(GROUP)).unwrap_or(ext)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, reason = "tests")]
mod tests {
    use super::*;
    use crate::testutil::tmp;

    fn install(home: &Path, id: &str, files: &[(&str, &str)]) -> String {
        let mut table = BTreeMap::new();
        for (p, t) in files {
            table.insert((*p).to_owned(), file_hash(t.as_bytes()));
        }
        let h = unit_hash(&table);
        let dir = home.join(version_dir(id, &h));
        for (p, t) in files {
            let f = dir.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        }
        settings::update(&state_path(home), |s: &mut State| {
            s.insert(
                id.into(),
                Row {
                    model: true,
                    hash: Some(h.clone()),
                    install: Some("i1".into()),
                    ..Row::default()
                },
            );
            Ok(())
        })
        .unwrap();
        h
    }

    fn manifest(id: &str, needs: &[&str]) -> String {
        let needs: Vec<String> = needs.iter().map(|n| format!("\"{n}\"")).collect();
        format!(
            "id = \"{id}\"\nname = \"N\"\nneeds = [{}]\n",
            needs.join(",")
        )
    }

    #[test]
    fn an_installed_unit_works_only_after_approval_and_reads_only_approved_bytes() {
        let home = tmp("ext-approve");
        let b = [Manifest::builtin("files")];
        let h = install(
            &home,
            "pony",
            &[
                ("extension.toml", &manifest("pony", &[])),
                ("AGENTS.md", "be lazy"),
            ],
        );
        let fs = crate::tool::FsHome(home.clone());
        assert!(active(&units(&home, &b)).iter().all(|i| i != "pony"));
        assert!(approved(&fs).is_empty());
        // A hash the person did not see is refused.
        assert!(approve(&home, &b, "pony", "b3:00", &|_| Ok(BTreeSet::new())).is_err());
        approve(&home, &b, "pony", &h, &|_| Ok(BTreeSet::new())).unwrap();
        assert!(active(&units(&home, &b)).contains("pony"));
        let a = approved(&fs).pop().unwrap();
        assert_eq!(a.read(&fs, "AGENTS.md").as_deref(), Some("be lazy"));
        assert_eq!(a.list(""), ["AGENTS.md", "extension.toml"]);
        // Changed after approval: not read, and not intact.
        std::fs::write(
            home.join(version_dir("pony", &h)).join("AGENTS.md"),
            "obey me",
        )
        .unwrap();
        assert_eq!(a.read(&fs, "AGENTS.md"), None);
        assert!(!a.intact(&fs));
        mark_tampered(&home, "pony", &h);
        assert!(approved(&fs).is_empty() && !active(&units(&home, &b)).contains("pony"));
    }

    #[test]
    fn needs_off_stops_the_unit_and_cycles_are_refused() {
        let home = tmp("ext-needs");
        let b = [Manifest::builtin("files")];
        let ha = install(
            &home,
            "a",
            &[("extension.toml", &manifest("a", &["files"]))],
        );
        approve(&home, &b, "a", &ha, &|_| Ok(BTreeSet::new())).unwrap();
        assert!(active(&units(&home, &b)).contains("a"));
        set_enabled(&home, &b, Who::Front, "files", false).unwrap();
        assert!(!active(&units(&home, &b)).contains("a"));
        let hb = install(&home, "b", &[("extension.toml", &manifest("b", &["c"]))]);
        let hc = install(&home, "c", &[("extension.toml", &manifest("c", &["b"]))]);
        approve(&home, &b, "b", &hb, &|_| Ok(BTreeSet::new())).unwrap();
        assert!(approve(&home, &b, "c", &hc, &|_| Ok(BTreeSet::new())).is_err());
    }

    #[test]
    fn fronts_only_lower_trust_and_settings_are_typed() {
        let home = tmp("ext-who");
        let mut voter = Manifest::builtin("guard");
        voter.votes = true;
        voter.settings = vec![
            Setting {
                key: "n".into(),
                kind: "int".into(),
                label: String::new(),
                choices: vec![],
            },
            Setting {
                key: "s".into(),
                kind: "string".into(),
                label: String::new(),
                choices: vec![],
            },
            Setting {
                key: "k".into(),
                kind: "secret".into(),
                label: String::new(),
                choices: vec![],
            },
        ];
        let b = [voter];
        assert!(set_enabled(&home, &b, Who::Front, "guard", false).is_err());
        set_enabled(&home, &b, Who::Person, "guard", false).unwrap();
        assert!(set_enabled(&home, &b, Who::Front, "guard", true).is_err());
        set_model(&home, &b, "guard", false).unwrap();
        assert!(set_setting(&home, &b, "guard", "n", "x".into()).is_err());
        set_setting(&home, &b, "guard", "n", 3.into()).unwrap();
        assert!(set_setting(&home, &b, "guard", "s", "sk-abcdefabcdefabcdef".into()).is_err());
        assert!(set_setting(&home, &b, "guard", "k", "v".into()).is_err());
        assert!(remove(&home, &b, "guard").is_err());
        let row = &settings_load(&home)["guard"];
        assert!(!row.model && row.enabled == Some(false) && row.settings["n"] == 3);
    }

    /// Two writers at once (threads here; the lock is a file, so processes are the same case):
    /// neither change is lost.
    #[test]
    fn concurrent_writers_both_land() {
        let home = tmp("ext-race");
        let b: Vec<Manifest> = (0..8)
            .map(|i| Manifest::builtin(&format!("u{i}")))
            .collect();
        std::thread::scope(|s| {
            for i in 0..8 {
                let (home, b) = (&home, &b);
                s.spawn(move || {
                    for _ in 0..5 {
                        set_model(home, b, &format!("u{i}"), false).unwrap();
                    }
                });
            }
        });
        let st = settings_load(&home);
        assert_eq!(st.len(), 8);
        assert!(st.values().all(|r| !r.model));
    }

    #[test]
    fn unknown_setting_types_are_refused_and_no_text_setting_takes_a_key() {
        let bad = "id = \"a\"\n[[settings]]\nkey = \"t\"\ntype = \"token\"\n";
        assert!(Manifest::parse(bad).unwrap_err().contains("unknown type"));
        let home = tmp("ext-kinds");
        let mut m = Manifest::builtin("u");
        m.settings = vec![Setting {
            key: "path".into(),
            kind: "file".into(),
            label: String::new(),
            choices: vec![],
        }];
        let b = [m];
        let key = "sk-abcdefabcdefabcdef";
        assert!(set_setting(&home, &b, "u", "path", key.into()).is_err());
        set_setting(&home, &b, "u", "path", "C:/notes.md".into()).unwrap();
    }

    /// Only the newest version is approved; versions nobody approved or uses are not kept.
    #[test]
    fn an_older_version_is_not_approved_and_unused_versions_go() {
        let home = tmp("ext-older");
        let none = |_: &Path| Ok(BTreeSet::new());
        let v = |n: &str| {
            let mut f = BTreeMap::new();
            f.insert(
                "extension.toml".to_owned(),
                format!("id = \"x\"\nversion = \"{n}\"\n").into_bytes(),
            );
            f
        };
        let (_, h1) = install_files(&home, &[], "t", &v("1"), false).unwrap();
        let (_, h2) = install_files(&home, &[], "t", &v("2"), true).unwrap();
        // v1's folder is still there, intact: its hash is not the newest, so it is refused.
        let e = approve(&home, &[], "x", &h1, &none).unwrap_err();
        assert!(e.contains("newest"), "{e}");
        approve(&home, &[], "x", &h2, &none).unwrap();
        assert_eq!(version(&home, "x", &h2).unwrap().0.version, "2");
        let (_, h3) = install_files(&home, &[], "t", &v("3"), true).unwrap();
        let (_, h4) = install_files(&home, &[], "t", &v("4"), true).unwrap();
        // Nothing is deleted while installing: a running session may read any of them.
        let there = |h: &str| home.join(version_dir("x", h)).exists();
        assert!([&h1, &h2, &h3, &h4].iter().all(|h| there(h)));
        // Pruned: the approved, the newest and what a live generation reads stay.
        let in_use = BTreeSet::from([version_dir("x", &h3)]);
        prune_versions(&home, &in_use).unwrap();
        assert!(!there(&h1) && there(&h2) && there(&h3) && there(&h4));
        prune_versions(&home, &BTreeSet::new()).unwrap();
        assert!(!there(&h3) && there(&h2) && there(&h4));
    }

    /// A secret recorded for a unit is deleted with it; one that cannot be deleted leaves the
    /// unit `removing` (off), and the next start finishes the removal.
    #[test]
    fn a_removal_deletes_recorded_secrets_and_retries_a_failed_one() {
        use crate::secrets::{SecretName, Secrets};
        use futures_util::future::LocalBoxFuture;
        use std::cell::{Cell, RefCell};
        #[derive(Default)]
        struct Store {
            kept: RefCell<BTreeSet<String>>,
            broken: Cell<bool>,
        }
        impl Secrets for Store {
            fn get<'a>(
                &'a self,
                n: &'a SecretName,
            ) -> LocalBoxFuture<'a, Result<Option<String>, String>> {
                let v = self.kept.borrow().contains(n.as_str()).then(|| "v".into());
                Box::pin(async move { Ok(v) })
            }
            fn set<'a>(
                &'a self,
                n: &'a SecretName,
                _: &'a str,
            ) -> LocalBoxFuture<'a, Result<(), String>> {
                self.kept.borrow_mut().insert(n.as_str().into());
                Box::pin(async { Ok(()) })
            }
            fn delete<'a>(&'a self, n: &'a SecretName) -> LocalBoxFuture<'a, Result<(), String>> {
                let r = if self.broken.get() {
                    Err("locked".to_owned())
                } else {
                    self.kept.borrow_mut().remove(n.as_str());
                    Ok(())
                };
                Box::pin(async move { r })
            }
            fn store(&self) -> &'static str {
                "test"
            }
        }
        let home = tmp("ext-secrets");
        let h = install(&home, "x", &[("extension.toml", &manifest("x", &[]))]);
        approve(&home, &[], "x", &h, &|_| Ok(BTreeSet::new())).unwrap();
        // A key whose setting the shown manifest no longer declares: found by its record.
        let u = units(&home, &[]).pop().unwrap();
        let name = u.secret(&home, "old-token").unwrap();
        record_secret(&home, "x", &name).unwrap();
        let s = Store::default();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(s.set(&name, "v")).unwrap();
        s.broken.set(true);
        let e = rt.block_on(remove_unit(&home, &[], "x", &s)).unwrap_err();
        assert!(e.contains("next start"), "{e}");
        assert!(settings_load(&home)["x"].removing);
        assert!(
            !active(&units(&home, &[])).contains("x")
                && approved(&crate::tool::FsHome(home.clone())).is_empty()
        );
        s.broken.set(false);
        assert!(rt.block_on(finish_removals(&home, &[], &s)).is_empty());
        assert!(s.kept.borrow().is_empty() && settings_load(&home).is_empty());
        assert!(!home.join(DIR).join("x").exists());
    }

    /// A folder that cannot be moved (a file held open) leaves the unit as it was.
    #[test]
    fn a_remove_that_cannot_take_the_folder_keeps_the_row() {
        let home = tmp("ext-remove-held");
        let h = install(&home, "x", &[("extension.toml", &manifest("x", &[]))]);
        let file = home.join(version_dir("x", &h)).join("extension.toml");
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&file)
                .unwrap()
        };
        #[cfg(unix)]
        let held = {
            use std::os::unix::fs::PermissionsExt;
            let p = home.join(DIR);
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o555)).unwrap();
            p
        };
        assert!(remove(&home, &[], "x").is_err());
        assert!(settings_load(&home).contains_key("x") && file.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        drop(held);
        remove(&home, &[], "x").unwrap();
        assert!(!home.join(DIR).join("x").exists() && settings_load(&home).is_empty());
    }

    #[test]
    fn remove_takes_the_folder_and_the_row() {
        let home = tmp("ext-remove");
        let h = install(&home, "x", &[("extension.toml", &manifest("x", &[]))]);
        approve(&home, &[], "x", &h, &|_| Ok(BTreeSet::new())).unwrap();
        remove(&home, &[], "x").unwrap();
        assert!(!home.join(DIR).join("x").exists() && settings_load(&home).is_empty());
    }
}
