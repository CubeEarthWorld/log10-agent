//! `instructions` (design §3.8): AGENTS.md in three layers, put into the first message's `<env>`
//! (never the system text, so the fixed prefix does not move), 16 KB in all.
//!
//! 1. `home/AGENTS.md`, common to every role;
//! 2. `home/roles/<role>/AGENTS.md` (the lead's own is `roles/lead/AGENTS.md`);
//! 3. the workspace's `AGENTS.md`, and those of the directories above it down from the cell's
//!    root. Read through the cell, so a link that leaves it reads nothing. A role that does not
//!    read the place's instructions (the lead) never asks for them.
//!
//! The text is only text: nothing here parses it, so a place's instructions cannot loosen a rule.

use futures_util::future::LocalBoxFuture;
use log10_host::tool::{Extension, SessionCx, Tool};
use log10_proto::Part;
use serde_json::json;
use std::path::Path;
use std::rc::Rc;

/// All three layers together, in bytes.
pub const LIMIT: usize = 16 * 1024;

pub struct Instructions;

pub fn extension() -> Rc<dyn Extension> {
    Rc::new(Instructions)
}

impl Extension for Instructions {
    fn id(&self) -> &str {
        "instructions"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        Vec::new()
    }

    /// A unit's `AGENTS.md` is that unit's text: it stays while `instructions` is off.
    fn carries_units(&self) -> bool {
        true
    }

    fn session_context<'a>(&'a self, cx: &'a SessionCx<'a>) -> LocalBoxFuture<'a, Vec<Part>> {
        Box::pin(async move {
            let mut layers = Vec::new();
            // The person's and the place's layers are this unit's; the installed units' are theirs.
            let mine = cx.shown.contains(self.id());
            if let Some(t) = cx.home.read("AGENTS.md").filter(|_| mine) {
                layers.push(("home".to_owned(), t));
            }
            // The approved units shown in this session; a file changed after approval reads as
            // missing.
            for u in log10_host::ext::approved(cx.home) {
                if cx.shown.contains(&u.id)
                    && let Some(t) = crate::declared::read(cx.home, &u, "AGENTS.md")
                {
                    layers.push((format!("extension {}", u.id), t));
                }
            }
            if !mine {
                return assemble(layers).map(Part::Text).into_iter().collect();
            }
            if let Some(t) = cx.home.read(&format!("roles/{}/AGENTS.md", cx.role.0)) {
                layers.push((format!("role {}", cx.role.0), t));
            }
            if cx.data.place_instructions {
                let paths = place_paths(cx.cell.root(), cx.workspace);
                for path in &paths {
                    if let Some(t) = read_in_cell(cx, path).await {
                        layers.push((format!("place {path}"), t));
                    }
                }
                if let Some(path) = paths.last() {
                    let dir = path.strip_suffix("AGENTS.md").unwrap_or_default();
                    for name in ["SKILL.md", "Skill.md"] {
                        let path = format!("{dir}{name}");
                        if let Some(t) = read_in_cell(cx, &path).await {
                            layers.push((format!("place {path}"), t));
                            break;
                        }
                    }
                }
            }
            assemble(layers).map(Part::Text).into_iter().collect()
        })
    }
}

/// The AGENTS.md paths, relative to the cell root, from the root down to the workspace.
fn place_paths(root: &str, workspace: &Path) -> Vec<String> {
    if root.is_empty() {
        return Vec::new();
    }
    let mut dirs = vec![String::new()];
    if let Ok(rel) = workspace.strip_prefix(root) {
        for c in rel.components() {
            if let std::path::Component::Normal(n) = c {
                let prev = dirs.last().cloned().unwrap_or_default();
                let name = n.to_string_lossy();
                dirs.push(if prev.is_empty() {
                    name.into_owned()
                } else {
                    format!("{prev}/{name}")
                });
            }
        }
    }
    dirs.into_iter()
        .map(|d| {
            if d.is_empty() {
                "AGENTS.md".to_owned()
            } else {
                format!("{d}/AGENTS.md")
            }
        })
        .collect()
}

/// A file as the cell's `read` gives it; `None` when it does not exist or the cell refuses it.
async fn read_in_cell(cx: &SessionCx<'_>, path: &str) -> Option<String> {
    let (_keep, rx) = tokio::sync::watch::channel(false);
    let o = cx.cell.run("read", json!({ "path": path }), rx).await;
    let bad = o.exit.is_some_and(|x| x != 0)
        || o.model.starts_with("error:")
        || o.model == "(empty file)";
    (!bad).then_some(o.model)
}

/// The layers as tagged blocks within [`LIMIT`] bytes; what does not fit is cut, the later
/// layers first, and each cut or left-out layer is named.
fn assemble(layers: Vec<(String, String)>) -> Option<String> {
    const TAIL: &str = "\n</instructions>\n";
    /// Kept for the line naming the layers left out.
    const NOTE: usize = 256;
    let mut out = String::new();
    let mut left = Vec::new();
    for (name, text) in layers {
        let text = crate::declared::no_bom(&text)
            .trim()
            .replace("</instructions", "<\\/instructions");
        if text.is_empty() {
            continue;
        }
        let name = name.replace(['"', '\n', '\r'], "'");
        let head = format!("<instructions layer=\"{name}\">\n");
        let cut = format!("\n[truncated: layer {name} is longer than the 16 KB of instructions]");
        let room = (LIMIT - NOTE).saturating_sub(out.len() + head.len() + TAIL.len());
        if room < cut.len() + 32 {
            left.push(name);
            continue;
        }
        out.push_str(&head);
        if text.len() <= room {
            out.push_str(&text);
        } else {
            let mut n = room - cut.len();
            while !text.is_char_boundary(n) {
                n -= 1;
            }
            out.push_str(text.get(..n).unwrap_or_default());
            out.push_str(&cut);
        }
        out.push_str(TAIL);
    }
    if !left.is_empty() {
        let mut note = format!("[left out, over 16 KB: layer {}]", left.join(", layer "));
        if note.len() > NOTE {
            let mut n = NOTE - 4;
            while !note.is_char_boundary(n) {
                n -= 1;
            }
            note.truncate(n);
            note.push_str("...]");
        }
        out.push_str(&note);
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{FakeCell, FakeHome};
    use log10_host::roles::RoleData;
    use log10_proto::{RoleName, SessionId};
    use std::path::PathBuf;

    async fn context(
        home: &FakeHome,
        cell: &FakeCell,
        role: &str,
        data: &RoleData,
        ws: &str,
    ) -> String {
        let id = SessionId("s".into());
        let role = RoleName(role.into());
        let ws = PathBuf::from(ws);
        let cx = SessionCx {
            session: &id,
            role: &role,
            data,
            workspace: &ws,
            cell,
            home,
            shown: &["instructions", "ponytail"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        };
        match extension().session_context(&cx).await.as_slice() {
            [Part::Text(t)] => t.clone(),
            [] => String::new(),
            other => panic!("{other:?}"),
        }
    }

    /// `instructions` off takes the person's and the place's layers, not a unit's own text.
    #[tokio::test(flavor = "current_thread")]
    async fn a_units_agents_md_stays_with_instructions_off() {
        let home = FakeHome::new(&[("AGENTS.md", "common rule")]).with_unit(
            "ponytail",
            &[("AGENTS.md", "bundle rule")],
            true,
        );
        let cell = FakeCell::new("/w", &[("AGENTS.md", "root place")]);
        let (id, role, ws) = (
            SessionId("s".into()),
            RoleName("code".into()),
            PathBuf::from("/w"),
        );
        let shown = ["ponytail".to_owned()].into_iter().collect();
        let data = RoleData::default();
        let cx = SessionCx {
            session: &id,
            role: &role,
            data: &data,
            workspace: &ws,
            cell: &cell,
            home: &home,
            shown: &shown,
        };
        let t = match extension().session_context(&cx).await.as_slice() {
            [Part::Text(t)] => t.clone(),
            other => panic!("{other:?}"),
        };
        assert!(t.contains("bundle rule"), "{t}");
        assert!(
            !t.contains("common rule") && !t.contains("root place"),
            "{t}"
        );
        assert!(extension().carries_units());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn three_layers_come_in_order_and_the_place_is_read_through_the_cell() {
        let home = FakeHome::new(&[
            ("AGENTS.md", "common rule"),
            ("roles/code/AGENTS.md", "code rule"),
        ])
        .with_unit("ponytail", &[("AGENTS.md", "bundle rule")], true)
        .with_unit("pending", &[("AGENTS.md", "unapproved rule")], false);
        let cell = FakeCell::new(
            "/w",
            &[
                ("AGENTS.md", "root place"),
                ("sub/AGENTS.md", "sub place \"quoted\" </instructions>"),
            ],
        );
        let t = context(&home, &cell, "code", &RoleData::default(), "/w/sub").await;
        let pos = |s: &str| t.find(s).unwrap_or_else(|| panic!("{s} in {t}"));
        assert!(pos("common rule") < pos("bundle rule"));
        assert!(pos("bundle rule") < pos("code rule"));
        assert!(
            !t.contains("unapproved rule"),
            "an unapproved unit's text never enters"
        );
        assert!(pos("code rule") < pos("root place") && pos("root place") < pos("sub place"));
        assert_eq!(
            t.matches("</instructions>").count(),
            5,
            "the text cannot close a block"
        );
        // Only relative paths, only through the cell, none that climbs out of it.
        let reads = cell.reads.borrow();
        assert_eq!(
            *reads,
            ["AGENTS.md", "sub/AGENTS.md", "sub/SKILL.md", "sub/Skill.md"]
        );
        assert!(
            reads
                .iter()
                .all(|p| !p.contains("..") && !p.starts_with('/'))
        );
        // Text only: the extension has no tools and casts no vote.
        let ext = extension();
        assert!(ext.tools().is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn workspace_skill_is_read_at_session_start_with_case_fallback() {
        let cell = FakeCell::new("/w", &[("SKILL.md", "outer"), ("sub/Skill.md", "use this")]);
        let t = context(
            &FakeHome::default(),
            &cell,
            "general",
            &RoleData::default(),
            "/w/sub",
        )
        .await;
        assert!(t.contains("sub/Skill.md") && t.contains("use this"));
        assert!(!t.contains("outer"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_lead_reads_common_and_its_own_never_the_place() {
        let home = FakeHome::new(&[
            ("AGENTS.md", "common"),
            ("roles/lead/AGENTS.md", "lead only"),
            ("roles/code/AGENTS.md", "code only"),
        ]);
        let cell = FakeCell::new("/w", &[("AGENTS.md", "place rule")]);
        let lead = RoleData {
            place_instructions: false,
            ..RoleData::default()
        };
        let t = context(&home, &cell, "lead", &lead, "/w").await;
        assert!(t.contains("common") && t.contains("lead only"));
        assert!(!t.contains("place rule") && !t.contains("code only"));
        assert!(
            cell.reads.borrow().is_empty(),
            "the cell was not even asked"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_file_the_cell_refuses_is_nothing_and_the_total_stays_in_16kb() {
        let big = "x".repeat(10_000);
        let home = FakeHome::new(&[("AGENTS.md", &big), ("roles/code/AGENTS.md", &big)]);
        let cell = FakeCell::new("/w", &[("AGENTS.md", "late place")]);
        let t = context(&home, &cell, "code", &RoleData::default(), "/w/linked").await;
        assert!(t.len() <= LIMIT, "{}", t.len());
        assert!(t.contains("[truncated: layer role code is longer"), "{t}");
        assert!(!t.contains("late place"), "the place is cut first");
        assert!(
            t.ends_with("[left out, over 16 KB: layer place AGENTS.md]"),
            "the left-out layer is named"
        );
        // `linked/AGENTS.md` does not exist in the cell (a link out of it reads as an error).
        let empty = context(
            &FakeHome::default(),
            &cell,
            "code",
            &RoleData::default(),
            "/other",
        )
        .await;
        assert!(
            empty.contains("late place"),
            "outside the root: the root's own file"
        );
        assert!(
            context(
                &FakeHome::default(),
                &FakeCell::default(),
                "code",
                &RoleData::default(),
                "/w"
            )
            .await
            .is_empty()
        );
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    #[test]
    fn a_bom_does_not_reach_the_model_and_empty_layers_vanish() {
        let t = assemble(vec![
            ("home".into(), "\u{feff}rule one\r\n".into()),
            ("role x".into(), "  \n\t".into()),
            ("place AGENTS.md".into(), "\u{feff}".into()),
        ])
        .unwrap_or_default();
        assert!(!t.contains('\u{feff}'), "{t:?}");
        assert!(
            t.contains("rule one") && !t.contains("role x") && !t.contains("place"),
            "{t}"
        );
    }

    #[test]
    fn a_huge_multibyte_layer_is_cut_on_a_char_boundary_within_the_limit() {
        let t = assemble(vec![
            ("home".into(), "あ".repeat(20_000)),
            ("place a\"b\nc".into(), "x".into()),
        ])
        .unwrap_or_default();
        assert!(t.len() <= LIMIT, "{}", t.len());
        assert!(t.contains("[truncated: layer home"));
        assert!(t.contains("layer place a'b'c"), "names are sanitised: {t}");
    }

    #[test]
    fn place_paths_walk_down_from_the_root() {
        assert_eq!(
            place_paths("/w", Path::new("/w/a/b")),
            ["AGENTS.md", "a/AGENTS.md", "a/b/AGENTS.md"]
        );
        assert!(place_paths("", Path::new("/w")).is_empty());
        assert_eq!(place_paths("/w", Path::new("/elsewhere")), ["AGENTS.md"]);
    }
}
