//! `front` (design §3.6): `/model`, `/mode`, `/resume`, `/branch`, `/compact` and `/goal`. They are tools
//! only a person can call: the Host runs a bare `/name` utterance as the Operator, through the
//! gate, and hands the tool what it may ask of the Host. A model calling one is refused by the
//! Host before it gets here, and `run` refuses too.
//!
//! They declare no touches: they are floor commands of the protocol (a mode change, a fork),
//! not effects on the workspace, so even `/mode` out of read-only is not blocked by the mode.

use futures_util::future::LocalBoxFuture;
use log10_host::tool::{Control, Cx, Extension, Output, Tool};
use log10_kernel::grant::Grant;
use log10_kernel::seal::Operator;
use log10_proto::{Callers, Exposure, Json, Mode, ToolSpec, Touch};
use serde_json::{Value, json};
use std::rc::Rc;

#[derive(Clone, Copy)]
enum Kind {
    Model,
    Mode,
    Approver,
    Effort,
    Provider,
    Resume,
    Branch,
    Compact,
    Goal,
}

struct FrontTool {
    spec: ToolSpec,
    kind: Kind,
}

pub struct Front;

pub fn extension() -> Rc<dyn Extension> {
    Rc::new(Front)
}

fn tool(name: &str, summary: &str, arg: Option<(&str, &str)>, kind: Kind) -> Rc<dyn Tool> {
    let props = arg.map_or_else(|| json!({}), |(k, ty)| json!({ k: { "type": ty } }));
    Rc::new(FrontTool {
        spec: ToolSpec {
            name: name.to_owned(),
            summary: summary.to_owned(),
            schema: Json(json!({"type": "object", "properties": props}).to_string()),
            callers: Callers::Operator,
            retryable: false,
            paths: Vec::new(),
        },
        kind,
    })
}

impl Extension for Front {
    fn id(&self) -> &str {
        "front"
    }

    /// Its own unit, and the screen parts (extensions.md §6.7): statistics, changes and the
    /// file view. They bring nothing to the Host; turned off, the screens hide them.
    fn units(&self) -> Vec<log10_host::ext::Manifest> {
        let mut v = vec![log10_host::ext::Manifest::builtin("front")];
        for (id, name) in [
            ("stats", "統計"),
            ("diff", "変更"),
            ("files-view", "ファイルビュー"),
        ] {
            let mut m = log10_host::ext::Manifest::builtin(id);
            m.name = name.into();
            m.front = true;
            v.push(m);
        }
        v
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        vec![
            tool(
                "model",
                "Switch this session's model: /model <id>",
                Some(("model", "string")),
                Kind::Model,
            ),
            tool(
                "mode",
                "Set the mode: /mode read_only|normal|full",
                Some(("mode", "string")),
                Kind::Mode,
            ),
            tool(
                "approver",
                "Set the approver: /approver human|reviewer",
                Some(("approver", "string")),
                Kind::Approver,
            ),
            tool(
                "effort",
                "Set reasoning effort: /effort low|medium|high|off|default",
                Some(("effort", "string")),
                Kind::Effort,
            ),
            tool(
                "provider",
                "Switch provider connection: /provider <name|default>",
                Some(("provider", "string")),
                Kind::Provider,
            ),
            tool(
                "resume",
                "List sessions, or name one to resume: /resume [id]",
                Some(("session", "string")),
                Kind::Resume,
            ),
            tool(
                "branch",
                "Fork this session here (or at entry N): /branch [N]",
                Some(("at", "integer")),
                Kind::Branch,
            ),
            tool(
                "compact",
                "Fold the log into a summary now",
                None,
                Kind::Compact,
            ),
            tool(
                "goal",
                "Set the session's goal, shown to the model every turn: /goal <text> | clear",
                Some(("goal", "string")),
                Kind::Goal,
            ),
        ]
    }
}

fn text<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn mode_of(s: &str) -> Option<Mode> {
    match s.to_ascii_lowercase().replace('-', "_").as_str() {
        "read_only" | "readonly" | "read" | "ro" => Some(Mode::ReadOnly),
        "normal" => Some(Mode::Normal),
        "full" | "all" => Some(Mode::Full),
        _ => None,
    }
}

impl FrontTool {
    async fn act(&self, args: &Value, cx: &Cx<'_>, op: &Operator, c: &dyn Control) -> Output {
        let fail = |e: log10_host::Error| Output::error(format!("error: {e}"));
        let usage = |u: &str| Output::error(format!("error: usage: {u}"));
        match self.kind {
            Kind::Model => match text(args, "model") {
                None => usage("/model <id>"),
                Some(m) => match c.set_model(op, cx.session, m).await {
                    Ok(()) => Output::ok(format!("model: {m}")),
                    Err(e) => fail(e),
                },
            },
            Kind::Mode => match text(args, "mode").and_then(mode_of) {
                None => usage("/mode read_only|normal|full"),
                Some(m) => match c.set_mode(op, cx.session, m).await {
                    Ok(()) => Output::ok(format!("mode: {m:?}")),
                    Err(e) => fail(e),
                },
            },
            Kind::Approver => {
                match text(args, "approver").and_then(|s| match s.to_ascii_lowercase().as_str() {
                    "human" => Some(log10_proto::Approver::Human),
                    "reviewer" | "auto" => Some(log10_proto::Approver::Reviewer),
                    _ => None,
                }) {
                    None => usage("/approver human|reviewer"),
                    Some(a) => match c.set_approver(op, cx.session, a).await {
                        Ok(()) => Output::ok(format!("approver: {a:?}")),
                        Err(e) => fail(e),
                    },
                }
            }
            Kind::Effort => match text(args, "effort") {
                None => usage("/effort low|medium|high|off|default"),
                Some(e) => {
                    let next = (!matches!(e, "default" | "reset")).then_some(e);
                    match c.set_effort(op, cx.session, next).await {
                        Ok(()) => Output::ok(format!("effort: {}", next.unwrap_or("default"))),
                        Err(e) => fail(e),
                    }
                }
            },
            Kind::Provider => match text(args, "provider") {
                None => usage("/provider <name|default>"),
                Some(p) => {
                    let next = (!matches!(p, "default" | "reset")).then_some(p);
                    match c.set_provider(op, cx.session, next).await {
                        Ok(()) => Output::ok(format!("provider: {}", next.unwrap_or("default"))),
                        Err(e) => fail(e),
                    }
                }
            },
            Kind::Branch => {
                let at = args.get("at").and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                });
                let at = at.and_then(|n| usize::try_from(n).ok());
                match c.branch(cx.session, at).await {
                    Ok(id) => Output::ok(format!(
                        "branched: {} (resume it with /resume {})",
                        id.0, id.0
                    )),
                    Err(e) => fail(e),
                }
            }
            Kind::Goal => match text(args, "goal") {
                None => match c.goal(cx.session).await {
                    Ok(Some(g)) => Output::ok(format!("goal: {g}")),
                    Ok(None) => Output::ok("no goal is set (set one: /goal <text>)"),
                    Err(e) => fail(e),
                },
                Some(g) => {
                    let next = (!matches!(g, "clear" | "off" | "none" | "reset")).then_some(g);
                    match c.set_goal(op, cx.session, next).await {
                        Ok(()) => {
                            Output::ok(next.map_or("goal cleared".into(), |g| format!("goal: {g}")))
                        }
                        Err(e) => fail(e),
                    }
                }
            },
            Kind::Compact => match c.compact(cx.session).await {
                Ok(true) => Output::ok("compacted"),
                Ok(false) => Output::ok("nothing was compacted"),
                Err(e) => fail(e),
            },
            Kind::Resume => match c.sessions().await {
                Err(e) => fail(e),
                Ok(list) => match text(args, "session") {
                    Some(id) if list.iter().any(|(s, ..)| s == id) => {
                        Output::ok(format!("resume: {id}"))
                    }
                    Some(id) => Output::error(format!("error: no session `{id}`")),
                    None => Output::ok(
                        list.iter()
                            .take(20)
                            .map(|(s, title, state)| format!("{s}  {state}  {title}"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    ),
                },
            },
        }
    }
}

impl Tool for FrontTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// A person's command (/compact calls the model, which has its own idle limits).
    fn deadline(&self) -> Option<std::time::Duration> {
        None
    }

    fn touches(&self, _: &Value) -> Vec<Touch> {
        Vec::new()
    }

    fn run<'a>(&'a self, _: Value, _: Vec<Grant>, _: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async { Output::error("error: only a person may run this: type it as /name") })
    }

    fn run_as_operator<'a>(
        &'a self,
        args: Value,
        _: Vec<Grant>,
        cx: Cx<'a>,
        op: &'a Operator,
        control: &'a dyn Control,
    ) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move { self.act(&args, &cx, op, control).await })
    }

    /// Never in the model's tool list; the `/` list shows it through the tools topic.
    fn exposure(&self) -> Exposure {
        Exposure::Hidden
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::FakeCell;
    use log10_host::Error;
    use log10_host::tool::SessionRow;
    use log10_kernel::seal::Seal;
    use log10_proto::{OperatorId, RoleName, SessionId};
    use std::cell::RefCell;

    #[derive(Default)]
    struct Log(RefCell<Vec<String>>);

    impl Control for Log {
        fn set_mode(
            &self,
            _: &Operator,
            id: &SessionId,
            mode: Mode,
        ) -> LocalBoxFuture<'_, Result<(), Error>> {
            self.0.borrow_mut().push(format!("mode {} {mode:?}", id.0));
            Box::pin(async { Ok(()) })
        }
        fn set_model(
            &self,
            _: &Operator,
            id: &SessionId,
            m: &str,
        ) -> LocalBoxFuture<'_, Result<(), Error>> {
            self.0.borrow_mut().push(format!("model {} {m}", id.0));
            Box::pin(async { Ok(()) })
        }
        fn branch(
            &self,
            id: &SessionId,
            at: Option<usize>,
        ) -> LocalBoxFuture<'_, Result<SessionId, Error>> {
            self.0.borrow_mut().push(format!("branch {} {at:?}", id.0));
            Box::pin(async { Ok(SessionId("s-b1".into())) })
        }
        fn set_goal(
            &self,
            _: &Operator,
            id: &SessionId,
            g: Option<&str>,
        ) -> LocalBoxFuture<'_, Result<(), Error>> {
            self.0.borrow_mut().push(format!("goal {} {g:?}", id.0));
            Box::pin(async { Ok(()) })
        }
        fn compact(&self, _: &SessionId) -> LocalBoxFuture<'_, Result<bool, Error>> {
            self.0.borrow_mut().push("compact".into());
            Box::pin(async { Ok(true) })
        }
        fn sessions(&self) -> LocalBoxFuture<'_, Result<Vec<SessionRow>, Error>> {
            Box::pin(async { Ok(vec![("a".into(), "first".into(), "Done".into())]) })
        }
    }

    async fn call(name: &str, args: Value, log: &Log) -> Output {
        let ext = extension();
        let t = ext
            .tools()
            .into_iter()
            .find(|t| t.spec().name == name)
            .unwrap();
        let op = Seal::test().operator(OperatorId("o".into()), RoleName("r".into()));
        let id = SessionId("s".into());
        let cell = FakeCell::default();
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let cx = Cx {
            session: &id,
            cell: &cell,
            cancel,
            rules: &Default::default(),
            mandate: &[],
            labels: log10_proto::Labels::default(),
            role: "",
        };
        t.run_as_operator(args, vec![], cx, &op, log).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn each_command_asks_the_host_and_a_model_call_is_refused() {
        let log = Log::default();
        assert_eq!(
            call("mode", json!({"mode": "read-only"}), &log).await.model,
            "mode: ReadOnly"
        );
        assert!(
            call("mode", json!({"mode": "bogus"}), &log)
                .await
                .model
                .starts_with("error: usage")
        );
        call("model", json!({"model": "m2"}), &log).await;
        call("branch", json!({"at": "4"}), &log).await;
        call("compact", json!({}), &log).await;
        assert_eq!(
            *log.0.borrow(),
            [
                "mode s ReadOnly",
                "model s m2",
                "branch s Some(4)",
                "compact"
            ]
        );
        let l = call("resume", json!({}), &log).await.model;
        assert!(l.starts_with("a  Done"), "{l}");
        assert!(
            call("resume", json!({"session": "zz"}), &log)
                .await
                .model
                .starts_with("error")
        );
        // The same tool run as a model's call does nothing.
        let ext = extension();
        let t = ext
            .tools()
            .into_iter()
            .find(|t| t.spec().name == "mode")
            .unwrap();
        assert_eq!(t.spec().callers, Callers::Operator);
        assert_eq!(t.exposure(), Exposure::Hidden);
        assert!(t.touches(&json!({})).is_empty());
        let id = SessionId("s".into());
        let cell = FakeCell::default();
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let o = t
            .run(
                json!({"mode": "full"}),
                vec![],
                Cx {
                    session: &id,
                    cell: &cell,
                    cancel,
                    rules: &Default::default(),
                    mandate: &[],
                    labels: log10_proto::Labels::default(),
                    role: "",
                },
            )
            .await;
        assert!(o.model.starts_with("error: only a person"));
        assert_eq!(log.0.borrow().len(), 4, "no new request reached the host");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn goal_sets_clears_and_shows() {
        let log = Log::default();
        let set = call("goal", json!({"goal": " ship v2 "}), &log).await;
        assert_eq!(set.model, "goal: ship v2");
        assert_eq!(
            call("goal", json!({"goal": "clear"}), &log).await.model,
            "goal cleared"
        );
        assert!(
            call("goal", json!({}), &log)
                .await
                .model
                .starts_with("no goal")
        );
        assert_eq!(*log.0.borrow(), ["goal s Some(\"ship v2\")", "goal s None"]);
    }
}
