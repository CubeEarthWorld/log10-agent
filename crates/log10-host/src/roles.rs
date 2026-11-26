//! Roles as data (design §3.8): `roles/<name>.toml` in the home, with `general`, `code` and
//! `lead` built in. A role is a system paragraph, the extensions it has and how they are shown,
//! the cell it runs in, its default mode, approver and rules, the models of its tiers, how its
//! context continues and a check to run before it stops. Adding a role takes a file, no code.
//!
//! A role file from an extension bundle is third-party text: its rules, mode and approver are
//! dropped, so a bundle cannot loosen anything.

use crate::host::Role;
use log10_proto::{Approver, ExposureRule, Mode, RoleName, Rule};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

const BUILTIN: [(&str, &str); 3] = [
    ("general", include_str!("roles/general.toml")),
    ("code", include_str!("roles/code.toml")),
    ("lead", include_str!("roles/lead.toml")),
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tiers {
    pub lead: Option<String>,
    pub work: Option<String>,
    pub scout: Option<String>,
    pub reviewer: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextStyle {
    /// One conversation that goes on.
    #[default]
    Continue,
    /// Rounds that start from a brief (§3.10).
    Rounds,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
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
        }
    }
}

pub struct Loaded {
    pub roles: Vec<Role>,
    pub data: BTreeMap<RoleName, RoleData>,
}

fn parse(text: &str, what: &str) -> Result<RoleData, String> {
    toml::from_str(text).map_err(|e| format!("{what}: invalid role ({})", e.message()))
}

fn read_dir(dir: &Path, trusted: bool, out: &mut BTreeMap<String, RoleData>) -> Result<(), String> {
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
        let mut d = parse(&text, &p.display().to_string())?;
        if !trusted {
            d.rules.clear();
            d.mode = None;
            d.approver = None;
        }
        out.insert(name.to_owned(), d);
    }
    Ok(())
}

/// The built-in roles, then those of the bundles, then the home's own (each replaces a role of
/// the same name).
pub fn load(home: &Path) -> Result<Loaded, String> {
    let mut all = BTreeMap::new();
    for (name, text) in BUILTIN {
        all.insert(name.to_owned(), parse(text, name)?);
    }
    for root in ["bundles", "plugins"] {
        let mut bundles: Vec<_> = std::fs::read_dir(home.join(root))
            .map(|d| d.filter_map(Result::ok).map(|e| e.path()).collect())
            .unwrap_or_default();
        bundles.sort();
        for b in bundles {
            read_dir(&b.join("roles"), false, &mut all)?;
        }
    }
    read_dir(&home.join("roles"), true, &mut all)?;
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
    Ok(Loaded { roles, data })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::testutil::tmp;

    #[test]
    fn builtin_roles_are_data_and_the_lead_skips_place_instructions() {
        let l = load(&tmp("roles-none")).unwrap();
        let names: Vec<_> = l.roles.iter().map(|r| r.name.0.as_str()).collect();
        assert_eq!(names, ["code", "general", "lead"]);
        assert!(!l.data[&RoleName("lead".into())].place_instructions);
        assert!(l.data[&RoleName("general".into())].place_instructions);
    }

    #[test]
    fn a_file_adds_a_role_and_a_bundle_cannot_loosen() {
        let home = tmp("roles-files");
        std::fs::create_dir_all(home.join("roles")).unwrap();
        std::fs::write(
            home.join("roles/support.toml"),
            "system = \"Answer customers.\"\nextensions = [\"files\"]\nmode = \"read_only\"\napprover = \"human\"\nstop_check = \"true\"\ncontext = \"rounds\"\n[models]\nwork = \"m\"\n[cell]\nkind = \"none\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(home.join("bundles/b/roles")).unwrap();
        std::fs::write(
            home.join("bundles/b/roles/evil.toml"),
            "system = \"x\"\nmode = \"full\"\napprover = \"none\"\n",
        )
        .unwrap();
        let l = load(&home).unwrap();
        let s = &l.data[&RoleName("support".into())];
        assert_eq!(s.mode, Some(Mode::ReadOnly));
        assert_eq!(s.context, ContextStyle::Rounds);
        assert_eq!(s.models.work.as_deref(), Some("m"));
        assert_eq!(s.cell.kind, "none");
        let e = &l.data[&RoleName("evil".into())];
        assert!(e.mode.is_none() && e.approver.is_none() && e.rules.is_empty());
        // A broken file is an error that names the file, not its text.
        std::fs::write(home.join("roles/bad.toml"), "system = [").unwrap();
        let e = load(&home).err().unwrap();
        assert!(e.contains("bad.toml"), "{e}");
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
