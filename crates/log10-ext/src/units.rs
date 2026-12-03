//! The declared extensions of installed units (extensions.md §2.2–§2.3, §4.3): what a registry
//! generation registers for the approved units, and the check an install and an approval run on
//! a version (it loads the way a generation does, so a version that would not load, or would
//! take a name something else holds, is refused before it is kept or approved).

use crate::declared::UnitHome;
use crate::mcp;
use log10_host::ext::{self, Approved};
use log10_host::host::Declare;
use log10_host::tool::{Extension, FsHome, Home};
use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;

/// The Host's [`Declare`]: the skills and command tools of the home and of the units given, and
/// the units' MCP servers when `mcp` (the one MCP extension every generation shares) is given.
pub fn declare(home: Rc<dyn Home>, cmd_shell: bool, mcp: Option<Rc<mcp::Mcp>>) -> Declare {
    Rc::new(move |units: &[Approved]| {
        let mut v = vec![
            crate::skills::of_units(Rc::clone(&home), units),
            crate::commands::of_units(&home, units, cmd_shell)?,
        ];
        v.extend(mcp.as_ref().map(|m| m.declare(units)));
        Ok(v)
    })
}

/// The names a unit's version may not take (§2.2): every registered tool, role and MCP server
/// but the unit's own.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Taken {
    pub tools: BTreeSet<String>,
    pub roles: BTreeSet<String>,
    pub servers: BTreeSet<String>,
}

impl Taken {
    /// For unit `id`: the tools of `shared` (the extensions every generation shares, as given to
    /// the Host) and of the declared extensions of the home and every other approved unit; the
    /// roles the home loads but the unit's own; the servers of the home's and the other units'
    /// `mcp.toml`.
    pub fn of(
        home: &Path,
        shared: &[Rc<dyn Extension>],
        cmd_shell: bool,
        id: &str,
    ) -> Result<Self, String> {
        let h: Rc<dyn Home> = Rc::new(FsHome(home.to_path_buf()));
        let others: Vec<Approved> = ext::approved(h.as_ref())
            .into_iter()
            .filter(|u| u.id != id)
            .collect();
        let mut tools = BTreeSet::new();
        let declared = declare(Rc::clone(&h), cmd_shell, None)(&others)?;
        for x in shared.iter().chain(&declared) {
            tools.extend(x.tools().iter().map(|t| t.spec().name.clone()));
        }
        let roles = log10_host::roles::load(home)?
            .data
            .into_iter()
            .filter(|(_, d)| d.unit.as_deref() != Some(id))
            .map(|(n, _)| n.0)
            .collect();
        let mut servers: BTreeSet<String> = mcp::server_names(h.as_ref()).into_iter().collect();
        for u in others {
            servers.extend(mcp::server_names(&UnitHome {
                home: Rc::clone(&h),
                unit: u,
            }));
        }
        Ok(Self {
            tools,
            roles,
            servers,
        })
    }
}

/// A home that shows nothing of its own: only the unit's files are read through it, so the
/// declared extensions made on it hold the unit's names alone (a home skill of the same name
/// would otherwise hide the unit's).
struct Only(Rc<dyn Home>);

impl Home for Only {
    fn read(&self, _: &str) -> Option<String> {
        None
    }
    fn read_bytes(&self, rel: &str) -> Option<Vec<u8>> {
        self.0.read_bytes(rel)
    }
    fn list(&self, _: &str) -> Vec<String> {
        Vec::new()
    }
}

/// The unit id and the version hash of a version folder (`home/extensions/<id>/<hex>`).
fn id_hash(dir: &Path) -> Result<(String, String), String> {
    let name = |p: Option<&Path>| {
        p.and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .ok_or_else(|| format!("not a version folder: {}", dir.display()))
    };
    Ok((name(dir.parent())?, format!("b3:{}", name(Some(dir))?)))
}

/// The [`ext::Check`] for versions of the home's units: loads the version as a generation would
/// (its skills, command tools, roles and `mcp.toml`), refuses a file that does not load, a tool
/// named `mcp__…`, and every name in `taken`; returns the hashes of its MCP servers' commands
/// resolved on `platform` (an approval pins them). With no `platform` (an install), commands are
/// not resolved and nothing is pinned.
pub fn check<'a>(
    home: &'a Path,
    taken: &'a Taken,
    cmd_shell: bool,
    platform: Option<&'a dyn mcp::Platform>,
) -> impl Fn(&Path) -> Result<BTreeSet<String>, String> + 'a {
    move |dir: &Path| {
        let (id, hash) = id_hash(dir)?;
        let unit = ext::candidate(home, &id, &hash)?;
        let h: Rc<dyn Home> = Rc::new(FsHome(home.to_path_buf()));
        let only: Rc<dyn Home> = Rc::new(Only(Rc::clone(&h)));
        let group = format!("{}{id}", ext::GROUP);
        let at = format!("extension `{id}`");
        for x in declare(only, cmd_shell, None)(std::slice::from_ref(&unit))? {
            if let Some(n) = x.notices().into_iter().find(|n| n.contains(&at)) {
                return Err(n);
            }
            for t in x.tools() {
                if t.group() != Some(group.as_str()) {
                    continue;
                }
                let n = &t.spec().name;
                if n.starts_with("mcp__") {
                    return Err(format!("{at}: the tool name `{n}` is kept for MCP servers"));
                }
                if taken.tools.contains(n) {
                    return Err(format!("{at}: the tool name `{n}` is taken"));
                }
            }
        }
        let dir = home.join(&unit.dir);
        let files = UnitHome {
            home: Rc::clone(&h),
            unit,
        };
        for file in files.list("roles") {
            let Some(name) = file.strip_suffix(".toml") else {
                continue;
            };
            let text = files
                .read(&format!("roles/{file}"))
                .ok_or_else(|| format!("{at}: roles/{file} cannot be read"))?;
            toml::from_str::<log10_host::roles::RoleData>(&text)
                .map_err(|e| format!("{at}: roles/{file}: {}", e.message()))?;
            if taken.roles.contains(name) {
                return Err(format!("{at}: the role name `{name}` is taken"));
            }
        }
        let servers = mcp::unit_servers(&files, Some(&dir), platform, &taken.servers)
            .map_err(|e| format!("{at}: {e}"))?;
        Ok(servers
            .into_iter()
            .map(|(_, _, h)| h)
            .filter(|h| !h.is_empty())
            .collect())
    }
}

/// The whole [`ext::Check`] a front passes to `install::add`, `install::update` and
/// `ext::approve`: the names taken now ([`Taken::of`] for the version's unit, with `shared` the
/// extensions the Host shares between generations, `Host::shared`) and [`check`].
pub fn checker<'a>(
    home: &'a Path,
    shared: &'a [Rc<dyn Extension>],
    cmd_shell: bool,
    platform: Option<&'a dyn mcp::Platform>,
) -> impl Fn(&Path) -> Result<BTreeSet<String>, String> + 'a {
    move |dir: &Path| {
        let (id, _) = id_hash(dir)?;
        let taken = Taken::of(home, shared, cmd_shell, &id)?;
        check(home, &taken, cmd_shell, platform)(dir)
    }
}

/// The [`ext::Check`] of a front that builds no registry (a screen's shell, the TUI): the
/// built-in tool names are the ones the Host last registered (`ext::REGISTERED`), commands are
/// resolved on `PATH` as the Host's platform does. A clash the list misses still leaves the
/// unit out when the Host loads it.
pub fn home_checker(home: &Path) -> impl Fn(&Path) -> Result<BTreeSet<String>, String> + '_ {
    move |dir: &Path| {
        let (id, _) = id_hash(dir)?;
        let mut taken = Taken::of(home, &[], false, &id)?;
        taken.tools.extend(ext::registered_tools(home));
        check(home, &taken, false, Some(&mcp::PathOnly))(dir)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn tmp(n: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("log10-units-{n}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn files(f: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
        f.iter()
            .map(|(p, t)| ((*p).to_owned(), t.as_bytes().to_vec()))
            .collect()
    }

    fn tool(name: &str) -> String {
        format!("name = \"{name}\"\ndescription = \"d\"\ncommand = \"echo hi\"\n")
    }

    #[test]
    fn a_version_that_clashes_or_does_not_load_is_refused_at_install_and_approval() {
        let home = tmp("check");
        // The person's own tool and skill, and a role of the home.
        std::fs::create_dir_all(home.join("tools")).unwrap();
        std::fs::write(home.join("tools/mine.toml"), tool("mine")).unwrap();
        std::fs::create_dir_all(home.join("skills/tidy")).unwrap();
        std::fs::write(home.join("skills/tidy/SKILL.md"), "tidy up").unwrap();
        let taken = Taken::of(&home, &[], false, "acme").unwrap();
        assert!(taken.tools.contains("mine") && taken.tools.contains("tidy"));
        assert!(taken.roles.contains("general"));
        let c = check(&home, &taken, false, None);
        let try_add = |f: &[(&str, &str)]| {
            let mut all = files(f);
            all.insert("extension.toml".into(), b"id = \"acme\"\n".to_vec());
            ext::install_checked(&home, &[], "test", &all, false, &c)
        };
        let e = try_add(&[("tools/mine.toml", &tool("mine"))]).unwrap_err();
        assert!(e.contains("`mine` is taken"), "{e}");
        // A skill hidden by the home's of the same name is still a clash.
        let e = try_add(&[("skills/tidy/SKILL.md", "x")]).unwrap_err();
        assert!(e.contains("`tidy` is taken"), "{e}");
        let e = try_add(&[("roles/general.toml", "system = \"x\"\n")]).unwrap_err();
        assert!(e.contains("role name `general`"), "{e}");
        let e = try_add(&[("tools/bad.toml", "command = [")]).unwrap_err();
        assert!(e.contains("bad.toml"), "{e}");
        let e = try_add(&[("mcp.toml", "[servers.a_b]\ncommand = \"x\"\n")]).unwrap_err();
        assert!(e.contains("a_b"), "{e}");
        assert!(
            !home.join("extensions/acme").exists(),
            "nothing is left behind"
        );
        // A version that loads is kept, waits, and is approved with the same check.
        let (id, hash) = try_add(&[("tools/fresh.toml", &tool("fresh"))]).unwrap();
        ext::approve(&home, &[], &id, &hash, &c).unwrap();
        // Another unit may not take its tool now.
        let taken = Taken::of(&home, &[], false, "other").unwrap();
        assert!(taken.tools.contains("fresh"));
        // A front without a registry checks against the names the Host last registered.
        ext::write_registered(&home, &["read".to_owned()].into_iter().collect()).unwrap();
        let mut all = files(&[("tools/read.toml", &tool("read"))]);
        all.insert("extension.toml".into(), b"id = \"other\"\n".to_vec());
        let e = ext::install_checked(&home, &[], "test", &all, false, &home_checker(&home))
            .unwrap_err();
        assert!(e.contains("`read` is taken"), "{e}");
    }

    #[test]
    fn a_generation_declares_the_units_it_is_given() {
        let home = tmp("declare");
        let mut all = files(&[("tools/fresh.toml", &tool("fresh"))]);
        all.insert("extension.toml".into(), b"id = \"acme\"\n".to_vec());
        let (_, hash) = ext::install_files(&home, &[], "test", &all, false).unwrap();
        let h: Rc<dyn Home> = Rc::new(FsHome(home.clone()));
        let names = |units: &[Approved]| -> Vec<String> {
            declare(Rc::clone(&h), false, None)(units)
                .unwrap()
                .iter()
                .flat_map(|x| x.tools())
                .map(|t| t.spec().name.clone())
                .collect()
        };
        assert!(!names(&[]).contains(&"fresh".to_owned()));
        let unit = ext::candidate(&home, "acme", &hash).unwrap();
        assert!(names(&[unit]).contains(&"fresh".to_owned()));
    }
}
