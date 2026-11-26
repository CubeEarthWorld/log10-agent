//! One benchmark world: a catalog of recording tools, shown to the model in one of the arms.
//!
//! v2: the tools live in one `Extension` the Host registers, each under its generated group
//! (`Tool::group`, `Extension::groups`). The Host writes the index of those groups into the
//! session's first message (`<tools>`); it is computed here too, to report its tier.

use crate::catalogs;
use crate::score::Executed;
use futures_util::future::LocalBoxFuture;
use log10_host::catalog::{self, Catalog, Exposure, Settings, Tool};
use log10_host::model::Format;
use log10_host::tool::{Cx, Extension, Output, Tool as HostTool};
use log10_kernel::grant::Grant;
use log10_proto::{Callers, Class, Json, Target, ToolSpec, Touch};
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arm {
    /// Every tool declared whole (baseline).
    Direct,
    /// Deferred: the Host's bridge (`tool_search`, `tool_call`) finds and loads tools.
    Deferred,
    /// The product default: the developer's exposure is kept (here: Direct). The v2 Host never
    /// promotes tools by size (`direct_budget` 0), so the old "small catalogs become all-direct"
    /// rule is gone.
    Auto,
}

impl Arm {
    pub fn name(self) -> &'static str {
        match self {
            Arm::Direct => "direct",
            Arm::Deferred => "deferred",
            Arm::Auto => "auto",
        }
    }
    pub fn parse(s: &str) -> Result<Vec<Arm>, String> {
        s.split(',')
            .flat_map(|a| match a.trim() {
                "all" => vec![Ok(Arm::Direct), Ok(Arm::Deferred), Ok(Arm::Auto)],
                "direct" => vec![Ok(Arm::Direct)],
                "deferred" => vec![Ok(Arm::Deferred)],
                "auto" => vec![Ok(Arm::Auto)],
                x => vec![Err(format!(
                    "unknown arm `{x}` (direct, deferred, auto, all)"
                ))],
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    None,
    Full,
    /// Group, count and the group's description.
    Described,
    Counts,
}

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Tier::None => "none",
            Tier::Full => "full",
            Tier::Described => "described",
            Tier::Counts => "counts",
        }
    }
}

pub fn tier_of(index: &str) -> Tier {
    if index.is_empty() {
        Tier::None
    } else if index.contains(" - ") {
        Tier::Full
    } else if index.lines().skip(1).any(|l| l.contains("): ")) {
        Tier::Described
    } else {
        Tier::Counts
    }
}

/// Records the call and returns a canned result. No side effects.
struct Recorder {
    tool: Tool,
    spec: ToolSpec,
    /// The bench's scoring class (Read vs write), kept alongside: the gate judges the touch
    /// below, which is a Commit for every tool.
    class: Class,
    log: Rc<RefCell<Vec<Executed>>>,
}

impl HostTool for Recorder {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    /// Untrusted tools declare a Commit on their own name.
    fn touches(&self, _args: &Value) -> Vec<Touch> {
        vec![Touch {
            target: Target(format!("bench:{}", self.tool.name)),
            class: Class::Commit,
        }]
    }
    fn run<'a>(
        &'a self,
        args: Value,
        _grants: Vec<Grant>,
        _cx: Cx<'a>,
    ) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            let model = catalogs::canned(&self.tool, &args);
            self.log.borrow_mut().push(Executed {
                name: self.tool.name.clone(),
                args,
                class: self.class,
            });
            Output::ok(model)
        })
    }
    fn exposure(&self) -> Exposure {
        self.tool.exposure
    }
    fn group(&self) -> Option<&str> {
        Some(&self.tool.group)
    }
}

/// All the recorders, as one extension the Host registers under the role.
struct Bench {
    tools: Vec<Rc<dyn HostTool>>,
    groups: Vec<(String, String)>,
}

impl Extension for Bench {
    fn id(&self) -> &str {
        "bench"
    }
    fn tools(&self) -> Vec<Rc<dyn HostTool>> {
        self.tools.clone()
    }
    fn groups(&self) -> Vec<(String, String)> {
        self.groups.clone()
    }
}

pub struct World {
    #[cfg(test)]
    pub catalog: Catalog,
    /// The recording tools, as the Host registers them.
    pub extension: Rc<dyn Extension>,
    pub log: Rc<RefCell<Vec<Executed>>>,
    /// The role's system text.
    pub system: String,
    pub tier: Tier,
    /// Byte budget of the index the Host sends.
    pub budget: usize,
    pub tools: usize,
    pub format: Format,
    pub arm: Arm,
    /// Some tool is hidden behind `tool_search` (false for Direct and Auto).
    deferred: bool,
}

impl World {
    pub fn build(size: usize, arm: Arm, format: Format) -> Result<World, String> {
        let g = catalogs::generate(size);
        let log = Rc::new(RefCell::new(Vec::new()));
        // Direct and Auto declare every tool direct; the deferred arms measure deferral whatever
        // the catalog size. Auto keeps the developer's exposure: the v2 Host never promotes by
        // size (direct_budget 0), so the old size-based promotion is gone.
        let exposure = match arm {
            Arm::Direct | Arm::Auto => Exposure::Direct,
            Arm::Deferred => Exposure::Deferred,
        };
        let mut tools = Vec::new();
        let mut recorders: Vec<Rc<dyn HostTool>> = Vec::new();
        for mut t in g.tools {
            let class = g.classes.get(&t.name).copied().unwrap_or(Class::Read);
            t.exposure = exposure;
            let spec = ToolSpec {
                name: t.name.clone(),
                summary: t.description.clone(),
                schema: Json(t.schema.to_string()),
                callers: Callers::Model,
                retryable: false,
                paths: Vec::new(),
            };
            recorders.push(Rc::new(Recorder {
                tool: t.clone(),
                spec,
                class,
                log: log.clone(),
            }));
            tools.push(t);
        }
        // The same settings the Host uses: nothing becomes direct by size.
        let s = Settings {
            direct_budget: 0,
            ..Settings::default()
        };
        let catalog = Catalog::new(g.groups.clone(), tools, &s);
        let budget = catalog::INDEX_BUDGET;
        let index = catalog::index(&catalog, budget, format != Format::Anthropic);
        let deferred = !catalog.names(Exposure::Deferred).is_empty();
        let system = "You are a helpful agent. \
You have no shell or files here; act for the user through the provided tools. Call a tool only when one fits the request; if none fits, say so."
            .to_owned();
        Ok(World {
            tools: catalog.tools().len(),
            #[cfg(test)]
            catalog,
            extension: Rc::new(Bench {
                tools: recorders,
                groups: g.groups,
            }),
            log,
            system,
            tier: tier_of(&index),
            budget,
            format,
            arm,
            deferred,
        })
    }

    pub fn deferred(&self) -> bool {
        self.deferred
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arms_shape_the_prefix() {
        let d = World::build(300, Arm::Direct, Format::Chat).unwrap();
        assert_eq!(d.catalog.names(Exposure::Direct).len(), 300);
        assert!(d.tier == Tier::None);
        let f = World::build(300, Arm::Deferred, Format::Chat).unwrap();
        assert_eq!(f.catalog.names(Exposure::Deferred).len(), 300);
    }

    #[test]
    fn the_extension_declares_the_arms_exposure() {
        for (arm, e) in [
            (Arm::Direct, Exposure::Direct),
            (Arm::Auto, Exposure::Direct),
            (Arm::Deferred, Exposure::Deferred),
        ] {
            let w = World::build(30, arm, Format::Chat).unwrap();
            assert_eq!(w.extension.id(), "bench");
            assert!(w.extension.tools().iter().all(|t| t.exposure() == e));
        }
    }

    #[test]
    fn auto_keeps_the_developers_exposure() {
        // v2: no size-based promotion. Auto keeps what the developer declared (Direct here),
        // so even a big catalog stays direct; the deferred arms still defer at every size.
        for n in [30, 1000] {
            let w = World::build(n, Arm::Auto, Format::Chat).unwrap();
            assert!(!w.deferred() && w.tier == Tier::None);
            assert_eq!(w.catalog.names(Exposure::Direct).len(), n);
        }
        assert!(
            World::build(30, Arm::Deferred, Format::Chat)
                .unwrap()
                .deferred()
        );
    }

    /// R1: at 300 and 1,000 tools the index fits 2,000 B and names every generated group with
    /// its count, and `tool_search {"group": g}` lists each group instead of "unknown group".
    #[test]
    fn the_index_names_every_generated_group_and_each_group_lists() {
        for n in [30, 300, 1000] {
            let w = World::build(n, Arm::Deferred, Format::Chat).unwrap();
            let groups: Vec<(String, String)> = w.extension.groups();
            let tools = w.extension.tools();
            let index = catalog::index(&w.catalog, catalog::INDEX_BUDGET, true);
            assert!(
                index.len() <= 2_000 && !index.contains("more group"),
                "{n}: {index}"
            );
            for (g, _) in &groups {
                let count = tools
                    .iter()
                    .filter(|t| t.group() == Some(g.as_str()))
                    .count();
                assert!(count > 0, "{g}");
                assert!(
                    index.contains(&format!("{g} ({count})")) || w.tier == Tier::Full,
                    "{g}"
                );
                let (page, _) = catalog::search_call(&w.catalog, &json!({"group": g}), 0);
                assert!(
                    page.contains("\"list\"") && !page.contains("unknown group"),
                    "{page}"
                );
            }
            if n >= 300 {
                assert_ne!(w.tier, Tier::Full, "{n}");
            }
        }
    }
}
