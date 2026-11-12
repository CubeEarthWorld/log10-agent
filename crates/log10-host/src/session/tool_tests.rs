//! End to end: many host tools behind the bridge, driven by a scripted model (design 3.4).

use super::*;
use crate::model::{Format, Provider, encode};
use crate::store::FsStore;
use crate::testutil::*;
use crate::tools::{NoCell, Registry};
use futures_util::future::LocalBoxFuture;
use log10_kernel::catalog::{Exposure, Settings, Tool};
use tokio::task::LocalSet;

struct AppTool {
    spec: Tool,
    external: bool,
    ends: bool,
    ran: RefCell<u32>,
}

impl HostTool for AppTool {
    fn spec(&self) -> &Tool {
        &self.spec
    }
    fn external(&self) -> bool {
        self.external
    }
    fn ends_turn(&self) -> bool {
        self.ends
    }
    fn call<'a>(&'a self, args: Value) -> LocalBoxFuture<'a, Result<Output, Error>> {
        *self.ran.borrow_mut() += 1;
        let name = self.spec.name.clone();
        Box::pin(async move { Ok(out_text(format!("[ok] {name} {args}"))) })
    }
}

fn tool(name: &str, group: &str, desc: &str, exposure: Exposure, class: Class) -> Rc<AppTool> {
    Rc::new(AppTool {
        spec: Tool {
            name: name.into(),
            group: group.into(),
            description: desc.into(),
            schema: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
            exposure,
            class,
        },
        external: false,
        ends: false,
        ran: RefCell::new(0),
    })
}

/// 300 deferred tools in 6 groups, plus a few direct ones and one the developer hid.
fn registry() -> (Registry, Rc<AppTool>, Rc<AppTool>) {
    let mut r = Registry::default();
    for g in 0..6 {
        r.group(&format!("g{g}"), &format!("Group {g} of the app"));
        for i in 0..50 {
            let desc = if (g, i) == (2, 17) {
                "Frobnicate the widgets of a project.".to_owned()
            } else {
                format!("Operation {i} on the records of group {g}.")
            };
            let t = tool(
                &format!("g{g}_tool{i}"),
                &format!("g{g}"),
                &desc,
                Exposure::Deferred,
                Class::Read,
            );
            r.add(t).unwrap();
        }
    }
    let weather = tool(
        "weather_forecast",
        "g5",
        "Forecast.",
        Exposure::Deferred,
        Class::Read,
    );
    r.add(weather).unwrap();
    r.add(tool(
        "secret_tool",
        "app",
        "Never shown.",
        Exposure::Hidden,
        Class::Read,
    ))
    .unwrap();
    r.add(tool(
        "write_note",
        "app",
        "Write a note.",
        Exposure::Direct,
        Class::Reversible,
    ))
    .unwrap();
    let mut fetch = tool(
        "web_fetch",
        "app",
        "Fetch a page.",
        Exposure::Direct,
        Class::Read,
    );
    Rc::get_mut(&mut fetch).unwrap().external = true;
    r.add(fetch.clone()).unwrap();
    let mut reply = tool(
        "reply_now",
        "app",
        "Answer the user now.",
        Exposure::Direct,
        Class::Read,
    );
    Rc::get_mut(&mut reply).unwrap().ends = true;
    r.add(reply.clone()).unwrap();
    (r, fetch, reply)
}

async fn bodies(store: &FsStore, entries: &[Entry]) -> HashMap<Blob, String> {
    let mut out = HashMap::new();
    for e in entries {
        if let Entry::Result { body, .. } = e {
            let v = store.get_blob(body).await.unwrap();
            out.insert(*body, String::from_utf8(v).unwrap());
        }
    }
    out
}

fn results(entries: &[Entry], blobs: &dyn Fn(&Blob) -> String) -> HashMap<String, String> {
    entries
        .iter()
        .filter_map(|e| match e {
            Entry::Result { call, body, .. } => Some((call.clone(), blobs(body))),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn many_tools_search_load_call_and_stay_byte_identical() {
    LocalSet::new()
        .run_until(async {
            let dir = tmp("w16-e2e");
            let store = Rc::new(FsStore::open(dir.join("store")).unwrap());
            let (reg, fetch, reply) = registry();
            let s = |q: Value| q;
            let model = Scripted::new(vec![
                calls(
                    vec![
                        call(
                            "s1",
                            catalog::SEARCH,
                            s(json!({"query": "frobnicate widgets"})),
                        ),
                        call("s2", catalog::SEARCH, s(json!({"group": "g4", "page": 1}))),
                        call("s3", catalog::SEARCH, s(json!({"query": "g1_tool5"}))),
                        call("s4", catalog::SEARCH, s(json!({"query": "wether_forcast"}))),
                        call("s5", catalog::SEARCH, s(json!({"query": "g3"}))),
                    ],
                    1,
                ),
                calls(
                    vec![
                        call("c1", "g2_tool17", json!({"id": "a"})),
                        call(
                            "c2",
                            catalog::CALL,
                            json!({"name": "g1_tool5", "arguments": {"id": "b"}}),
                        ),
                        call("c3", "weather_forecast", json!({})),
                        call("c4", "g3_tool9", json!({})),
                        call("c5", "secret_tool", json!({})),
                        call("c6", "write_note", json!({"id": "n"})),
                        call("c7", "web_fetch", json!({"id": "u"})),
                        call("c8", "g2_tool17", json!({"id": 5})),
                        call("c9", "bash", json!({"command": "ls"})),
                        call(
                            "c10",
                            catalog::CALL,
                            json!({"name": "g4_tool3", "arguments": {"id": 5}}),
                        ),
                        call("c11", "g0_tool1", json!({"id": 7})),
                    ],
                    1,
                ),
                calls(vec![call("r1", "reply_now", json!({}))], 1),
                text("must not be asked", 1),
            ]);
            let ports = Ports {
                sleep: crate::model::tokio_sleep(),
                store: store.clone(),
                model: model.clone(),
                cell: Rc::new(NoCell),
            };
            let tools = Rc::new(Toolbox {
                registry: reg.clone(),
                ..Toolbox::default()
            });
            let builder = Builder::app("app", "sys", Settings::default());
            let env = || "<env>x</env>".to_owned();
            let mut sess = Session::open_with(
                SessionId("e2e".into()),
                ports,
                tools,
                builder.clone(),
                params(0),
                "/w".into(),
                env,
                None,
            )
            .await
            .unwrap();
            let end = sess.run(Some("go".into()), &Cancel::new()).await.unwrap();
            assert_eq!(end, TurnEnd::Done);
            // ends_turn: three requests, the fourth round was never asked for.
            let reqs = model.requests.borrow().clone();
            assert_eq!(reqs.len(), 3);
            assert_eq!(*reply.ran.borrow(), 1);

            let es = sess.entries().to_vec();
            let all = bodies(&store, &es).await;
            let body = |b: &Blob| all.get(b).cloned().unwrap_or_default();
            let r = results(&es, &body);
            // Index: 300 deferred tools in 6 groups, at most the budget, in the first message.
            let Entry::User { text } = &es[0] else {
                panic!()
            };
            assert!(
                text.contains(catalog::INDEX_HEAD) && text.contains("g4 (50)"),
                "{text}"
            );
            assert!(text.len() <= 20 + catalog::INDEX_BUDGET);
            // Words, exact name, typo: each loads; a group page lists without loading.
            assert_eq!(catalog::referenced(&r["s1"]), ["g2_tool17"]);
            assert!(r["s2"].contains("\"page\":1") && catalog::referenced(&r["s2"]).is_empty());
            assert_eq!(
                catalog::referenced(&r["s3"]).first().map(String::as_str),
                Some("g1_tool5")
            );
            assert_eq!(catalog::referenced(&r["s4"]), ["weather_forecast"]);
            assert!(r["s4"].contains("nearest name"));
            assert!(r["s5"].contains("\"list\"") && catalog::referenced(&r["s5"]).is_empty());
            // Loaded, then called directly or through the bridge.
            assert!(r["c1"].starts_with("[ok] g2_tool17"), "{}", r["c1"]);
            assert!(r["c2"].starts_with("[ok] g1_tool5"), "{}", r["c2"]);
            assert!(r["c3"].starts_with("[ok] weather_forecast"), "{}", r["c3"]);
            // Never searched: the exact name loads it (no "not loaded" dead end, W18) and the
            // load is in the log once.
            assert!(r["c4"].starts_with("[ok] g3_tool9"), "{}", r["c4"]);
            let loads = |es: &[Entry], n: &str| {
                es.iter()
                    .filter(|e| matches!(e, Entry::Admin(Admin::Loaded { tools }) if tools == &[n]))
                    .count()
            };
            assert_eq!(loads(&es, "g3_tool9"), 1);
            // Unloaded with bad arguments, through the bridge or by name: the schema comes back
            // and nothing is loaded.
            for c in ["c10", "c11"] {
                assert!(
                    r[c].contains("arguments.id: expected string") && r[c].contains("schema: {"),
                    "{}",
                    r[c]
                );
            }
            assert_eq!(loads(&es, "g4_tool3") + loads(&es, "g0_tool1"), 0);
            // Developer-hidden; needs approval without a gate; bad args; cell tool the Builder
            // does not show.
            assert_eq!(r["c5"], "error: unknown tool `secret_tool`");
            assert_eq!(r["c6"], "error: `write_note` was not allowed");
            assert!(r["c8"].contains("invalid arguments"), "{}", r["c8"]);
            assert_eq!(r["c9"], "error: unknown tool `bash`");
            // External result: the taint is in the log before its Result.
            let taint_at = es
                .iter()
                .position(|e| matches!(e, Entry::Admin(Admin::Taint(t)) if t.external));
            let result_at = es
                .iter()
                .position(|e| matches!(e, Entry::Result { call, .. } if call == "c7"));
            assert!(taint_at.unwrap() < result_at.unwrap());
            assert_eq!(*fetch.ran.borrow(), 1);

            // The tools array is the same bytes on every request, in every format.
            let mut blobs: HashMap<Blob, Vec<u8>> = HashMap::new();
            for e in &es {
                if let Entry::Result { body: b, .. } = e {
                    blobs.insert(*b, body(b).into_bytes());
                }
            }
            let resolve = |b: &Blob| blobs.get(b).cloned();
            for f in [Format::Anthropic, Format::Chat, Format::Responses] {
                let p = Provider::new(f, "https://example.invalid", "k", "m");
                let tools: Vec<String> = reqs
                    .iter()
                    .map(|q| {
                        let w = encode(q, &params(0).settings, &p, &resolve);
                        let v: Value = serde_json::from_slice(&w).unwrap();
                        v["tools"].to_string()
                    })
                    .collect();
                assert!(tools.windows(2).all(|w| w[0] == w[1]), "{f:?}");
                let first = encode(&reqs[0], &params(0).settings, &p, &resolve).len();
                eprintln!("{f:?}: first request {first} B, tools {} B", tools[0].len());
            }

            // A compaction (Summary) ends the loading: the same call loads it again after it.
            store
                .append(
                    &SessionId("e2e".into()),
                    &Entry::Summary { text: "s".into() },
                )
                .await
                .unwrap();
            let model2 = Scripted::new(vec![calls(vec![call("d1", "g2_tool17", json!({}))], 1)]);
            let ports = Ports {
                sleep: crate::model::tokio_sleep(),
                store: store.clone(),
                model: model2,
                cell: Rc::new(NoCell),
            };
            let tools = Rc::new(Toolbox {
                registry: reg,
                ..Toolbox::default()
            });
            let mut again = Session::open_with(
                SessionId("e2e".into()),
                ports,
                tools,
                builder,
                params(0),
                "/w".into(),
                String::new,
                None,
            )
            .await
            .unwrap();
            again
                .run(Some("again".into()), &Cancel::new())
                .await
                .unwrap();
            let es2 = again.entries().to_vec();
            let all2 = bodies(&store, &es2).await;
            let r = results(&es2, &|b: &Blob| all2.get(b).cloned().unwrap_or_default());
            assert!(r["d1"].starts_with("[ok] g2_tool17"), "{}", r["d1"]);
            assert!(catalog::loaded(&es2).contains("g2_tool17"));
            // A human `/use` loads it; a developer-hidden tool cannot be loaded.
            again.use_tool("g2_tool17").await.unwrap();
            assert!(again.use_tool("secret_tool").await.is_err());
            assert!(catalog::loaded(again.entries()).contains("g2_tool17"));
        })
        .await;
}

/// Runs one `write_note` call with `gate` deciding; returns what the gate was asked and the
/// result the model got.
async fn gated(name: &str, swap: bool) -> (Vec<log10_kernel::policy::Effect>, String) {
    let dir = tmp(name);
    let store = Rc::new(FsStore::open(dir.join("store")).unwrap());
    let (reg, _, _) = registry();
    let model = Scripted::new(vec![calls(
        vec![call("w", "write_note", json!({"id": "n"}))],
        1,
    )]);
    let asked = Rc::new(RefCell::new(Vec::new()));
    let seen = asked.clone();
    let consent = crate::tools::consent(store.clone(), SessionId("host".into()));
    // `swap`: a gate that hands out a grant for some other effect.
    let gate: crate::tools::Gate = Rc::new(move |e, t| {
        seen.borrow_mut().push(e.clone());
        let other = log10_kernel::policy::Effect::Config { key: "x".into() };
        consent(if swap { other } else { e }, t)
    });
    let tools = Rc::new(Toolbox {
        registry: reg,
        gate: Some(gate),
        ..Toolbox::default()
    });
    let ports = Ports {
        sleep: crate::model::tokio_sleep(),
        store: store.clone(),
        model: model.clone(),
        cell: Rc::new(NoCell),
    };
    let builder = Builder::app("app", "sys", Settings::default());
    let mut s = Session::open_with(
        SessionId("g".into()),
        ports,
        tools,
        builder,
        params(0),
        "/w".into(),
        || "<env/>".to_owned(),
        None,
    )
    .await
    .unwrap();
    s.run(Some("go".into()), &Cancel::new()).await.unwrap();
    let body = s
        .entries()
        .iter()
        .find_map(|e| match e {
            Entry::Result { body, .. } => Some(*body),
            _ => None,
        })
        .unwrap();
    let out = String::from_utf8(store.get_blob(&body).await.unwrap()).unwrap();
    let asked = asked.borrow().clone();
    (asked, out)
}

#[tokio::test(flavor = "current_thread")]
async fn a_gate_decides_what_the_policy_would_ask() {
    LocalSet::new()
        .run_until(async {
            let (asked, out) = gated("w16-gate", false).await;
            // The gate saw the real tool and its class.
            let want = log10_kernel::policy::Effect::Connector {
                name: "write_note".into(),
                class: Class::Reversible,
            };
            assert_eq!(asked, [want]);
            assert!(!out.contains("not allowed"), "{out}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_grant_for_another_effect_runs_nothing() {
    LocalSet::new()
        .run_until(async {
            let (asked, out) = gated("w16-swap", true).await;
            assert_eq!(asked.len(), 1);
            assert_eq!(out, "error: `write_note` was not allowed");
        })
        .await;
}
