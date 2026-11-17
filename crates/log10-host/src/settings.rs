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
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| {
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
