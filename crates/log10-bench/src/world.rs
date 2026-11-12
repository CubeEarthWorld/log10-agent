//! One benchmark world: a catalog of recording tools, shown to the model in one of the arms.

use crate::catalogs;
use crate::score::Executed;
use futures_util::future::LocalBoxFuture;
use log10_host::cell::Output;
use log10_host::error::Error;
use log10_host::model::Format;
use log10_host::prompt::{Builder, COMMON};
use log10_host::tools::{HostTool, Registry, Toolbox};
use log10_kernel::catalog::{self, Catalog, Exposure, Rule, Settings, Tool};
use log10_proto::Mode;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arm {
    /// Every tool declared whole (baseline).
    Direct,
    /// Deferred: index in `<env>` plus `tool_search`.
    Deferred,
    /// Deferred with the index forced down to per-group counts, so a group has to be drilled into.
    Groups,
    /// The product default: `direct_budget` decides (small catalogs become all-direct).
    Auto,
}

impl Arm {
    pub fn name(self) -> &'static str {
        match self {
            Arm::Direct => "direct",
            Arm::Deferred => "deferred",
            Arm::Groups => "groups",
            Arm::Auto => "auto",
        }
    }
    pub fn parse(s: &str) -> Result<Vec<Arm>, String> {
        s.split(',')
            .flat_map(|a| match a.trim() {
                "all" => vec![
                    Ok(Arm::Direct),
                    Ok(Arm::Deferred),
                    Ok(Arm::Groups),
                    Ok(Arm::Auto),
                ],
                "direct" => vec![Ok(Arm::Direct)],
                "deferred" => vec![Ok(Arm::Deferred)],
                "groups" => vec![Ok(Arm::Groups)],
                "auto" => vec![Ok(Arm::Auto)],
                x => vec![Err(format!(
                    "unknown arm `{x}` (direct, deferred, groups, auto, all)"
                ))],
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    None,
    Full,
    Names,
    Counts,
}

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Tier::None => "none",
            Tier::Full => "full",
            Tier::Names => "names",
            Tier::Counts => "counts",
        }
    }
}

pub fn tier_of(index: &str) -> Tier {
    if index.is_empty() {
        Tier::None
    } else if index.contains(" - ") {
        Tier::Full
    } else if index.lines().skip(1).any(|l| l.starts_with(' ')) {
        Tier::Names
    } else {
        Tier::Counts
    }
}

/// Records the call and returns a canned result. No side effects.
struct Recorder {
    spec: Tool,
    log: Rc<RefCell<Vec<Executed>>>,
}

impl HostTool for Recorder {
    fn spec(&self) -> &Tool {
        &self.spec
    }
    fn call<'a>(&'a self, args: Value) -> LocalBoxFuture<'a, Result<Output, Error>> {
        Box::pin(async move {
            let model = catalogs::canned(&self.spec, &args);
            self.log.borrow_mut().push(Executed {
                name: self.spec.name.clone(),
                args,
                class: self.spec.class,
            });
            Ok(Output {
                model,
                display: None,
                exit: None,
            })
        })
    }
}

pub struct World {
    #[cfg(test)]
    pub catalog: Catalog,
    pub toolbox: Rc<Toolbox>,
    pub log: Rc<RefCell<Vec<Executed>>>,
    /// The session Builder: system text, no cell tools, exposure settings and index budget.
    pub builder: Builder,
    pub tier: Tier,
    /// Byte budget the index was built with.
    pub budget: usize,
    pub tools: usize,
    pub format: Format,
    pub arm: Arm,
    /// Some tool is hidden behind `tool_search` (false for Direct and for small Auto catalogs).
    deferred: bool,
}

/// The smallest budget at which the index is the per-group counts tier with every group listed.
fn counts_budget(c: &Catalog) -> usize {
    (100..=20_000)
        .step_by(10)
        .find(|b| {
            let s = catalog::index(c, *b);
            tier_of(&s) == Tier::Counts && !s.contains("more group")
        })
        .unwrap_or(catalog::INDEX_BUDGET)
}

impl World {
    /// `index_budget`: the `<env>` index budget of the `Deferred` arm.
    pub fn build(
        size: usize,
        arm: Arm,
        format: Format,
        index_budget: usize,
    ) -> Result<World, String> {
        let g = catalogs::generate(size);
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut reg = Registry::default();
        for (name, blurb) in &g.groups {
            reg.group(name, blurb);
        }
        for t in g.tools {
            let r = Recorder {
                spec: t,
                log: log.clone(),
            };
            reg.add(Rc::new(r))?;
        }
        let mut s = Settings::default();
        if arm != Arm::Auto {
            // Deferred arms measure deferral whatever the catalog size.
            s.direct_budget = 0;
        }
        if arm == Arm::Direct {
            s.user.push(Rule {
                pattern: "*".into(),
                exposure: Exposure::Direct,
            });
        }
        let catalog = reg.catalog(&s);
        s.index_budget = if arm == Arm::Groups {
            counts_budget(&catalog)
        } else {
            index_budget
        };
        let index = catalog::index(&catalog, s.index_budget);
        let deferred = !catalog.names(Exposure::Deferred).is_empty();
        let system = format!(
            "{COMMON}
You have no shell or files here; act for the user through the provided tools. Call a tool only when one fits the request; if none fits, say so."
        );
        let builder_budget = s.index_budget;
        let builder = Builder::app("bench", &system, s);
        let toolbox = Toolbox {
            registry: reg,
            // The benchmark measures finding and calling, not approval: connector calls run.
            mode: Mode::FullAccess,
            gate: None,
        };
        Ok(World {
            tools: catalog.tools().len(),
            #[cfg(test)]
            catalog,
            toolbox: Rc::new(toolbox),
            log,
            builder,
            tier: tier_of(&index),
            budget: builder_budget,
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

    #[test]
    fn arms_shape_the_prefix() {
        let d = World::build(300, Arm::Direct, Format::Chat, 2000).unwrap();
        assert_eq!(d.catalog.names(Exposure::Direct).len(), 300);
        assert!(d.tier == Tier::None);
        let f = World::build(300, Arm::Deferred, Format::Chat, 2000).unwrap();
        assert_eq!(f.catalog.names(Exposure::Deferred).len(), 300);
        let g = World::build(300, Arm::Groups, Format::Chat, 2000).unwrap();
        assert_eq!(g.tier, Tier::Counts);
        for n in [30, 1000] {
            assert_eq!(
                World::build(n, Arm::Groups, Format::Chat, 2000)
                    .unwrap()
                    .tier,
                Tier::Counts
            );
        }
    }

    #[test]
    fn auto_follows_the_product_default() {
        let small = World::build(30, Arm::Auto, Format::Chat, 2000).unwrap();
        assert!(!small.deferred() && small.tier == Tier::None);
        let big = World::build(1000, Arm::Auto, Format::Chat, 2000).unwrap();
        assert!(big.deferred());
        assert!(
            World::build(30, Arm::Deferred, Format::Chat, 2000)
                .unwrap()
                .deferred()
        );
    }

    #[test]
    fn index_tier_follows_the_budget() {
        let w = World::build(30, Arm::Deferred, Format::Chat, 100_000).unwrap();
        assert_eq!(w.tier, Tier::Full);
        let w = World::build(300, Arm::Deferred, Format::Chat, 5_000).unwrap();
        assert!(matches!(w.tier, Tier::Names | Tier::Counts));
    }
}
