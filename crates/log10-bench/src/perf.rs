//! Micro-benchmarks for `log10-proto`, `log10-kernel`, and `log10-host`.

use log10_host::catalog::{Catalog, Exposure, Settings as CatSettings, Tool as CatTool, search};
use log10_host::model::{Format, Provider, Settings as ModelSettings, encode};
use log10_host::store::{FsStore, Store};
use log10_kernel::decide::{Rules, decide};
use log10_kernel::key::Subject;
use log10_kernel::labels::labels as fold_labels;
use log10_kernel::log::{Log, blob};
use log10_kernel::mandate::{Budget, Mandate, View, Workspace};
use log10_kernel::project::{Cfg, project};
use log10_kernel::sched::{Event as SchedEvent, State as SchedState, Task as SchedTask, step};
use log10_proto::{
    Blob, Call, CallId, Class, Cond, Entry, Json, Labels, Mode, Op, OperatorId, Outcome, Part,
    Pattern, Permit, RoleName, Rule, SessionId, Speaker, Target, Tier, Touch, Usage,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hint::black_box;
use std::io::Write;
use std::time::Instant;

pub const HELP: &str = "log10-bench perf\n\nRuns deterministic CPU & memory micro-benchmarks across proto, kernel, and host.\n";

fn rule(i: usize, value: Permit) -> Rule {
    Rule {
        tool: if i.is_multiple_of(3) {
            Pattern::Any
        } else {
            Pattern::Prefix("web".into())
        },
        target: Pattern::Prefix(format!("net:api{}.example.com", i % 17)),
        class: if i.is_multiple_of(2) {
            Class::Read
        } else {
            Class::Change
        },
        args: if i.is_multiple_of(4) {
            vec![Cond {
                field: "/amount".into(),
                op: Op::Le(100),
            }]
        } else {
            Vec::new()
        },
        labels: Labels::default(),
        roles: Vec::new(),
        value,
    }
}

fn bench_decide() -> u128 {
    let mut rules = Rules::default();
    for i in 0..20 {
        rules.operator.push(rule(i, Permit::Allow));
        rules.project.push(rule(i + 20, Permit::Ask));
    }
    for i in 0..10 {
        rules.developer.push(rule(i + 40, Permit::Allow));
    }
    let mandate = Mandate {
        view: View {
            workspace: Workspace::Rw,
            hidden: BTreeSet::new(),
            readonly: BTreeSet::new(),
            labelled: BTreeMap::new(),
        },
        mode: Mode::Normal,
        rules: Vec::new(),
        budget: Budget {
            tokens: 1_000_000,
            deadline_ms: None,
            agents: 100,
            concurrency: 16,
            writers: 4,
            questions: 10,
        },
    };
    let touch = Touch {
        target: Target("net:api5.example.com".into()),
        class: Class::Read,
    };
    let args = Json(r#"{"amount":50,"url":"https://api5.example.com/v1"}"#.into());
    let s = Subject::new("web_fetch", &touch, &args, &[], "/w");
    let ls = Labels::of(&["external"]);
    let t0 = Instant::now();
    for _ in 0..10_000 {
        black_box(decide(black_box(&s), &rules, &ls, &mandate));
    }
    t0.elapsed().as_micros()
}

fn sample_entries(n_turns: usize) -> (Vec<Entry>, HashMap<Blob, Vec<u8>>) {
    let mut entries = Vec::with_capacity(n_turns * 3 + 1);
    let mut blobs = HashMap::new();
    entries.push(Entry::Said {
        speaker: Speaker::Operator {
            id: OperatorId("op".into()),
            role: RoleName("owner".into()),
        },
        parts: vec![Part::Text("<env>cwd=/w</env>".into())],
        labels: Labels::default(),
    });
    let payload = vec![b'x'; 2048];
    let b = blob(&payload);
    blobs.insert(b, payload);
    for i in 0..n_turns {
        let cid = CallId(format!("c{i}"));
        entries.push(Entry::Turn {
            text: format!("step {i}"),
            reasoning: Vec::new(),
            calls: vec![Call {
                id: cid.clone(),
                tool: "read".into(),
                args: Json(r#"{"path":"src/main.rs"}"#.into()),
            }],
            usage: Usage::default(),
            model: "m".into(),
        });
        entries.push(Entry::Result {
            call: cid,
            status: Outcome::Ok,
            body: b,
            display: None,
            labels: if i % 5 == 0 {
                Labels::of(&["external", "private"])
            } else {
                Labels::of(&["external"])
            },
            rules: Vec::new(),
        });
        entries.push(Entry::Said {
            speaker: Speaker::Operator {
                id: OperatorId("op".into()),
                role: RoleName("owner".into()),
            },
            parts: vec![Part::Text("next".into())],
            labels: Labels::default(),
        });
    }
    (entries, blobs)
}

fn bench_labels(entries: &[Entry]) -> u128 {
    let t0 = Instant::now();
    for _ in 0..200 {
        black_box(fold_labels(black_box(entries)));
    }
    t0.elapsed().as_micros()
}

fn bench_project(entries: &[Entry]) -> u128 {
    let cfg = Cfg {
        system: "You are log10.".into(),
        tools: vec![json!({"name": "read", "input_schema": {"type": "object"}})],
    };
    let t0 = Instant::now();
    for _ in 0..50 {
        black_box(project(black_box(entries), &cfg));
    }
    t0.elapsed().as_micros()
}

fn bench_log_verify(entries: &[Entry]) -> u128 {
    let mut log = Log::default();
    for e in entries {
        log.append(e.clone()).ok();
    }
    let t0 = Instant::now();
    for _ in 0..5 {
        black_box(log.verify().is_ok());
    }
    t0.elapsed().as_micros()
}

fn bench_sched() -> u128 {
    let tasks: Vec<SchedTask> = (0..500)
        .map(|i| SchedTask {
            name: format!("t{i}"),
            tier: Tier::Work,
            after: if i > 0 && i % 5 == 0 {
                vec![format!("t{}", i - 1)]
            } else {
                Vec::new()
            },
            tokens: 1000,
            write: i % 10 == 0,
        })
        .collect();
    let budget = Budget {
        tokens: 10_000_000,
        deadline_ms: None,
        agents: 1000,
        concurrency: 32,
        writers: 8,
        questions: 10,
    };
    let t0 = Instant::now();
    for _ in 0..5 {
        let mut s = SchedState::resuming(budget);
        let (ns, _) = step(s, SchedEvent::PlanAdded(tasks.clone()));
        s = ns;
        for i in 0..500 {
            let (ns, _) = step(
                s,
                SchedEvent::Finished {
                    name: format!("t{i}"),
                    ok: true,
                    tokens: 500,
                },
            );
            s = ns;
        }
        let (ns, _) = step(s, SchedEvent::Replayed);
        black_box(ns);
    }
    t0.elapsed().as_micros()
}

fn bench_encode(entries: &[Entry], blobs: &HashMap<Blob, Vec<u8>>) -> u128 {
    let cfg = Cfg {
        system: "You are log10.".into(),
        tools: vec![json!({"name": "read", "input_schema": {"type": "object"}})],
    };
    let req = project(entries, &cfg);
    let settings = ModelSettings {
        model: "m".into(),
        effort: None,
        max_output: None,
        provider: None,
        session: None,
    };
    let provider = Provider::new(Format::Chat, "https://x.invalid", "k", "m");
    let t0 = Instant::now();
    for _ in 0..50 {
        let out = encode(&req, &settings, &provider, &|b| {
            blobs.get(b).map(Vec::as_slice)
        });
        black_box(out.len());
    }
    t0.elapsed().as_micros()
}

fn bench_catalog_search() -> u128 {
    let mut tools = Vec::with_capacity(500);
    for i in 0..500 {
        tools.push(CatTool {
            name: format!("mcp__srv{}__tool_{i}", i % 10),
            group: format!("srv{}", i % 10),
            description: format!("Perform database query and index action number {i}"),
            schema: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
            exposure: Exposure::Deferred,
        });
    }
    let groups: BTreeMap<String, String> = (0..10)
        .map(|i| (format!("srv{i}"), format!("Server {i} tools")))
        .collect();
    let cat = Catalog::new(groups, tools, &CatSettings::default());
    let t0 = Instant::now();
    for i in 0..200 {
        let q = if i % 2 == 0 {
            "database query"
        } else {
            "nonexistent_xyz_tool"
        };
        black_box(search(&cat, q, 10));
    }
    t0.elapsed().as_micros()
}

fn bench_fs_store(entries: &[Entry]) -> Result<u128, String> {
    let dir = std::env::temp_dir().join(format!("log10-perf-store-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let store = FsStore::open(&dir).map_err(|e| e.to_string())?;
    let sid = SessionId("s1".into());
    let slice = entries.get(..150).unwrap_or(entries);
    let t0 = Instant::now();
    rt.block_on(async {
        for e in slice {
            store.append(&sid, e).await.ok();
        }
        store.sync(&sid).await.ok();
        let read_back = store.read(&sid, log10_proto::Seq(0)).await;
        black_box(read_back).ok();
    });
    let us = t0.elapsed().as_micros();
    std::fs::remove_dir_all(&dir).ok();
    Ok(us)
}

pub fn main(_args: &[String]) -> Result<i32, String> {
    let (entries, blobs) = sample_entries(300); // 901 entries
    let entry_size = std::mem::size_of::<Entry>();
    let decide_us = bench_decide();
    let labels_us = bench_labels(&entries);
    let project_us = bench_project(&entries);
    let verify_us = bench_log_verify(&entries);
    let sched_us = bench_sched();
    let encode_us = bench_encode(&entries, &blobs);
    let search_us = bench_catalog_search();
    let store_us = bench_fs_store(&entries)?;

    let mut out = std::io::stdout().lock();
    let lines = [
        format!("size_of::<Entry>()                 {entry_size:>8} B"),
        format!("kernel_decide (10k x 50 rules)     {decide_us:>8} us"),
        format!("kernel_labels (200 x 901 entries)  {labels_us:>8} us"),
        format!("kernel_project (50 x 901 entries)  {project_us:>8} us"),
        format!("kernel_log_verify (5 x 901)        {verify_us:>8} us"),
        format!("kernel_sched (5 x 500 tasks)       {sched_us:>8} us"),
        format!("host_encode (50 x 300 turns)       {encode_us:>8} us"),
        format!("host_catalog_search (200 x 500)    {search_us:>8} us"),
        format!("host_fs_store (150 append + read)  {store_us:>8} us"),
    ];
    for l in lines {
        writeln!(out, "{l}").map_err(|e| e.to_string())?;
    }
    Ok(0)
}
