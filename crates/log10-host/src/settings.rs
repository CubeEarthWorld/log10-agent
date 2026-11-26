//! Settings are files, events are the log (design §3.5). The home file is the Operator's and is
//! canonical; the workspace file can only tighten. What a session decides with is the
//! [`Effective`] snapshot; its bytes are stored as a blob and its hash is the `digest` of the
//! session's `Admin::Config`, so the rules behind every decision stay readable after the files
//! change.

use log10_kernel::decide::Rules;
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

pub fn load_home(home: &Path) -> Result<Home, String> {
    load(&home.join(HOME_FILE))
}

pub fn load_project(workspace: &Path) -> Result<Project, String> {
    load(&workspace.join(PROJECT_FILE))
}

/// An "always" answer: one more Operator rule in the home file, written through a temp file and
/// a rename so a crash never leaves half a file.
pub fn add_home_rule(home: &Path, rule: Rule) -> Result<(), String> {
    let mut h = load_home(home)?;
    if !h.rules.contains(&rule) {
        h.rules.push(rule);
    }
    let fail = |e: std::io::Error| format!("cannot write {HOME_FILE}: {}", e.kind());
    let json = serde_json::to_vec_pretty(&h).map_err(|_| format!("cannot encode {HOME_FILE}"))?;
    std::fs::create_dir_all(home).map_err(fail)?;
    let tmp = home.join(format!("{HOME_FILE}.tmp"));
    std::fs::write(&tmp, json).map_err(fail)?;
    std::fs::rename(&tmp, home.join(HOME_FILE)).map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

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
