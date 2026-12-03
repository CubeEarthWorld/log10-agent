//! What a person does with `/name` (design §3.6): a bare `/name` utterance runs that tool as the
//! Operator, through the same gate; a `/name` inside a sentence loads the tool for the model. Also
//! what the `front` tools may ask of the Host ([`Control`]).

use super::{Host, Live, widen};
use crate::error::Error;
use crate::shape::shape;
use crate::store::Store;
use crate::tool::{Control, Cx, SessionRow, Tool};
use futures_util::future::LocalBoxFuture;
use log10_kernel::seal::Operator;
use log10_proto::{
    Admin, Callers, Domain, EXTERNAL, Entry, Json, Labels, Mode, Part, Seq, SessionId, Speaker,
};
use serde_json::{Map, Value, json};
use std::rc::Rc;

/// `/name` or `/name rest`, when the whole utterance is that.
fn bare(entry: &Entry) -> Option<(&str, &str)> {
    let Entry::Said { parts, .. } = entry else {
        return None;
    };
    let [Part::Text(t)] = parts.as_slice() else {
        return None;
    };
    let t = t.trim().strip_prefix('/')?;
    let (name, rest) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    ok.then_some((name, rest.trim()))
}

/// `/name` words inside a sentence.
fn inline(text: &str) -> Vec<&str> {
    text.split_whitespace()
        .filter_map(|w| w.strip_prefix('/'))
        .map(|w| w.trim_end_matches(|c: char| ",.;:!?)".contains(c)))
        .filter(|w| {
            !w.is_empty()
                && w.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        })
        .collect()
}

/// The arguments a person's text stands for: a JSON object as it is, otherwise the text itself
/// as the one string argument of a tool that takes exactly one.
fn arguments(tool: &dyn Tool, rest: &str) -> Result<Value, String> {
    if rest.starts_with('{') {
        return serde_json::from_str(rest).map_err(|e| format!("the arguments are not JSON: {e}"));
    }
    let schema: Value = serde_json::from_str(&tool.spec().schema.0).unwrap_or(Value::Null);
    let props = schema.get("properties").and_then(Value::as_object);
    match (rest.is_empty(), props.map(Map::len)) {
        (true, _) => Ok(json!({})),
        (false, Some(1)) => {
            let key = props
                .and_then(|p| p.keys().next())
                .cloned()
                .unwrap_or_default();
            Ok(json!({ key: rest }))
        }
        _ => Err(format!(
            "usage: /{} {}",
            tool.spec().name,
            tool.spec().summary
        )),
    }
}

impl<S: Store, M: crate::model::Model> Host<S, M> {
    async fn say_front(&self, live: &Live, text: String) -> Result<(), Error> {
        let said = Entry::Said {
            speaker: Speaker::System {
                from: "front".into(),
            },
            parts: vec![Part::Text(text)],
            labels: log10_proto::Labels::default(),
        };
        self.push(live, said).await
    }

    /// Runs a bare `/name` as the Operator; `None` when the utterance is no such command (it is
    /// then an ordinary message). The command and its result are logged as Said. `Some(true)`:
    /// the tool [`prompts`](Tool::prompts) and the model's turn goes on from its result, with the
    /// rest of the person's line in the log as their words.
    pub(super) async fn try_slash(
        &self,
        live: &Live,
        op: &Operator,
        entry: &Entry,
    ) -> Result<Option<bool>, Error> {
        let Some((name, rest)) = bare(entry) else {
            return Ok(None);
        };
        // Not in the session's recorded list: an ordinary message.
        if live.catalog.get(name).is_none() {
            return Ok(None);
        }
        let tool = match self.check(live, name) {
            Ok(t) if t.spec().callers == Callers::Model => return Ok(None),
            Ok(t) => t,
            Err(why) => {
                self.push(live, entry.clone()).await?;
                self.say_front(live, format!("error: {why}")).await?;
                return Ok(Some(false));
            }
        };
        self.push(live, entry.clone()).await?;
        let prompts = tool.prompts();
        let args = if prompts {
            Ok(json!({}))
        } else {
            arguments(tool.as_ref(), rest)
        };
        let out = match args {
            Err(e) => crate::tool::Output::error(format!("error: {e}")),
            Ok(args) => self.run_as(live, op, &tool, name, args).await,
        };
        let go_on = prompts && out.status == log10_proto::Outcome::Ok;
        let outside = out.labels.clone();
        let said = Entry::Said {
            speaker: Speaker::System {
                from: "front".into(),
            },
            parts: vec![Part::Text(out.model)],
            labels: outside,
        };
        self.push(live, said).await?;
        Ok(Some(go_on))
    }

    /// A person runs `name` themselves (the `Run` command, `!command`): through the gate as the
    /// Operator, while the session is not running; the call and its result are logged as Said.
    pub async fn operator_call(
        &self,
        op: &Operator,
        id: &SessionId,
        name: &str,
        args: Value,
    ) -> Result<log10_proto::TurnEnd, Error> {
        let live = self.get(id)?;
        if live.busy.replace(true) {
            return Err(Error::Refused(format!("session {} is running", id.0)));
        }
        let _busy = super::Busy(&live.busy);
        live.cancel.send_replace(false);
        self.check_git(id).await?;
        if live.catalog.get(name).is_none() {
            return Err(Error::Refused(format!(
                "no tool `{name}` a person can run here"
            )));
        }
        let tool = self.check(&live, name).map_err(Error::Refused)?;
        if tool.spec().callers == Callers::Model {
            return Err(Error::Refused(format!(
                "no tool `{name}` a person can run here"
            )));
        }
        self.clear_notices(id);
        let said = super::Input::Operator(op, vec![Part::Text(format!("/{name} {args}"))]).entry();
        self.push(&live, said).await?;
        let out = self.run_as(&live, op, &tool, name, args).await;
        let said = Entry::Said {
            speaker: Speaker::System {
                from: "front".into(),
            },
            parts: vec![Part::Text(out.model)],
            labels: out.labels,
        };
        self.push(&live, said).await?;
        self.check_git(id).await?;
        Ok(if *live.cancel.borrow() {
            log10_proto::TurnEnd::Cancelled
        } else {
            log10_proto::TurnEnd::Done
        })
    }

    async fn run_as(
        &self,
        live: &Live,
        op: &Operator,
        tool: &Rc<dyn Tool>,
        name: &str,
        args: Value,
    ) -> crate::tool::Output {
        let touches: Vec<_> = tool.touches(&args).into_iter().map(widen).collect();
        let mut grants = Vec::with_capacity(touches.len());
        let args_json = Json(args.to_string());
        let labels = live.labels();
        for t in &touches {
            match self
                .authorize_by(
                    live,
                    &tool.spec().paths,
                    name,
                    t,
                    &args,
                    Some(op),
                    &args_json,
                    &labels,
                )
                .await
            {
                Ok((g, _)) => grants.push(g),
                Err(why) => return super::denied(why),
            }
        }
        let (gate, mandate) = match self.gate_of(live) {
            Ok(g) => g,
            Err(why) => return super::denied(why),
        };
        let role = live.role_name();
        let cx = Cx {
            session: &live.id,
            cell: live.cell.as_ref(),
            cancel: live.cancel.subscribe(),
            rules: &gate,
            mandate: &mandate,
            labels: live.labels(),
            role: &role,
        };
        let ctl = Ctl(self);
        let mut out = super::run_tool(
            live.cancelled(),
            tool.deadline(),
            tool.run_as_operator(args, grants, cx, op, &ctl),
        )
        .await;
        // A person's call has no Result to carry the egress digests; the label still holds.
        let in_flight = std::mem::take(&mut *live.in_flight.borrow_mut());
        out.labels = out.labels.join(&in_flight);
        if live.relayed.borrow_mut().take().is_some()
            || touches.iter().any(|t| t.target.domain() == Domain::Outside)
        {
            out.labels = out.labels.join(&Labels::of(&[EXTERNAL]));
        }
        let spill = format!("slash-{}", live.entries.borrow().len());
        shape(out, &spill, live.cell.as_ref()).await
    }

    /// `/name` words in a person's sentence load those deferred tools for the model (logged as
    /// `Admin::Loaded`, which survives a resume).
    pub(super) async fn load_inline(&self, live: &Live, entry: &Entry) -> Result<(), Error> {
        let Entry::Said { parts, .. } = entry else {
            return Ok(());
        };
        let cat = &live.catalog;
        let loaded = crate::catalog::loaded(&live.entries.borrow());
        let mut tools: Vec<String> = Vec::new();
        for p in parts {
            let Part::Text(t) = p else { continue };
            for w in inline(t) {
                let deferred = cat
                    .tools()
                    .iter()
                    .any(|x| x.name == w && x.exposure == log10_proto::Exposure::Deferred);
                if deferred && !loaded.contains(w) && !tools.iter().any(|x| x == w) {
                    tools.push(w.to_owned());
                }
            }
        }
        if !tools.is_empty() {
            self.push(live, Entry::Admin(Box::new(Admin::Loaded { tools })))
                .await?;
        }
        Ok(())
    }
}

/// [`Control`] over one Host.
pub(crate) struct Ctl<'a, S: Store, M: crate::model::Model>(pub(crate) &'a Host<S, M>);

impl<S: Store, M: crate::model::Model> Control for Ctl<'_, S, M> {
    fn set_mode(
        &self,
        op: &Operator,
        id: &SessionId,
        mode: Mode,
    ) -> LocalBoxFuture<'_, Result<(), Error>> {
        let (op, id) = (op.clone(), id.clone());
        Box::pin(async move {
            let approver = self.0.get(&id)?.config()?.approver;
            self.0.set(&op, &id, mode, approver).await
        })
    }

    fn set_model(
        &self,
        _op: &Operator,
        id: &SessionId,
        model: &str,
    ) -> LocalBoxFuture<'_, Result<(), Error>> {
        let (id, model) = (id.clone(), model.to_owned());
        Box::pin(async move { self.0.switch_model(&id, &model).await })
    }

    fn set_effort(
        &self,
        _op: &Operator,
        id: &SessionId,
        effort: Option<&str>,
    ) -> LocalBoxFuture<'_, Result<(), Error>> {
        let (id, effort) = (id.clone(), effort.map(str::to_owned));
        Box::pin(async move {
            let live = self.0.get(&id)?;
            let before = live.config()?;
            let cfg = crate::session::Config {
                effort,
                ..before.clone()
            };
            self.0.record(&live, Some(before), cfg).await
        })
    }

    fn set_provider(
        &self,
        _op: &Operator,
        id: &SessionId,
        provider: Option<&str>,
    ) -> LocalBoxFuture<'_, Result<(), Error>> {
        let (id, provider) = (id.clone(), provider.map(str::to_owned));
        Box::pin(async move {
            let live = self.0.get(&id)?;
            let before = live.config()?;
            let cfg = crate::session::Config {
                provider,
                ..before.clone()
            };
            self.0.record(&live, Some(before), cfg).await
        })
    }

    fn set_approver(
        &self,
        op: &Operator,
        id: &SessionId,
        approver: log10_proto::Approver,
    ) -> LocalBoxFuture<'_, Result<(), Error>> {
        let (op, id) = (op.clone(), id.clone());
        Box::pin(async move {
            let mode = self.0.get(&id)?.config()?.mode;
            self.0.set(&op, &id, mode, approver).await
        })
    }

    fn goal(&self, id: &SessionId) -> LocalBoxFuture<'_, Result<Option<String>, Error>> {
        let id = id.clone();
        Box::pin(async move {
            let live = self.0.get(&id)?;
            Ok(crate::session::goal(&live.entries.borrow()))
        })
    }

    fn set_goal(
        &self,
        _op: &Operator,
        id: &SessionId,
        goal: Option<&str>,
    ) -> LocalBoxFuture<'_, Result<(), Error>> {
        let (id, text) = (id.clone(), goal.map(str::to_owned));
        Box::pin(async move {
            let live = self.0.get(&id)?;
            if crate::session::goal(&live.entries.borrow()) == text {
                return Ok(());
            }
            self.0
                .push(&live, Entry::Admin(Box::new(Admin::Goal { text })))
                .await
        })
    }

    fn branch(
        &self,
        id: &SessionId,
        at: Option<usize>,
    ) -> LocalBoxFuture<'_, Result<SessionId, Error>> {
        let id = id.clone();
        Box::pin(async move {
            let store = &self.0.store;
            let entries = store.read(&id, Seq(0)).await?;
            let at = at.unwrap_or(entries.len()).min(entries.len());
            let mut n = 1;
            let new = loop {
                let cand = SessionId(format!("{}-b{n}", id.0));
                if store.header(&cand).await?.is_none() {
                    break cand;
                }
                n += 1;
            };
            // The copy keeps what the model saw (and so its labels); a session answer is the
            // Operator's for the session it was given in, so it stays behind.
            let copy = entries
                .iter()
                .take(at)
                .filter(|e| !matches!(e.admin(), Some(Admin::Answer { .. })));
            for e in copy {
                store.append(&new, e).await?;
            }
            let mark = Entry::Admin(Box::new(Admin::Fork {
                parent: id,
                at: Seq(at as u64),
            }));
            store.append(&new, &mark).await?;
            Ok(new)
        })
    }

    fn compact(&self, id: &SessionId) -> LocalBoxFuture<'_, Result<bool, Error>> {
        let id = id.clone();
        Box::pin(async move {
            let live = self.0.get(&id)?;
            let before = live.entries.borrow().len();
            self.0.compact(&live, false).await?;
            Ok(live.entries.borrow().len() > before)
        })
    }

    fn sessions(&self) -> LocalBoxFuture<'_, Result<Vec<SessionRow>, Error>> {
        Box::pin(async move {
            let list = self.0.store.list().await?;
            Ok(list
                .into_iter()
                .map(|h| (h.session.0, h.title, format!("{:?}", h.state)))
                .collect())
        })
    }
}
