//! Tools that run in the host process: an embedding app's own tools and MCP tools (design 3.4
//! 「大量の道具と MCP」). They feed the same `Catalog` as everything else, so a thousand app tools
//! cost an index line each until searched. Cell tools (read, edit, write, bash) stay in the cell.

use crate::cell::{Cell, Output};
use crate::error::Error;
use crate::model::{Format, Item, Model, Provider, Resolve, Settings, encode};
use crate::store::Store;
use futures_util::future::LocalBoxFuture;
use log10_kernel::attention::Attention;
use log10_kernel::catalog::{self, Catalog, Tool};
use log10_kernel::entry::{Admin, Entry};
use log10_kernel::grant::{self, Grant};
use log10_kernel::policy::{Decision, Effect, Policy};
use log10_kernel::project::Request;
use log10_kernel::taint::Taint;
use log10_proto::{Answer, Choice, Mode, RequestId, Scope, SessionId};
use serde_json::Value;
use std::collections::BTreeMap;
use std::rc::Rc;
use tokio::sync::mpsc::Receiver;

/// One in-process tool. Not `Send`: hosts run on one current_thread runtime and app tools hold
/// `Rc` state.
///
/// Contract: `spec().name` is unique and fixed for the session (the tools array is frozen);
/// `spec().class` is what the gate judges (read / reversible / irreversible / communicates). A
/// tool-level failure is an `Ok(Output)` starting with `error:`; `Err` means the tool's backend
/// is gone.
pub trait HostTool {
    fn spec(&self) -> &Tool;
    /// Checked before the gate and before `call`. The default is the catalog's schema check; an
    /// app adds its own rules (closed objects, date ranges) here.
    fn validate(&self, args: &Value) -> Result<(), String> {
        catalog::validate(&self.spec().schema, args)
    }
    /// The result carries text someone outside wrote (MCP, shared data): the caller records
    /// external taint before committing it.
    fn external(&self) -> bool {
        false
    }
    /// A successful call finishes the turn: the session sends no further request (an app's
    /// "reply now" tool).
    fn ends_turn(&self) -> bool {
        false
    }
    fn call<'a>(&'a self, args: Value) -> LocalBoxFuture<'a, Result<Output, Error>>;
    /// `call` from a session working in `workspace`: a tool that spools long results puts them
    /// there, where the model's `read` reaches them. The default ignores the workspace.
    fn call_in<'a>(
        &'a self,
        args: Value,
        _workspace: &'a std::path::Path,
    ) -> LocalBoxFuture<'a, Result<Output, Error>> {
        self.call(args)
    }
}

/// The host tools of a session, keyed by name, plus the one-line description of each group.
#[derive(Default, Clone)]
pub struct Registry {
    tools: BTreeMap<String, Rc<dyn HostTool>>,
    groups: BTreeMap<String, String>,
}

impl Registry {
    pub fn group(&mut self, name: &str, description: &str) {
        self.groups.insert(name.into(), description.into());
    }

    /// Refuses a second tool of the same name (the first stays) and the names of the cell's
    /// tools and the bridge: either would put one name twice in the tools array.
    pub fn add(&mut self, t: Rc<dyn HostTool>) -> Result<(), String> {
        const RESERVED: [&str; 8] = [
            "read",
            "edit",
            "write",
            "bash",
            "grep",
            "glob",
            catalog::SEARCH,
            catalog::CALL,
        ];
        let name = t.spec().name.clone();
        if RESERVED.contains(&name.as_str()) {
            return Err(format!("`{name}` is a built-in tool name"));
        }
        if self.tools.contains_key(&name) {
            return Err(format!("duplicate tool `{name}`"));
        }
        self.tools.insert(name, t);
        Ok(())
    }

    /// `s` carries the Builder's threshold and budget and the user/project overrides.
    pub fn catalog(&self, s: &catalog::Settings) -> Catalog {
        let specs = self.tools.values().map(|t| t.spec().clone()).collect();
        Catalog::new(self.groups.clone(), specs, s)
    }

    pub fn get(&self, name: &str) -> Option<&Rc<dyn HostTool>> {
        self.tools.get(name)
    }

    /// Validates, then calls. The caller has already checked `catalog::executable` and the gate.
    pub async fn call(&self, name: &str, args: Value) -> Result<Output, Error> {
        let Some(t) = self.tools.get(name) else {
            return Ok(text(format!("error: unknown tool `{name}`")));
        };
        if let Err(e) = t.validate(&args) {
            return Ok(text(format!("error: invalid arguments: {e}")));
        }
        t.call(args).await
    }
}

pub(crate) fn text(model: String) -> Output {
    Output {
        model,
        display: None,
        exit: None,
    }
}

/// Asked for an effect the policy does not allow outright (`Decision::Ask`): a `Grant` for that
/// effect runs the call, `None` refuses it. A human answers it (the conductor's attention queue,
/// an app's dialog); grants come only from `log10_kernel` (`authorize`, `Attention::answer`).
pub type Gate = Rc<dyn Fn(Effect, Taint) -> LocalBoxFuture<'static, Option<Grant>>>;

/// The `RequestId` of answers given by a command-line flag rather than a card.
pub const FLAG_ANSWER: &str = "cli:--no-sandbox";

/// A gate for a front whose human consented up front (`log10 exec --no-sandbox`): every
/// effect it is asked about is answered Allow, Once, through the kernel's attention queue. The
/// answer is appended to `log` (an `Admin::Answer`, request [`FLAG_ANSWER`]) before the grant is
/// handed out; if the append fails there is no grant.
pub fn consent<S: Store + 'static>(store: Rc<S>, log: SessionId) -> Gate {
    Rc::new(move |effect, _| {
        let (store, log) = (store.clone(), log.clone());
        Box::pin(async move {
            let mut q = Attention::default();
            let request = RequestId(FLAG_ANSWER.into());
            let key = effect.key();
            let id = q
                .ask(request, effect, log.clone(), String::new(), log.clone())
                .ok()?;
            let answer = Answer {
                request: id,
                choice: Choice::Allow,
                scope: Scope::Once,
            };
            let mut granted = q.answer(&answer).ok()?.grants;
            let entry = Entry::Admin(Admin::Answer { answer, key });
            store.append(&log, &entry).await.ok()?;
            granted.pop()
        })
    })
}

/// What a session needs for host tools: the tools, and who decides their effects. The gate sees
/// the real tool name and its connector class, never the bridge.
#[derive(Clone)]
pub struct Toolbox {
    pub registry: Registry,
    /// Mode of the policy `decide` applies first (`Auto`: reads run, the rest ask).
    pub mode: Mode,
    /// `None`: an effect that would need a human is refused.
    pub gate: Option<Gate>,
}

impl Default for Toolbox {
    fn default() -> Self {
        Self {
            registry: Registry::default(),
            mode: Mode::Auto,
            gate: None,
        }
    }
}

/// The effect of calling host tool `t`.
pub fn connector(t: &Tool) -> Effect {
    Effect::Connector {
        name: t.name.clone(),
        class: t.class,
    }
}

impl Toolbox {
    /// Decides `effect` given the lineage's taint: the policy's grant, else the gate's (a human's)
    /// for `Ask`. The caller redeems the grant against the same effect right before the effect.
    pub async fn authorize(&self, effect: Effect, taint: Taint) -> Result<Grant, Decision> {
        let policy = Policy {
            mode: self.mode,
            rules: Vec::new(),
        };
        match grant::authorize(&effect, &policy, taint) {
            Err(Decision::Ask) => match &self.gate {
                Some(g) => g(effect, taint).await.ok_or(Decision::Deny),
                None => Err(Decision::Ask),
            },
            r => r,
        }
    }
}

/// The cell of an app without a shell: every cell tool is refused.
pub struct NoCell;

impl Cell for NoCell {
    async fn run(&self, name: &str, _: &Value) -> Result<Output, Error> {
        Ok(text(format!("error: unknown tool `{name}`")))
    }
    async fn cancel(&self) -> Result<(), Error> {
        Ok(())
    }
    fn effect(&self, _: &str, _: &Value) -> Option<Effect> {
        None
    }
}

/// One request as sent: wire bytes (by `encode` for `provider`) and the tools array's share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sent {
    pub bytes: usize,
    pub tools_bytes: usize,
}

/// A `Model` that records what each request costs on the wire, for apps and benchmarks. Usage
/// (tokens) is in the log: `Entry::Assistant::usage`.
pub struct Measured<M> {
    pub inner: M,
    pub provider: Provider,
    pub sent: std::cell::RefCell<Vec<Sent>>,
}

impl<M> Measured<M> {
    pub fn new(inner: M, provider: Provider) -> Self {
        Self {
            inner,
            provider,
            sent: Default::default(),
        }
    }
}

impl<M: Model> Model for Measured<M> {
    async fn send(
        &self,
        req: &Request,
        settings: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<Receiver<Item>, Error> {
        let body = encode(req, settings, &self.provider, resolve);
        let v: Value = serde_json::from_slice(&body).unwrap_or_default();
        let tools_bytes = v.get("tools").map_or(0, |t| t.to_string().len());
        self.sent.borrow_mut().push(Sent {
            bytes: body.len(),
            tools_bytes,
        });
        self.inner.send(req, settings, resolve).await
    }

    fn search_schemas(&self) -> bool {
        self.provider.format != Format::Anthropic
    }
}

#[cfg(test)]
#[cfg(feature = "native")]
mod tests {
    use super::*;
    use log10_kernel::catalog::{Exposure, index};
    use log10_kernel::policy::Class;
    use serde_json::json;

    /// What an app tool looks like: its own state, its own validation.
    struct AddTask {
        spec: Tool,
        added: std::cell::RefCell<Vec<String>>,
    }

    impl HostTool for AddTask {
        fn spec(&self) -> &Tool {
            &self.spec
        }
        fn validate(&self, args: &Value) -> Result<(), String> {
            catalog::validate(&self.spec.schema, args)?;
            let ok = args
                .as_object()
                .is_some_and(|o| o.keys().all(|k| k == "title"));
            ok.then_some(()).ok_or_else(|| "unknown field".into())
        }
        fn call<'a>(&'a self, args: Value) -> LocalBoxFuture<'a, Result<Output, Error>> {
            Box::pin(async move {
                let t = args["title"].as_str().unwrap_or_default().to_owned();
                self.added.borrow_mut().push(t.clone());
                Ok(text(format!("added {t}")))
            })
        }
    }

    fn app_tool(name: &str, exposure: Exposure) -> Rc<AddTask> {
        Rc::new(AddTask {
            spec: Tool {
                name: name.into(),
                group: "tasks".into(),
                description: format!("{name} in the todo list."),
                schema: json!({"type": "object", "properties": {"title": {"type": "string"}},
                    "required": ["title"]}),
                exposure,
                class: Class::Reversible,
            },
            added: Default::default(),
        })
    }

    #[tokio::test(flavor = "current_thread")]
    async fn app_tools_feed_the_catalog_and_validate_before_running() {
        let mut r = Registry::default();
        r.group("tasks", "The user's tasks and projects");
        let add = app_tool("add_task", Exposure::Direct);
        r.add(add.clone()).unwrap();
        assert!(r.add(app_tool("add_task", Exposure::Direct)).is_err());
        // Built-in names would appear twice in the tools array.
        for n in ["bash", "read", "tool_search", "tool_call"] {
            assert!(r.add(app_tool(n, Exposure::Direct)).is_err(), "{n}");
        }
        for i in 0..200 {
            r.add(app_tool(&format!("task_op_{i}"), Exposure::Deferred))
                .unwrap();
        }
        let c = r.catalog(&catalog::Settings::default());
        assert_eq!(c.names(Exposure::Direct).len(), 1);
        assert_eq!(c.names(Exposure::Deferred).len(), 200);
        assert!(index(&c, 1_500).len() <= 1_500);
        let bad = r
            .call("add_task", json!({"title": "a", "x": 1}))
            .await
            .unwrap();
        assert_eq!(bad.model, "error: invalid arguments: unknown field");
        let ok = r.call("add_task", json!({"title": "milk"})).await.unwrap();
        assert_eq!(ok.model, "added milk");
        assert_eq!(*add.added.borrow(), ["milk"]);
        let none = r.call("nope", json!({})).await.unwrap();
        assert!(none.model.starts_with("error: unknown tool"));
    }
}
