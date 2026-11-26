//! Deterministic fake models, so the harness is testable without a network.

use crate::tasks::Task;
use crate::world::World;
use log10_host::catalog;
use log10_host::error::Error;
use log10_host::model::{Event, Format, Item, Model, Provider, Resolve, Settings, Stop, encode};
use log10_kernel::project::{Part, Request};
use log10_proto::{Call, CallId, Json, Usage};
use serde_json::{Value, json};
use std::cell::Cell;
use std::rc::Rc;
use tokio::sync::mpsc::{Receiver, channel};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// Follows the expected path: (drill into the group,) search by name words, call.
    Follow,
    /// Searches with words that match nothing, then gives up.
    BadSearch,
    /// Calls the tool without searching first.
    NoSearch,
}

impl Variant {
    pub fn parse(s: &str) -> Result<Variant, String> {
        match s {
            "follow" | "" => Ok(Variant::Follow),
            "confused" | "bad-search" => Ok(Variant::BadSearch),
            "no-search" => Ok(Variant::NoSearch),
            v => Err(format!(
                "unknown scripted variant `{v}` (follow, confused, no-search)"
            )),
        }
    }
}

/// The calls the model will make, one per request, then it answers in text.
pub fn plan(task: &Task, w: &World, v: Variant) -> Vec<(String, Value)> {
    let bridge = w.format != Format::Anthropic;
    let call = |name: &str, args: &Value| {
        if w.deferred() && bridge {
            (
                catalog::CALL.to_owned(),
                json!({"name": name, "arguments": args}),
            )
        } else {
            (name.to_owned(), args.clone())
        }
    };
    let search = |q: String| (catalog::SEARCH.to_owned(), json!({"query": q}));
    let mut out = Vec::new();
    match v {
        Variant::BadSearch => {
            if w.deferred() && !task.steps.is_empty() {
                out.push(search("zzqx plugh".into()));
            }
        }
        Variant::NoSearch => {
            for s in task.steps.iter().take(1) {
                out.push(call(&s.tool, &s.args));
            }
        }
        Variant::Follow => {
            for s in &task.steps {
                if w.deferred() {
                    out.push(search(format!(
                        "{} {}",
                        s.short().replace('_', " "),
                        s.group()
                    )));
                }
                out.push(call(&s.tool, &s.args));
            }
        }
    }
    out
}

pub struct Scripted {
    plan: Vec<(String, Value)>,
    provider: Provider,
    prev_total: Cell<u64>,
    /// The wire length of the last send, shared with the wrapping `Shared` harness so the
    /// token estimate reuses it instead of encoding the request a second time.
    total_of: Option<Rc<Cell<u64>>>,
}

impl Scripted {
    /// `total_of`: the `Shared` harness's wire-length cell, when one wraps this model.
    pub fn with_total(
        plan: Vec<(String, Value)>,
        provider: Provider,
        total_of: Option<Rc<Cell<u64>>>,
    ) -> Self {
        Self {
            plan,
            provider,
            prev_total: Cell::new(0),
            total_of,
        }
    }
}

impl Model for Scripted {
    async fn send(
        &self,
        req: &Request,
        settings: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<Receiver<Item>, Error> {
        let done = req
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter(|p| matches!(p, Part::Call(_)))
            .count();
        // Tokens ~ bytes / 4; everything the previous request sent is a cache hit.
        let total = match &self.total_of {
            Some(c) => c.replace(0) / 4,
            None => (encode(req, settings, &self.provider, resolve).len() / 4) as u64,
        };
        let cached = self.prev_total.replace(total).min(total);
        let mut usage = Usage {
            input: total - cached,
            cache_read: cached,
            ..Usage::default()
        };
        let (tx, rx) = channel(8);
        let send = |i: Item| drop(tx.try_send(i));
        if let Some((name, input)) = self.plan.get(done) {
            usage.output = (input.to_string().len() / 4 + 1) as u64;
            send(Ok(Event::Call(Call {
                id: CallId(format!("c{done}")),
                tool: name.clone(),
                args: Json(input.to_string()),
            })));
            send(Ok(Event::Usage(usage)));
            send(Ok(Event::Stop(Stop::ToolUse)));
        } else {
            usage.output = 3;
            send(Ok(Event::Text("Done.".into())));
            send(Ok(Event::Usage(usage)));
            send(Ok(Event::Stop(Stop::EndTurn)));
        }
        Ok(rx)
    }
}
