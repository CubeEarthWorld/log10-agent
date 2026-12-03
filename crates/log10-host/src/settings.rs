//! Settings are files, events are the log (design §3.5). The home file is the Operator's and is
//! canonical; the workspace file can only tighten. What a session decides with is the
//! [`Effective`] snapshot; its bytes are stored as a blob and its hash is the `digest` of the
//! session's `Admin::Config`, so the rules behind every decision stay readable after the files
//! change.

use log10_kernel::decide::Rules;
use log10_kernel::key::reachable;
use log10_kernel::log::blob;
use log10_proto::{Approver, ExposureRule, Mode, Restricted, Rule};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// `home/settings.json`.
pub const HOME_FILE: &str = "settings.json";
/// `<workspace>/.log10/settings.json`.
pub const PROJECT_FILE: &str = ".log10/settings.json";

/// The loosest mode and the approver `log10 exec` may ask for (§3.5): its caller may itself be an
/// agent that read something hostile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecCap {
    pub mode: Mode,
    pub approver: Approver,
}

impl Default for ExecCap {
    fn default() -> Self {
        Self {
            mode: Mode::Normal,
            approver: Approver::None,
        }
    }
}

/// The Operator's file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Home {
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub restricted: Vec<Restricted>,
    #[serde(default)]
    pub exposure: Vec<ExposureRule>,
    #[serde(default)]
    pub exec: ExecCap,
    /// Memory cap of a session's cell (its commands, MCP servers and browser engine): bytes, or
    /// `"off"`. Absent: half the physical memory ([`cell_memory`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_memory: Option<CellMemory>,
}

/// `cell_memory` in `settings.json`: a byte count or `"off"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CellMemory {
    Bytes(u64),
    Off(Off),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Off {
    Off,
}

/// Smallest cap accepted: below it a shell and a compiler cannot even start.
pub const MIN_CELL_MEMORY: u64 = 64 << 20;

/// The cell memory cap in bytes (`None`: no cap): the setting when given, else `default`. The
/// default belongs to the kind of cell (see [`cell_memory`] and [`host_cell_memory`]).
pub fn resolve_cell_memory(
    setting: Option<CellMemory>,
    default: Option<u64>,
) -> Result<Option<u64>, String> {
    match setting {
        Some(CellMemory::Off(Off::Off)) => Ok(None),
        Some(CellMemory::Bytes(b)) if b < MIN_CELL_MEMORY => Err(format!(
            "{HOME_FILE}: cell_memory {b} is too small (at least {MIN_CELL_MEMORY} bytes = 64 MiB, or \"off\")"
        )),
        Some(CellMemory::Bytes(b)) => Ok(Some(b)),
        None => Ok(default),
    }
}

/// The cap of an OS cell: the setting, else half of the physical memory (D9).
pub fn cell_memory(home: &Path) -> Result<Option<u64>, String> {
    resolve_cell_memory(
        load_home(home)?.cell_memory,
        log10_cell::total_memory().map(|t| t / 2),
    )
}

/// The cap of the `host` cell (the machine or container log10 itself runs in): the setting, else
/// the container's own memory limit if it has one, else none. Half the machine's memory would
/// kill a job the container lets run (D9).
pub fn host_cell_memory(home: &Path) -> Result<Option<u64>, String> {
    resolve_cell_memory(load_home(home)?.cell_memory, log10_cell::container_memory())
}

/// The workspace's file: tightening only, whatever it says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub exposure: Vec<ExposureRule>,
}

/// Everything a session's decisions and its fixed prefix depend on, as of one `Admin::Config`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effective {
    pub developer: Vec<Rule>,
    pub home: Home,
    pub project: Project,
    pub system: String,
    /// The role's default rules (a home role file's), at the Operator's level.
    #[serde(default)]
    pub role_rules: Vec<Rule>,
}

impl Effective {
    /// The bytes stored as the digest's blob. Deterministic: the snapshot has no maps.
    pub fn bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn digest(&self) -> String {
        hex(&blob(&self.bytes()).0)
    }

    /// The kernel's rule layers; answers are added by the gate.
    pub fn rules(&self) -> Rules {
        let mut r = Rules::default();
        r.developer.clone_from(&self.developer);
        r.operator.clone_from(&self.home.rules);
        r.operator.extend(self.role_rules.iter().cloned());
        r.project.clone_from(&self.project.rules);
        r.restricted.clone_from(&self.home.restricted);
        r
    }
}

pub fn hex(b: &[u8; 32]) -> String {
    blake3::Hash::from_bytes(*b).to_hex().to_string()
}

/// A missing file is the empty one. Errors name the file and the line, never its content.
fn load<T: Default + for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    match crate::tool::read_text(path) {
        Ok(b) => serde_json::from_str(&b).map_err(|e| {
            format!(
                "{}: invalid settings ({:?}, line {})",
                path.display(),
                e.classify(),
                e.line()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{}: {}", path.display(), e.kind())),
    }
}

/// A rule whose target nothing can match is refused: a deny like that would silently do nothing.
pub(crate) fn check_rules(path: &Path, rules: &[Rule]) -> Result<(), String> {
    match rules.iter().position(|r| !reachable(&r.target)) {
        Some(i) => Err(format!(
            "{}: rule {}: no target can match its `target`; fix or remove the rule",
            path.display(),
            i + 1
        )),
        None => Ok(()),
    }
}

pub fn load_home(home: &Path) -> Result<Home, String> {
    let path = home.join(HOME_FILE);
    let h: Home = load(&path)?;
    check_rules(&path, &h.rules)?;
    Ok(h)
}

pub fn load_project(workspace: &Path) -> Result<Project, String> {
    let path = workspace.join(PROJECT_FILE);
    let p: Project = load(&path)?;
    check_rules(&path, &p.rules)?;
    Ok(p)
}

/// An "always" answer: one more Operator rule in the home file ([`update`]).
pub fn add_home_rule(home: &Path, rule: Rule) -> Result<(), String> {
    let path = home.join(HOME_FILE);
    update(&path, |h: &mut Home| {
        if !h.rules.contains(&rule) {
            h.rules.push(rule);
        }
        // Never write a file that could not be loaded again.
        check_rules(&path, &h.rules)
    })
}

/// A lock older than this is a crashed writer's and is taken over.
const STALE_LOCK: std::time::Duration = std::time::Duration::from_secs(30);

/// The one way the Host's JSON files are changed: take `<file>.lock` (made with `create_new`,
/// so two processes cannot both hold it), read, change with `f`, write a temp file, rename it
/// over the file, release. Two writers never lose each other's change, and a crash never leaves
/// half a file. `f` refusing leaves the file as it was.
pub fn update<T, R>(path: &Path, f: impl FnOnce(&mut T) -> Result<R, String>) -> Result<R, String>
where
    T: Default + Serialize + for<'de> Deserialize<'de>,
{
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let fail = |e: std::io::Error| format!("cannot write {name}: {}", e.kind());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let lock = path.with_file_name(format!("{name}.lock"));
    let start = std::time::Instant::now();
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
        {
            Ok(_) => break,
            // Windows answers "denied" while the last holder's lock file is being deleted.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied
                ) =>
            {
                let old = std::fs::metadata(&lock)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > STALE_LOCK);
                if old {
                    std::fs::remove_file(&lock).ok();
                } else if start.elapsed() > STALE_LOCK {
                    return Err(format!("{name} is locked by another writer"));
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            Err(e) => return Err(fail(e)),
        }
    }
    let result = (|| {
        let mut v: T = load(path)?;
        let r = f(&mut v)?;
        let json = serde_json::to_vec_pretty(&v).map_err(|_| format!("cannot encode {name}"))?;
        let tmp = path.with_file_name(format!("{name}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, json).map_err(fail)?;
        // Windows refuses to replace a file a reader has open for a moment: try again briefly.
        let mut tries = 0;
        loop {
            match std::fs::rename(&tmp, path) {
                Ok(()) => break,
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && tries < 200 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => {
                    std::fs::remove_file(&tmp).ok();
                    return Err(fail(e));
                }
            }
        }
        Ok(r)
    })();
    std::fs::remove_file(&lock).ok();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_no_target_can_match_does_not_load() {
        use log10_proto::{Class, Labels, Pattern, Permit};
        let dir = crate::testutil::tmp("dead-rule");
        let rule = |t: &str| Rule {
            tool: Pattern::Any,
            target: Pattern::Prefix(t.into()),
            class: Class::Read,
            args: vec![],
            labels: Labels::default(),
            roles: vec![],
            value: Permit::Deny,
        };
        let text = |r: Rule| serde_json::json!({ "rules": [rule("net:a.org"), r] }).to_string();
        std::fs::create_dir_all(dir.join(".log10")).unwrap();
        for (t, ok) in [("net:*.a.org", true), ("net:*.", false)] {
            std::fs::write(dir.join(HOME_FILE), text(rule(t))).unwrap();
            std::fs::write(dir.join(PROJECT_FILE), text(rule(t))).unwrap();
            let (h, p) = (load_home(&dir).map(|_| ()), load_project(&dir).map(|_| ()));
            assert_eq!((h.is_ok(), p.is_ok()), (ok, ok), "{t}");
            for e in [h, p].into_iter().filter_map(Result::err) {
                assert!(e.contains("rule 2") && !e.contains("net:"), "{e}");
            }
        }
        // A rule like that is never written either.
        std::fs::remove_file(dir.join(HOME_FILE)).unwrap();
        assert!(add_home_rule(&dir, rule("net:*.")).is_err());
        assert!(!dir.join(HOME_FILE).exists());
    }

    #[test]
    fn cell_memory_default_is_the_cells_own_and_the_setting_wins() {
        let parse = |j: &str| serde_json::from_str::<Home>(j).map(|h| h.cell_memory);
        assert_eq!(resolve_cell_memory(None, Some(8 << 30)), Ok(Some(8 << 30)));
        assert_eq!(resolve_cell_memory(None, None), Ok(None));
        // A host cell with no container limit has no default cap; a limit becomes its cap.
        assert_eq!(resolve_cell_memory(None, Some(6 << 30)), Ok(Some(6 << 30)));
        let set = parse(r#"{"cell_memory": 1073741824}"#).unwrap();
        assert_eq!(resolve_cell_memory(set, Some(16 << 30)), Ok(Some(1 << 30)));
        let off = parse(r#"{"cell_memory": "off"}"#).unwrap();
        assert_eq!(resolve_cell_memory(off, Some(16 << 30)), Ok(None));
        for small in ["0", "1048576"] {
            let s = parse(&format!(r#"{{"cell_memory": {small}}}"#)).unwrap();
            let e = resolve_cell_memory(s, Some(16 << 30)).unwrap_err();
            assert!(e.contains("too small"), "{e}");
        }
        assert!(parse(r#"{"cell_memory": "lots"}"#).is_err());
        assert!(parse(r#"{"cell_memory": -1}"#).is_err());
        // Unset, the field stays out of the snapshot bytes (old digests are unchanged).
        assert!(
            !serde_json::to_string(&Home::default())
                .unwrap()
                .contains("cell_memory")
        );
    }
}
