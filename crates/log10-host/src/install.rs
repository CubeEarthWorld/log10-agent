//! Installing units (extensions.md §4): a zip, a folder, a GitHub repository (`github:`) and an
//! official unit of the index built in (`official:`) all become one file map, which is checked
//! (§4.3), given its shape (a manifest, a Claude plugin, skills only) and placed as a version
//! waiting for approval ([`crate::ext::install_checked`]). Nothing of it is read before a person
//! approves its hash. An update is the same with the unit's recorded source; when any step fails
//! nothing changes and the approved version stays in use.

use crate::ext::{self, Check, Manifest};
use futures_util::future::LocalBoxFuture;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// A unit's files by their path inside it (`/`-separated).
pub type Files = BTreeMap<String, Vec<u8>>;

/// At most this many entries in an archive.
pub const MAX_ENTRIES: usize = 2_000;
/// At most this many bytes once unpacked (and fetched).
pub const MAX_BYTES: u64 = 64 << 20;
/// Unpacked bytes per archive byte, at most.
pub const MAX_RATIO: u64 = 100;

/// The only hosts a GitHub download reaches, redirects included (§4.2).
pub const GITHUB_HOSTS: [&str; 4] = [
    "codeload.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Gets a URL's body; the Host's egress ([`crate::fetch::HttpFetch`]) in a build, a stand-in
/// in tests. Only [`GITHUB_HOSTS`] are asked for.
pub trait Get {
    fn get<'a>(&'a self, url: &'a str) -> LocalBoxFuture<'a, Result<Vec<u8>, String>>;
}

impl Get for crate::fetch::HttpFetch {
    fn get<'a>(&'a self, url: &'a str) -> LocalBoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(self.get_pinned(url, &GITHUB_HOSTS, MAX_BYTES as usize))
    }
}

/// Where a unit comes from, as `add` takes it and the state table keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Zip(PathBuf),
    Dir(PathBuf),
    GitHub {
        owner: String,
        repo: String,
        reference: Option<String>,
    },
    Official(String),
}

fn gh_name_ok(s: &str) -> bool {
    (1..=100).contains(&s.len())
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn gh_ref_ok(s: &str) -> bool {
    (1..=200).contains(&s.len())
        && !s.split('/').any(|p| p.is_empty() || p == "." || p == "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
}

impl Source {
    /// `github:owner/name[@ref]`, `official:id`, `zip:path`, `dir:path`, or a path (a folder,
    /// else a zip file).
    pub fn parse(s: &str) -> Result<Self, String> {
        if let Some(rest) = s.strip_prefix("github:") {
            let (repo, reference) = match rest.split_once('@') {
                Some((r, f)) => (r, Some(f.to_owned())),
                None => (rest, None),
            };
            let (owner, repo) = repo.split_once('/').ok_or("github:OWNER/NAME[@REF]")?;
            if !gh_name_ok(owner)
                || !gh_name_ok(repo)
                || !reference.as_deref().is_none_or(gh_ref_ok)
            {
                return Err(format!("not a GitHub repository: {}", clean(s)));
            }
            return Ok(Self::GitHub {
                owner: owner.to_owned(),
                repo: repo.to_owned(),
                reference,
            });
        }
        if let Some(id) = s.strip_prefix("official:") {
            return if ext::id_ok(id) {
                Ok(Self::Official(id.to_owned()))
            } else {
                Err(format!("not an extension id: {}", clean(id)))
            };
        }
        if let Some(p) = s.strip_prefix("zip:") {
            return Ok(Self::Zip(PathBuf::from(p)));
        }
        if let Some(p) = s.strip_prefix("dir:") {
            return Ok(Self::Dir(PathBuf::from(p)));
        }
        let p = PathBuf::from(s);
        Ok(if p.is_dir() {
            Self::Dir(p)
        } else {
            Self::Zip(p)
        })
    }

    /// How the state table records it (and `update` reads it back).
    pub fn text(&self) -> String {
        match self {
            Self::Zip(p) => format!("zip:{}", p.display()),
            Self::Dir(p) => format!("dir:{}", p.display()),
            Self::GitHub {
                owner,
                repo,
                reference,
            } => match reference {
                Some(r) => format!("github:{owner}/{repo}@{r}"),
                None => format!("github:{owner}/{repo}"),
            },
            Self::Official(id) => format!("official:{id}"),
        }
    }

    /// The id a unit without a manifest takes: the folder's, file's or repository's name.
    fn hint(&self) -> String {
        let name = match self {
            Self::Zip(p) => p.file_stem(),
            Self::Dir(p) => p.file_name(),
            Self::GitHub { repo, .. } => return repo.to_ascii_lowercase(),
            Self::Official(id) => return id.clone(),
        };
        name.map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    }
}

/// Untrusted text for a message: one line, at most 80 bytes.
fn clean(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).take(80).collect();
    s
}

/// A path's key once case and Unicode normalization are folded: two paths with one key would
/// be one file on some OS.
fn folded(p: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    p.nfkc().collect::<String>().to_lowercase()
}

/// Every check of §4.3 on one file map: allowed paths, and no two that fold to one name.
fn check_paths(files: &Files) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for p in files.keys() {
        if !ext::path_ok(p) {
            return Err(format!("a file path is not allowed: {}", clean(p)));
        }
        if !seen.insert(folded(p)) {
            return Err(format!(
                "two files differ only in case or Unicode form: {}",
                clean(p)
            ));
        }
    }
    Ok(())
}

/// Unpacks a zip under the limits of §4.3: entries, unpacked size, ratio, no links, allowed
/// paths. A single top folder (a GitHub archive's `repo-ref/`) is taken off.
pub fn unzip(bytes: &[u8]) -> Result<Files, String> {
    let mut z =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| format!("not a zip: {e}"))?;
    if z.len() > MAX_ENTRIES {
        return Err(format!("more than {MAX_ENTRIES} entries"));
    }
    let budget = MAX_BYTES.min((bytes.len() as u64).saturating_mul(MAX_RATIO));
    let (mut total, mut out) = (0u64, Files::new());
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| format!("zip entry {i}: {e}"))?;
        let name = f.name().to_owned();
        if f.is_symlink() {
            return Err(format!(
                "{} is a link; a unit holds plain files",
                clean(&name)
            ));
        }
        if f.is_dir() {
            continue;
        }
        // The sizes in the archive may lie: the bytes read are what count.
        let mut body = Vec::new();
        let left = budget - total;
        (&mut f)
            .take(left + 1)
            .read_to_end(&mut body)
            .map_err(|e| format!("{}: {e}", clean(&name)))?;
        total += body.len() as u64;
        if total > budget {
            return Err(if budget == MAX_BYTES {
                format!("more than {} MiB unpacked", MAX_BYTES >> 20)
            } else {
                format!("unpacks to more than {MAX_RATIO} times its size")
            });
        }
        if out.insert(name.clone(), body).is_some() {
            return Err(format!("{} is in the archive twice", clean(&name)));
        }
    }
    let out = strip_top(out);
    check_paths(&out)?;
    Ok(out)
}

/// Whether the root holds a unit (any of the forms [`shape`] reads).
fn has_root(files: &Files) -> bool {
    files.keys().any(|p| {
        p == "extension.toml"
            || p == ".claude-plugin/plugin.json"
            || p == "SKILL.md"
            || p.starts_with("skills/")
    })
}

fn strip_top(files: Files) -> Files {
    if has_root(&files) {
        return files;
    }
    let tops: BTreeSet<&str> = files.keys().filter_map(|p| p.split('/').next()).collect();
    let (1, Some(top)) = (tops.len(), tops.first().copied()) else {
        return files;
    };
    let prefix = format!("{top}/");
    if !files.keys().all(|p| p.starts_with(&prefix)) {
        return files;
    }
    files
        .into_iter()
        .filter_map(|(p, b)| Some((p.strip_prefix(&prefix)?.to_owned(), b)))
        .collect()
}

/// A folder's files; a link is refused.
pub fn read_dir(dir: &Path) -> Result<Files, String> {
    fn walk(dir: &Path, rel: &str, out: &mut Files, total: &mut u64) -> Result<(), String> {
        let fail = |e: std::io::Error| format!("{}: {}", dir.display(), e.kind());
        for e in std::fs::read_dir(dir).map_err(fail)? {
            let e = e.map_err(fail)?;
            let name = e.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let t = e.file_type().map_err(fail)?;
            if t.is_symlink() {
                return Err(format!("{r} is a link; a unit holds plain files"));
            } else if t.is_dir() {
                walk(&e.path(), &r, out, total)?;
            } else {
                let meta = e.metadata().map_err(fail)?;
                if out.len() >= MAX_ENTRIES || total.saturating_add(meta.len()) > MAX_BYTES {
                    return Err("the folder is too large for a unit".into());
                }
                let b = std::fs::read(e.path()).map_err(fail)?;
                *total = total.saturating_add(b.len() as u64);
                if out.len() >= MAX_ENTRIES || *total > MAX_BYTES {
                    return Err("the folder is too large for a unit".into());
                }
                out.insert(r, b);
            }
        }
        Ok(())
    }
    let (mut out, mut total) = (Files::new(), 0);
    walk(dir, "", &mut out, &mut total)?;
    check_paths(&out)?;
    Ok(out)
}

#[derive(Deserialize, Default)]
struct Plugin {
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default, rename = "mcpServers")]
    mcp_servers: Option<serde_json::Map<String, serde_json::Value>>,
}

/// `.mcp.json` (or `mcpServers`) as the unit's `mcp.toml`: `command`, `args`, `env`, or `url`
/// and `headers`. A server of another shape is left out with a note.
fn mcp_toml(
    servers: &serde_json::Map<String, serde_json::Value>,
    notes: &mut Vec<String>,
) -> Result<String, String> {
    let mut out = toml::Table::new();
    for (name, s) in servers {
        let mut t = toml::Table::new();
        let text = |k: &str| {
            s.get(k)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let strings = |k: &str| -> Vec<toml::Value> {
            s.get(k)
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(|x| toml::Value::String(x.to_owned())))
                .collect()
        };
        let map = |k: &str| -> toml::Table {
            s.get(k)
                .and_then(serde_json::Value::as_object)
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), toml::Value::String(v.as_str()?.to_owned()))))
                .collect()
        };
        if let Some(c) = text("command") {
            t.insert("command".into(), c.into());
            t.insert("args".into(), toml::Value::Array(strings("args")));
            t.insert("env".into(), toml::Value::Table(map("env")));
        } else if let Some(u) = text("url") {
            t.insert("url".into(), u.into());
            t.insert("headers".into(), toml::Value::Table(map("headers")));
        } else {
            notes.push(format!(
                "MCP server `{}` has no command or url: left out",
                clean(name)
            ));
            continue;
        }
        out.insert(name.clone(), toml::Value::Table(t));
    }
    let mut root = toml::Table::new();
    root.insert("servers".into(), toml::Value::Table(out));
    toml::to_string(&root).map_err(|e| e.to_string())
}

/// A manifest's text for a unit that brings none.
fn manifest_text(id: &str, name: &str, version: &str, description: &str) -> Result<String, String> {
    let m = Manifest {
        id: id.to_owned(),
        name: name.to_owned(),
        version: version.to_owned(),
        description: description.to_owned(),
        ..Manifest::default()
    };
    toml::to_string(&m).map_err(|e| e.to_string())
}

/// The unit's shape (§4.3): its `extension.toml`; else a Claude plugin
/// (`.claude-plugin/plugin.json`: `commands/*.md` become skills, `.mcp.json` the unit's
/// `mcp.toml`, hooks are not run); else skills only (`SKILL.md` or `skills/`), named `hint`.
/// Returns the files to keep and notes for the person.
pub fn shape(mut files: Files, hint: &str) -> Result<(Files, Vec<String>), String> {
    let mut notes = Vec::new();
    if files.contains_key("extension.toml") {
        return Ok((files, notes));
    }
    let id_of = |name: &str| -> Result<String, String> {
        let n = name.trim().to_ascii_lowercase();
        if ext::id_ok(&n) {
            Ok(n)
        } else if ext::id_ok(hint) {
            Ok(hint.to_owned())
        } else {
            Err("give the unit an id ([a-z0-9-], at most 48)".into())
        }
    };
    if let Some(json) = files.get(".claude-plugin/plugin.json") {
        let p: Plugin = serde_json::from_slice(json).map_err(|e| format!("plugin.json: {e}"))?;
        let id = id_of(&p.name)?;
        let manifest = manifest_text(&id, &p.name, &p.version, &p.description)?;
        // Commands are skills a person calls by `/name`.
        let commands: Vec<String> = files
            .keys()
            .filter(|k| {
                k.starts_with("commands/") && k.ends_with(".md") && k.matches('/').count() == 1
            })
            .cloned()
            .collect();
        for c in commands {
            let stem = c
                .trim_start_matches("commands/")
                .trim_end_matches(".md")
                .to_owned();
            let to = format!("skills/{stem}/SKILL.md");
            if files.contains_key(&to) {
                notes.push(format!(
                    "command `{}` has the name of a skill: left out",
                    clean(&stem)
                ));
                continue;
            }
            if let Some(b) = files.remove(&c) {
                files.insert(to, b);
            }
        }
        let servers = match files.get(".mcp.json") {
            Some(b) => {
                let v: serde_json::Value =
                    serde_json::from_slice(b).map_err(|e| format!(".mcp.json: {e}"))?;
                let m = v.get("mcpServers").unwrap_or(&v);
                m.as_object().cloned()
            }
            None => p.mcp_servers,
        };
        if let Some(s) = servers.filter(|s| !s.is_empty()) {
            if files.contains_key("mcp.toml") {
                return Err("the plugin has both mcp.toml and .mcp.json".into());
            }
            files.insert("mcp.toml".into(), mcp_toml(&s, &mut notes)?.into_bytes());
        }
        if files.keys().any(|k| k.starts_with("hooks/")) {
            notes.push(
                "this extension's hooks are not used (they would run outside the gate)".into(),
            );
        }
        if files.keys().any(|k| k.starts_with("agents/")) {
            notes.push("this extension's agents are listed only; they do not become roles".into());
        }
        files.insert("extension.toml".into(), manifest.into_bytes());
        return Ok((files, notes));
    }
    if let Some(b) = files.remove("SKILL.md") {
        let id = id_of(hint)?;
        files.insert(format!("skills/{id}/SKILL.md"), b);
    }
    if files.keys().any(|k| k.starts_with("skills/")) {
        let id = id_of(hint)?;
        files.insert(
            "extension.toml".into(),
            manifest_text(&id, &id, "", "")?.into_bytes(),
        );
        return Ok((files, notes));
    }
    Err(
        "not an extension: no extension.toml, .claude-plugin/plugin.json, SKILL.md or skills/"
            .into(),
    )
}

/// One unit of the index built in (§4.2).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Indexed {
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub url: String,
    pub hash: String,
}

#[derive(Deserialize, Default)]
struct Index {
    #[serde(default)]
    units: Vec<Indexed>,
}

/// `extensions/index.toml` as built in: what "official" means for this build.
pub const INDEX: &str = include_str!("../../../extensions/index.toml");

/// The index built in.
pub fn index() -> Vec<Indexed> {
    toml::from_str::<Index>(INDEX)
        .map(|i| i.units)
        .unwrap_or_default()
}

/// The version `hash` of unit `id` is the one the index built in names (§2.2: per version).
pub fn official(id: &str, hash: &str) -> bool {
    index().iter().any(|e| e.id == id && e.hash == hash)
}

/// What a unit's source holds now.
async fn fetch(src: &Source, get: &dyn Get) -> Result<Files, String> {
    match src {
        Source::Dir(d) => read_dir(d),
        Source::Zip(p) => {
            let len = std::fs::metadata(p)
                .map_err(|e| format!("{}: {}", p.display(), e.kind()))?
                .len();
            if len > MAX_BYTES {
                return Err(format!("more than {} MiB", MAX_BYTES >> 20));
            }
            unzip(&std::fs::read(p).map_err(|e| format!("{}: {}", p.display(), e.kind()))?)
        }
        Source::GitHub {
            owner,
            repo,
            reference,
        } => {
            let r = reference.as_deref().unwrap_or("HEAD");
            unzip(
                &get.get(&format!(
                    "https://github.com/{owner}/{repo}/archive/{r}.zip"
                ))
                .await?,
            )
        }
        Source::Official(id) => {
            let e = index()
                .into_iter()
                .find(|e| e.id == *id)
                .ok_or_else(|| format!("no official extension `{id}`"))?;
            unzip(&get.get(&e.url).await?)
        }
    }
}

/// A version placed and waiting for approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub id: String,
    pub hash: String,
    /// The index built in names this version.
    pub official: bool,
    /// For the person: hooks not used, commands that became skills...
    pub notes: Vec<String>,
}

async fn put(
    home: &Path,
    builtins: &[Manifest],
    src: &Source,
    get: &dyn Get,
    update: Option<&str>,
    check: &Check<'_>,
) -> Result<Added, String> {
    let (files, notes) = shape(fetch(src, get).await?, &src.hint())?;
    check_paths(&files)?;
    if let Some(id) = update {
        let named = files
            .get("extension.toml")
            .and_then(|b| std::str::from_utf8(b).ok())
            .map(Manifest::parse)
            .transpose()?
            .map(|m| m.id);
        if named.as_deref() != Some(id) {
            return Err(format!("the source now holds another unit than `{id}`"));
        }
    }
    if let Source::Official(want) = src {
        let table = files
            .iter()
            .map(|(p, b)| (p.clone(), ext::file_hash(b)))
            .collect();
        if !official(want, &ext::unit_hash(&table)) {
            return Err(format!(
                "`{want}` as downloaded is not the version the index built in names"
            ));
        }
    }
    let (id, hash) =
        ext::install_checked(home, builtins, &src.text(), &files, update.is_some(), check)?;
    Ok(Added {
        official: official(&id, &hash),
        id,
        hash,
        notes,
    })
}

/// `log10 ext add`: installs a unit from `source` ([`Source::parse`]) as a version waiting for
/// approval. Refused when its id is built in or installed already (use [`update`]), when a check
/// of §4.3 fails, or when `check` refuses it.
pub async fn add(
    home: &Path,
    builtins: &[Manifest],
    source: &str,
    get: &dyn Get,
    check: &Check<'_>,
) -> Result<Added, String> {
    put(home, builtins, &Source::parse(source)?, get, None, check).await
}

/// Gets the unit's source again and places what it holds as a version waiting for approval;
/// `None` when it is the version installed already. On any failure nothing changes: the
/// approved version stays the one in use.
pub async fn update(
    home: &Path,
    builtins: &[Manifest],
    id: &str,
    get: &dyn Get,
    check: &Check<'_>,
) -> Result<Option<Added>, String> {
    if builtins.iter().any(|m| m.id == id) {
        return Err(format!("`{id}` is built in: it is updated with log10"));
    }
    let st: ext::State = crate::tool::read_text(&ext::state_path(home))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let row = st
        .get(id)
        .ok_or_else(|| format!("`{id}` is not installed"))?;
    let src = Source::parse(row.source.as_deref().ok_or("no source recorded")?)?;
    let a = put(home, builtins, &src, get, Some(id), check).await?;
    Ok((row.hash.as_deref() != Some(a.hash.as_str())).then_some(a))
}

/// One result of [`search`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub id: String,
    pub name: String,
    pub description: String,
    pub installed: bool,
    /// In the index built in.
    pub official: bool,
}

/// The installed units and the index, ranked for `query` by the tool search's function.
pub fn search(home: &Path, builtins: &[Manifest], query: &str, limit: usize) -> Vec<Hit> {
    let mut hits: Vec<Hit> = ext::units(home, builtins)
        .into_iter()
        .map(|u| Hit {
            official: index().iter().any(|e| e.id == u.manifest.id),
            id: u.manifest.id,
            name: u.manifest.name,
            description: u.manifest.description,
            installed: true,
        })
        .collect();
    for e in index() {
        if !hits.iter().any(|h| h.id == e.id) {
            hits.push(Hit {
                name: e.id.clone(),
                id: e.id,
                description: e.description,
                installed: false,
                official: true,
            });
        }
    }
    let docs: Vec<log10_proto::rank::Doc<'_>> = hits
        .iter()
        .map(|h| log10_proto::rank::Doc {
            name: &h.id,
            short: &h.name,
            description: &h.description,
        })
        .collect();
    let order = log10_proto::rank::rank(&docs, query, limit).hits;
    order
        .into_iter()
        .filter_map(|i| hits.get(i).cloned())
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, reason = "tests")]
mod tests {
    use super::*;
    use crate::testutil::tmp;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn zipped(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, body) in entries {
            w.start_file(*name, SimpleFileOptions::default()).unwrap();
            w.write_all(body).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn err(bytes: &[u8]) -> String {
        unzip(bytes).unwrap_err()
    }

    const M: &[u8] = b"id = \"acme\"\nversion = \"1.0.0\"\n";

    #[test]
    fn each_zip_check_refuses() {
        // Entries.
        let many: Vec<(String, Vec<u8>)> = (0..=MAX_ENTRIES)
            .map(|i| (format!("f{i}"), Vec::new()))
            .collect();
        let refs: Vec<(&str, &[u8])> = many
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_slice()))
            .collect();
        assert!(err(&zipped(&refs)).contains("entries"));
        // Ratio: a run of zeros deflates far below 1/100.
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let deflated =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        w.start_file("extension.toml", deflated).unwrap();
        w.write_all(&vec![b' '; 4 << 20]).unwrap();
        let bomb = w.finish().unwrap().into_inner();
        assert!(err(&bomb).contains("times its size"), "{}", err(&bomb));
        // Unpacked size: the bound is the bytes read, not the sizes the archive claims.
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .large_file(true);
        w.start_file("big", stored).unwrap();
        w.write_all(&vec![7u8; (MAX_BYTES + 1) as usize]).unwrap();
        let big = w.finish().unwrap().into_inner();
        assert!(err(&big).contains("MiB"), "{}", err(&big));
        // Paths: parent, absolute, drive, reserved name, trailing dot or space, stream.
        for bad in [
            "../x",
            "a/../../x",
            "/etc/x",
            "C:/x",
            "a/con.txt",
            "a/NUL",
            "a/b.",
            "a/b ",
            "a/b:stream",
            "a\\b",
        ] {
            let e = err(&zipped(&[("extension.toml", M), (bad, b"x")]));
            assert!(e.contains("not allowed"), "{bad}: {e}");
        }
        // Case and Unicode folding.
        let e = err(&zipped(&[
            ("extension.toml", M),
            ("A.md", b"1"),
            ("a.md", b"2"),
        ]));
        assert!(e.contains("case or Unicode"), "{e}");
        let e = err(&zipped(&[
            ("extension.toml", M),
            ("caf\u{e9}.md", b"1"),
            ("cafe\u{301}.md", b"2"),
        ]));
        assert!(e.contains("case or Unicode"), "{e}");
        // Links.
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        w.start_file("extension.toml", SimpleFileOptions::default())
            .unwrap();
        w.write_all(M).unwrap();
        w.add_symlink("evil", "/etc/passwd", SimpleFileOptions::default())
            .unwrap();
        let link = w.finish().unwrap().into_inner();
        assert!(err(&link).contains("link"));
        // Not a zip.
        assert!(err(b"PK nonsense").contains("not a zip"));
        // A good one, under a GitHub archive's top folder.
        let ok = unzip(&zipped(&[
            ("acme-main/extension.toml", M),
            ("acme-main/skills/x/SKILL.md", b"hi"),
        ]))
        .unwrap();
        assert_eq!(
            ok.keys().collect::<Vec<_>>(),
            ["extension.toml", "skills/x/SKILL.md"]
        );
    }

    #[test]
    fn a_claude_plugin_becomes_a_unit_and_its_hooks_are_named_unused() {
        let mut f = Files::new();
        f.insert(
            ".claude-plugin/plugin.json".into(),
            br#"{"name":"Ponytail","version":"1.2.0","description":"lazy"}"#.to_vec(),
        );
        f.insert(
            "skills/ponytail/SKILL.md".into(),
            b"---\nname: ponytail\n---\nbe lazy".to_vec(),
        );
        f.insert("commands/audit.md".into(), b"audit it".to_vec());
        f.insert("AGENTS.md".into(), b"rules".to_vec());
        f.insert("hooks/hooks.json".into(), b"{}".to_vec());
        f.insert(
            ".mcp.json".into(),
            br#"{"mcpServers":{"ctx":{"command":"lean-ctx","args":["mcp"],"env":{"A":"b"}},"web":{"url":"https://x.test/mcp"},"odd":{}}}"#.to_vec(),
        );
        let (out, notes) = shape(f, "ignored").unwrap();
        let m = Manifest::parse(std::str::from_utf8(&out["extension.toml"]).unwrap()).unwrap();
        assert_eq!((m.id.as_str(), m.version.as_str()), ("ponytail", "1.2.0"));
        assert_eq!(out["skills/audit/SKILL.md"], b"audit it");
        assert!(!out.contains_key("commands/audit.md"));
        let mcp: toml::Table =
            toml::from_str(std::str::from_utf8(&out["mcp.toml"]).unwrap()).unwrap();
        assert_eq!(mcp["servers"]["ctx"]["command"].as_str(), Some("lean-ctx"));
        assert_eq!(mcp["servers"]["ctx"]["env"]["A"].as_str(), Some("b"));
        assert_eq!(
            mcp["servers"]["web"]["url"].as_str(),
            Some("https://x.test/mcp")
        );
        assert!(mcp["servers"].get("odd").is_none());
        assert!(
            notes.iter().any(|n| n.contains("hooks are not used")),
            "{notes:?}"
        );
        // Skills only: named after the source.
        let mut s = Files::new();
        s.insert("SKILL.md".into(), b"hi".to_vec());
        let (out, _) = shape(s, "tidy").unwrap();
        assert!(out.contains_key("skills/tidy/SKILL.md"));
        assert!(
            std::str::from_utf8(&out["extension.toml"])
                .unwrap()
                .contains("id = \"tidy\"")
        );
        assert!(shape(Files::new(), "x").is_err());
    }

    /// A fake GitHub: serves one archive per URL, and counts what was asked.
    struct Fake(std::cell::RefCell<BTreeMap<String, Vec<u8>>>);

    impl Get for Fake {
        fn get<'a>(&'a self, url: &'a str) -> LocalBoxFuture<'a, Result<Vec<u8>, String>> {
            let r = self
                .0
                .borrow()
                .get(url)
                .cloned()
                .ok_or(format!("404 {url}"));
            Box::pin(async move { r })
        }
    }

    fn block<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn none(_: &Path) -> Result<BTreeSet<String>, String> {
        Ok(BTreeSet::new())
    }

    #[test]
    fn github_install_update_and_a_failed_update_keeps_the_approved_version() {
        let home = tmp("install-gh");
        let url = "https://github.com/acme/tidy/archive/v1.zip";
        let gh = Fake(std::cell::RefCell::new(BTreeMap::new()));
        let v1 = zipped(&[
            (
                "tidy-v1/extension.toml",
                b"id = \"tidy\"\nversion = \"1\"\n",
            ),
            ("tidy-v1/AGENTS.md", b"one"),
        ]);
        gh.0.borrow_mut().insert(url.into(), v1);
        let a = block(add(&home, &[], "github:acme/tidy@v1", &gh, &none)).unwrap();
        assert_eq!(a.id, "tidy");
        assert!(!a.official);
        // Waiting: nothing of it works yet.
        assert!(ext::active(&ext::units(&home, &[])).is_empty());
        ext::approve(&home, &[], "tidy", &a.hash, &none).unwrap();
        // The same again: already installed; the same source again: no new version.
        assert!(
            block(add(&home, &[], "github:acme/tidy@v1", &gh, &none))
                .unwrap_err()
                .contains("update")
        );
        assert_eq!(block(update(&home, &[], "tidy", &gh, &none)).unwrap(), None);
        let before = std::fs::read(ext::state_path(&home)).unwrap();
        let dirs = |h: &Path| {
            std::fs::read_dir(h.join("extensions/tidy"))
                .unwrap()
                .count()
        };
        let n = dirs(&home);
        // A new version that fails: a broken archive, a check that refuses, another unit.
        for (bytes, refuse) in [
            (b"not a zip".to_vec(), false),
            (
                zipped(&[(
                    "tidy-v1/extension.toml",
                    b"id = \"tidy\"\nversion = \"2\"\n",
                )]),
                true,
            ),
            (zipped(&[("x/extension.toml", b"id = \"other\"\n")]), false),
        ] {
            gh.0.borrow_mut().insert(url.into(), bytes);
            let check = move |_: &Path| -> Result<BTreeSet<String>, String> {
                if refuse {
                    Err("tool `x` is taken".into())
                } else {
                    Ok(BTreeSet::new())
                }
            };
            assert!(block(update(&home, &[], "tidy", &gh, &check)).is_err());
            assert_eq!(std::fs::read(ext::state_path(&home)).unwrap(), before);
            assert_eq!(dirs(&home), n, "no version folder is left behind");
            assert!(ext::active(&ext::units(&home, &[])).contains("tidy"));
        }
        // A good update waits for approval; the approved version stays in use meanwhile.
        gh.0.borrow_mut().insert(
            url.into(),
            zipped(&[(
                "tidy-v1/extension.toml",
                b"id = \"tidy\"\nversion = \"2\"\n",
            )]),
        );
        let b = block(update(&home, &[], "tidy", &gh, &none))
            .unwrap()
            .unwrap();
        let fs = crate::tool::FsHome(home.clone());
        assert_eq!(ext::approved(&fs)[0].dir, ext::version_dir("tidy", &a.hash));
        ext::approve(&home, &[], "tidy", &b.hash, &none).unwrap();
        assert_eq!(ext::approved(&fs)[0].dir, ext::version_dir("tidy", &b.hash));
    }

    #[test]
    fn sources_parse_and_bad_names_are_refused() {
        assert_eq!(
            Source::parse("github:DietrichGebert/ponytail@v1.2").unwrap(),
            Source::GitHub {
                owner: "DietrichGebert".into(),
                repo: "ponytail".into(),
                reference: Some("v1.2".into())
            }
        );
        for bad in [
            "github:a",
            "github:a/b@../x",
            "github:a/b c",
            "official:Bad_Id",
        ] {
            assert!(Source::parse(bad).is_err(), "{bad}");
        }
        let s = Source::parse("github:a/b").unwrap();
        assert_eq!(Source::parse(&s.text()).unwrap(), s);
    }

    /// The index built in is the one `scripts/ext-index` makes from `extensions/`.
    #[test]
    fn the_index_built_in_parses_and_names_installable_units_only() {
        assert!(toml::from_str::<Index>(INDEX).is_ok());
        for e in index() {
            assert!(ext::id_ok(&e.id) && e.hash.starts_with("b3:"));
            assert!(
                GITHUB_HOSTS
                    .iter()
                    .any(|h| e.url.starts_with(&format!("https://{h}/")))
            );
        }
    }

    #[test]
    fn search_ranks_installed_and_indexed_units() {
        let home = tmp("install-search");
        let mut b = Manifest::builtin("files");
        b.description = "read and write files".into();
        let mut m = Manifest::builtin("memory");
        m.description = "remember across sessions".into();
        let hits = search(&home, &[b, m], "remember", 5);
        assert_eq!(hits.first().map(|h| h.id.as_str()), Some("memory"));
    }
}
