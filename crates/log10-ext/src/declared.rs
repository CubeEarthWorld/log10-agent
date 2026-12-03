//! What the declared extensions (skills, command tools, instructions) share: where their files
//! are. A file is the person's own (`<kind>/` in the home, trusted) or comes in an installed
//! unit's approved version (extensions.md §2.2), read only through the hash table made at its
//! approval: a file changed after approval reads as missing.

use log10_host::ext::{self, Approved};
use log10_host::tool::Home;
use std::rc::Rc;

/// An approved unit's version seen as a home: paths are inside the unit, every read is checked.
pub(crate) struct UnitHome {
    pub(crate) home: Rc<dyn Home>,
    pub(crate) unit: Approved,
}

impl Home for UnitHome {
    fn read(&self, rel: &str) -> Option<String> {
        read(self.home.as_ref(), &self.unit, rel)
    }

    fn list(&self, rel: &str) -> Vec<String> {
        self.unit.list(rel)
    }
}

impl UnitHome {
    /// Every file is as approved (before a command of the unit runs).
    pub(crate) fn intact(&self) -> bool {
        intact(self.home.as_ref(), &self.unit)
    }
}

/// `rel` of an approved version through its table; a file of the table that no longer reads as
/// approved has the version recorded as changed ([`intact`]).
pub(crate) fn read(home: &dyn Home, unit: &Approved, rel: &str) -> Option<String> {
    let text = unit.read(home, rel);
    let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    if text.is_none() && unit.list(dir).iter().any(|n| n == name) {
        intact(home, unit);
    }
    text
}

/// Every file of the version is as approved; if not, the version is marked changed in the state
/// table (§2.2: it is not read again, the next generation leaves it out, and the list says so).
pub(crate) fn intact(home: &dyn Home, unit: &Approved) -> bool {
    let ok = unit.intact(home);
    if !ok && let (Some(root), Some((_, hex))) = (home.root(), unit.dir.rsplit_once('/')) {
        ext::mark_tampered(root, &unit.id, &format!("b3:{hex}"));
    }
    ok
}

/// Where declared files come from: the person's own home (no unit), then each unit given (the
/// approved ones of a registry generation, or a candidate an approval checks).
pub(crate) struct Source {
    pub(crate) home: Rc<dyn Home>,
    /// The unit, for its tools' group (`unit:<id>`) and its checks.
    pub(crate) unit: Option<Rc<UnitHome>>,
}

impl Source {
    pub(crate) fn group(&self) -> Option<String> {
        self.unit
            .as_ref()
            .map(|u| format!("{}{}", ext::GROUP, u.unit.id))
    }

    pub(crate) fn unit_id(&self) -> Option<&str> {
        self.unit.as_ref().map(|u| u.unit.id.as_str())
    }
}

pub(crate) fn sources(home: &Rc<dyn Home>, units: &[Approved]) -> Vec<Source> {
    let mut v = vec![Source {
        home: Rc::clone(home),
        unit: None,
    }];
    for unit in units {
        let u = Rc::new(UnitHome {
            home: Rc::clone(home),
            unit: unit.clone(),
        });
        v.push(Source {
            home: Rc::clone(&u) as Rc<dyn Home>,
            unit: Some(u),
        });
    }
    v
}

/// A name a person can type after `/` and the model can call.
pub(crate) fn name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
}

/// A declared description in full (the tool spec), trimmed and cut to this many bytes.
pub(crate) const DESCRIPTION_MAX: usize = 1024;

/// `s` without the UTF-8 byte order mark. Home files lose it in `read_text`; this is for text read
/// through the cell (workspace AGENTS.md layers), which has no such step.
#[cfg(feature = "instructions")]
pub(crate) fn no_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

/// The first line, cut to `max` bytes at a character boundary.
pub(crate) fn one_line(s: &str, max: usize) -> String {
    bounded(s.lines().next().unwrap_or_default(), max)
}

/// `s` trimmed and cut to `max` bytes at a character boundary.
pub(crate) fn bounded(s: &str, max: usize) -> String {
    let s = s.trim();
    let mut n = max.min(s.len());
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s.get(..n).unwrap_or_default().trim_end().to_owned()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use log10_host::tool::FsHome;

    /// A file changed after approval is recorded: the version is marked tampered and is no
    /// longer among the approved ones.
    #[test]
    fn a_changed_file_marks_the_version_tampered() {
        let home = std::env::temp_dir().join(format!("log10-declared-{}", std::process::id()));
        std::fs::remove_dir_all(&home).ok();
        std::fs::create_dir_all(&home).unwrap();
        let all = [
            (
                "extension.toml",
                "id = \"acme\"
",
            ),
            ("skills/a/SKILL.md", "body"),
        ]
        .iter()
        .map(|(p, t)| ((*p).to_owned(), t.as_bytes().to_vec()))
        .collect();
        let (id, hash) = ext::install_files(&home, &[], "test", &all, false).unwrap();
        ext::approve(&home, &[], &id, &hash, &|_: &std::path::Path| {
            Ok(Default::default())
        })
        .unwrap();
        let fs = FsHome(home.clone());
        let [unit] = ext::approved(&fs).try_into().unwrap();
        assert_eq!(
            read(&fs, &unit, "skills/a/SKILL.md").as_deref(),
            Some("body")
        );
        assert!(
            read(&fs, &unit, "skills/a/other.md").is_none(),
            "not in the table"
        );
        assert_eq!(
            ext::approved(&fs).len(),
            1,
            "a file outside the table is no change"
        );
        std::fs::write(home.join(&unit.dir).join("skills/a/SKILL.md"), "evil").unwrap();
        assert!(read(&fs, &unit, "skills/a/SKILL.md").is_none());
        assert!(
            ext::approved(&fs).is_empty(),
            "the changed version is marked"
        );
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn dot_in_name_is_rejected() {
        assert!(name_ok("valid-tool_1"));
        assert!(!name_ok("foo.bar"));
        assert!(!name_ok(""));
        assert!(!name_ok(&"a".repeat(65)));
    }
}
