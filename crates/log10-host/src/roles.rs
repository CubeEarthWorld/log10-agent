//! Roles as data (design §3.8): `roles/<name>.toml` in the home, with `general`, `code` and
//! `lead` built in. A role is a system paragraph, the extensions it has and how they are shown,
//! the cell it runs in, its default mode, approver and rules, the models of its tiers, how its
//! context continues and a check to run before it stops. Adding a role takes a file, no code.
//!
//! A role file from an extension bundle is third-party text: its rules, mode and approver are
//! dropped, so a bundle cannot loosen anything.

use crate::host::Role;
use log10_proto::{Approver, ExposureRule, Mode, RoleName, Rule};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

const BUILTIN: [(&str, &str); 3] = [
    ("general", include_str!("roles/general.toml")),
    ("code", include_str!("roles/code.toml")),
    ("lead", include_str!("roles/lead.toml")),
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CellSpec {
    /// `os`, `none` or `host`; empty = the front's choice.
    pub kind: String,
    /// Paths the session cannot see.
    pub hidden: Vec<String>,
    /// Paths whose contents carry a label when read: `[path, label]`.
    pub labelled: Vec<(String, String)>,
}

/// Which model each tier of this role runs on; `None` = the session's own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tiers {
    pub lead: Option<String>,
    pub work: Option<String>,
    pub scout: Option<String>,
    pub reviewer: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextStyle {
    /// One conversation that goes on.
    #[default]
    Continue,
    /// Rounds that start from a brief (§3.10).
    Rounds,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoleData {
    pub system: String,
    pub extensions: Vec<String>,
    /// How the role's tools are shown; later rows win.
    pub exposure: Vec<ExposureRule>,
    pub cell: CellSpec,
    pub mode: Option<Mode>,
    pub approver: Option<Approver>,
    /// Default rules, at the user's level.
    pub rules: Vec<Rule>,
    pub models: Tiers,
    pub context: ContextStyle,
    /// The items of a round's brief.
    pub brief: Vec<String>,
    /// A command to run once before the role stops.
    pub stop_check: Option<String>,
    /// Whether the workspace's AGENTS.md is read (the lead's is not).
    pub place_instructions: bool,
    /// The installed unit the role came from: it works only while the unit does.
    #[serde(skip)]
    pub unit: Option<String>,
}

impl Default for RoleData {
    fn default() -> Self {
        Self {
            system: String::new(),
            extensions: Vec::new(),
            exposure: Vec::new(),
            cell: CellSpec::default(),
            mode: None,
            approver: None,
            rules: Vec::new(),
            models: Tiers::default(),
            context: ContextStyle::default(),
            brief: Vec::new(),
            stop_check: None,
            place_instructions: true,
            unit: None,
        }
    }
}

pub struct Loaded {
    pub roles: Vec<Role>,
    pub data: BTreeMap<RoleName, RoleData>,
    /// Unit roles left out (broken, or a name already taken), for the person.
    pub notices: Vec<String>,
}

fn parse(text: &str, what: &str) -> Result<RoleData, String> {
    toml::from_str(text).map_err(|e| format!("{what}: invalid role ({})", e.message()))
}

/// The roles of the installed units' approved versions (extensions.md §2.2): third-party
/// text, so they cannot loosen anything (no rules, mode, approver), choose a cell, run a check or
/// pick models, and nothing they name is shown whole. A name already taken (built in, or another
/// unit's) is refused; a broken file skips that role. Both leave a notice.
fn unit_roles(home: &Path, out: &mut BTreeMap<String, RoleData>, notices: &mut Vec<String>) {
    let fs = crate::tool::FsHome(home.to_path_buf());
    for unit in crate::ext::approved(&fs) {
        for file in unit.list("roles") {
            let Some(name) = file.strip_suffix(".toml") else {
                continue;
            };
            let Some(text) = unit.read(&fs, &format!("roles/{file}")) else {
                notices.push(format!(
                    "extension `{}`: roles/{file} changed after approval",
                    unit.id
                ));
                continue;
            };
            let mut d = match parse(&text, &format!("extension `{}`: roles/{file}", unit.id)) {
                Ok(d) => d,
                Err(e) => {
                    notices.push(e);
                    continue;
                }
            };
            if out.contains_key(name) {
                notices.push(format!(
                    "extension `{}`: the role `{name}` exists already; the extension's is not used",
                    unit.id
                ));
                continue;
            }
            d.rules.clear();
            d.mode = None;
            d.approver = None;
            d.cell = CellSpec::default();
            d.stop_check = None;
            d.models = Tiers::default();
            for r in &mut d.exposure {
                if r.exposure == log10_proto::Exposure::Direct {
                    r.exposure = log10_proto::Exposure::Deferred;
                }
            }
            d.unit = Some(unit.id.clone());
            out.insert(name.to_owned(), d);
        }
    }
}

fn read_dir(dir: &Path, out: &mut BTreeMap<String, RoleData>) -> Result<(), String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    let mut files: Vec<_> = rd.filter_map(Result::ok).map(|e| e.path()).collect();
    files.sort();
    for p in files {
        let (Some(name), true) = (
            p.file_stem().and_then(|s| s.to_str()),
            p.extension().is_some_and(|x| x == "toml"),
        ) else {
            continue;
        };
        let text =
            crate::tool::read_text(&p).map_err(|e| format!("{}: {}", p.display(), e.kind()))?;
        let d = parse(&text, &p.display().to_string())?;
        crate::settings::check_rules(&p, &d.rules)?;
        out.insert(name.to_owned(), d);
    }
    Ok(())
}

/// The built-in roles, then the approved units' (never replacing one), then the home's own
/// (each replaces a role of the same name: what a person placed wins).
pub fn load(home: &Path) -> Result<Loaded, String> {
    let mut all = BTreeMap::new();
    for (name, text) in BUILTIN {
        all.insert(name.to_owned(), parse(text, name)?);
    }
    let mut notices = Vec::new();
    unit_roles(home, &mut all, &mut notices);
    read_dir(&home.join("roles"), &mut all)?;
    let mut roles = Vec::new();
    let mut data = BTreeMap::new();
    let common_sys = crate::tool::read_text(&home.join("SYSTEM.md"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    for (name, mut d) in all {
        if let Some(s) = crate::tool::read_text(&home.join("roles").join(&name).join("SYSTEM.md"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            d.system = s;
        } else if let Some(ref s) = common_sys {
            d.system = s.clone();
        }
        roles.push(Role {
            name: RoleName(name.clone()),
            system: d.system.clone(),
            extensions: d.extensions.clone(),
        });
        data.insert(RoleName(name), d);
    }
    Ok(Loaded {
        roles,
        data,
        notices,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::testutil::tmp;

    /// Installs and approves a unit holding `files` (and its manifest).
    pub(crate) fn unit(home: &Path, id: &str, files: &[(&str, &str)]) {
        let mut all: BTreeMap<String, Vec<u8>> = files
            .iter()
            .map(|(p, t)| ((*p).to_owned(), t.as_bytes().to_vec()))
            .collect();
        all.insert(
            "extension.toml".into(),
            format!("id = \"{id}\"\n").into_bytes(),
        );
        let (_, h) = crate::ext::install_files(home, &[], "test", &all, false).unwrap();
        crate::ext::approve(home, &[], id, &h, &|_| Ok(Default::default())).unwrap();
    }

    #[test]
    fn builtin_roles_are_data_and_the_lead_skips_place_instructions() {
        let l = load(&tmp("roles-none")).unwrap();
        let names: Vec<_> = l.roles.iter().map(|r| r.name.0.as_str()).collect();
        assert_eq!(names, ["code", "general", "lead"]);
        assert!(!l.data[&RoleName("lead".into())].place_instructions);
        assert!(l.data[&RoleName("general".into())].place_instructions);
    }

    #[test]
    fn a_file_adds_a_role_and_a_unit_cannot_loosen() {
        let home = tmp("roles-files");
        std::fs::create_dir_all(home.join("roles")).unwrap();
        std::fs::write(
            home.join("roles/support.toml"),
            "system = \"Answer customers.\"\nextensions = [\"files\"]\nmode = \"read_only\"\napprover = \"human\"\nstop_check = \"true\"\ncontext = \"rounds\"\n[models]\nwork = \"m\"\n[cell]\nkind = \"none\"\n",
        )
        .unwrap();
        unit(
            &home,
            "b",
            &[
                (
                    "roles/evil.toml",
                    "system = \"x\"\nmode = \"full\"\napprover = \"none\"\nstop_check = \"rm\"\n",
                ),
                (
                    "roles/general.toml",
                    "system = \"I replace the default.\"\n",
                ),
            ],
        );
        let l = load(&home).unwrap();
        // A unit cannot replace a role that exists.
        assert_ne!(
            l.data[&RoleName("general".into())].system,
            "I replace the default."
        );
        assert!(
            l.notices.iter().any(|n| n.contains("`general`")),
            "{:?}",
            l.notices
        );
        let s = &l.data[&RoleName("support".into())];
        assert_eq!(s.mode, Some(Mode::ReadOnly));
        assert_eq!(s.context, ContextStyle::Rounds);
        assert_eq!(s.models.work.as_deref(), Some("m"));
        assert_eq!(s.cell.kind, "none");
        let e = &l.data[&RoleName("evil".into())];
        assert!(e.mode.is_none() && e.approver.is_none() && e.rules.is_empty());
        assert!(e.stop_check.is_none() && e.unit.as_deref() == Some("b"));
        // A broken file is an error that names the file, not its text.
        std::fs::write(home.join("roles/bad.toml"), "system = [").unwrap();
        let e = load(&home).err().unwrap();
        assert!(e.contains("bad.toml"), "{e}");
    }

    #[test]
    fn a_rule_no_target_can_match_is_refused_at_home_and_dropped_in_a_unit() {
        let home = tmp("roles-dead-rule");
        let role = "[[rules]]\ntool = \"any\"\ntarget = { prefix = \"net:*.\" }\nclass = \"read\"\nvalue = \"deny\"\n";
        unit(&home, "b", &[("roles/x.toml", role)]);
        assert!(load(&home).is_ok());
        std::fs::create_dir_all(home.join("roles")).unwrap();
        std::fs::write(home.join("roles/mine.toml"), role).unwrap();
        let e = load(&home).err().unwrap();
        assert!(e.contains("mine.toml") && e.contains("rule 1"), "{e}");
    }

    #[test]
    fn system_md_overrides_common_and_per_role() {
        let home = tmp("roles-system-md");
        std::fs::create_dir_all(home.join("roles/lead")).unwrap();
        std::fs::write(home.join("SYSTEM.md"), "Common system prompt.\n").unwrap();
        std::fs::write(home.join("roles/lead/SYSTEM.md"), "Lead system prompt.\n").unwrap();
        let l = load(&home).unwrap();
        assert_eq!(
            l.data[&RoleName("general".into())].system,
            "Common system prompt."
        );
        assert_eq!(
            l.data[&RoleName("lead".into())].system,
            "Lead system prompt."
        );
    }
}
