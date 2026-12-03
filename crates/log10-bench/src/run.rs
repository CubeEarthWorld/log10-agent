//! `log10-bench run`: the tool-search benchmark over size x arm x task.

use crate::agent::{Rig, drive};
use crate::report::{Price, Row, summary};
use crate::score::{Trace, score};
use crate::scripted::{Scripted, Variant, plan};
use crate::tasks::{self, Kind, Task};
use crate::util::{
    Args, ProviderEnv, append_line, format_name, provider_from_env, redact, write_file,
};
use crate::world::{Arm, World};
use log10_host::config::ConfiguredModel;
use log10_host::model::{Format, Model, Provider, Settings};
use log10_host::store::FsStore;
use serde_json::json;
use std::cell::Cell;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;

pub const HELP: &str = "log10-bench run --size 30|300|1000|all --arm direct|deferred|auto|all --tasks all|single|two|none|ID,ID \\\n  --out DIR [--model ID] [--format chat|anthropic|responses] [--scripted [follow|confused|no-search]] \\\n  [--price IN,CACHED,OUT] [--effort E] [--rounds N] [--wire own|genai|alternate]\n\n\
Provider: LOG10_PROVIDER, LOG10_BASE_URL, LOG10_MODEL, LOG10_API_KEY_ENV (as log10). The key is\nread from the variable that names, at send time, and is never printed or stored.\n";

pub struct Opts {
    pub sizes: Vec<usize>,
    pub arms: Vec<Arm>,
    pub tasks: Vec<Task>,
    pub model: Option<String>,
    pub out: PathBuf,
    pub scripted: Option<Variant>,
    pub price: Price,
    pub formats: Vec<Format>,
    pub effort: Option<String>,
    pub rounds: Option<usize>,
    /// Which chat implementation answers: the own wire, genai (extensions §6.1 gate 5), or both
    /// in turn on every task (the order flips from one task to the next).
    pub wires: Vec<&'static str>,
}

fn formats(s: &str) -> Result<Vec<Format>, String> {
    s.split(',')
        .map(|f| match f.trim() {
            "chat" | "openai-chat" => Ok(Format::Chat),
            "anthropic" => Ok(Format::Anthropic),
            "responses" => Ok(Format::Responses),
            x => Err(format!("unknown format `{x}` (chat, anthropic, responses)")),
        })
        .collect()
}

pub fn parse(args: &[String]) -> Result<Opts, String> {
    let a = Args::parse(
        args,
        &[],
        &[
            "size", "arm", "tasks", "model", "out", "scripted", "price", "format", "effort",
            "rounds", "wire",
        ],
    )?;
    let sizes = match a.or("size", "300") {
        "all" => vec![30, 300, 1000],
        s => s
            .split(',')
            .map(|x| x.trim().parse().map_err(|_| format!("bad --size `{x}`")))
            .collect::<Result<_, _>>()?,
    };
    // `--scripted` takes an optional variant; a bare `--scripted` is parsed as `follow` below.
    Ok(Opts {
        sizes,
        arms: Arm::parse(a.or("arm", "deferred"))?,
        tasks: tasks::select(a.or("tasks", "all"))?,
        model: a.get("model").map(Into::into),
        out: a.get("out").ok_or("--out DIR is required")?.into(),
        scripted: a.get("scripted").map(Variant::parse).transpose()?,
        // meta/muse-ember's list price, the same as `coding`'s default.
        price: Price::parse(a.or("price", "0.10,0.004,0.50"))?,
        formats: formats(a.or("format", "chat"))?,
        effort: a.get("effort").map(Into::into),
        rounds: a
            .get("rounds")
            .map(|r| r.parse().map_err(|_| "bad --rounds".to_string()))
            .transpose()?,
        wires: match a.or("wire", "own") {
            "own" => vec!["own"],
            "genai" => vec!["genai"],
            "alternate" => vec!["own", "genai"],
            w => return Err(format!("unknown --wire `{w}` (own, genai, alternate)")),
        },
    })
}

fn row(f: Format, w: &World, t: &Task, tr: &Trace, model: &str, price: &Price) -> Row {
    let sc = score(t, tr, w.deferred());
    let sum = |g: &dyn Fn(&crate::score::Req) -> u64| tr.requests.iter().map(g).sum::<u64>();
    let (unc, cached, written, out) = (
        sum(&|r| r.input),
        sum(&|r| r.cache_read),
        sum(&|r| r.cache_write),
        sum(&|r| r.output),
    );
    let bytes: usize = tr.requests.iter().map(|r| r.bytes).sum();
    Row {
        kind: "result",
        format: format_name(f).into(),
        size: w.tools,
        arm: w.arm.name().into(),
        model: model.into(),
        task: t.id.into(),
        task_kind: format!("{:?}", t.kind).to_lowercase(),
        tags: t.tags.iter().map(|s| (*s).into()).collect(),
        solved: sc.solved,
        fail: sc.fail.map(|f| f.as_str().into()),
        wrong_calls: sc.wrong_calls,
        wrong_side_effects: sc.wrong_side_effects,
        rejected_calls: tr.rejected.len(),
        repeated_calls: sc.repeats,
        note: sc
            .repeated_after_success
            .then(|| "repeated_after_success".to_owned()),
        index_budget: w.budget,
        searches: tr.searches.len(),
        search_detail: tr
            .searches
            .iter()
            .map(|s| match (&s.query, &s.group) {
                (_, Some(g)) => format!("group:{g}"),
                (Some(q), _) => format!("{q} -> {}", s.hits.join(",")),
                _ => String::new(),
            })
            .collect(),
        rejected_detail: tr
            .rejected
            .iter()
            .map(|r| format!("{}: {}", r.name, r.why))
            .collect(),
        rounds: tr.requests.len(),
        input_uncached: unc,
        input_cached: cached,
        cache_write: written,
        output: out,
        reasoning: sum(&|r| r.reasoning),
        cost: price.cost(unc, cached, written, out),
        first_request_bytes: tr.requests.first().map_or(0, |r| r.bytes),
        bytes_per_request: bytes / tr.requests.len().max(1),
        tools_stable: tr.tools_stable,
        index_tier: w.tier.name().into(),
        tool_count: w.tools,
        error: tr.error.clone(),
    }
}

/// The same connection through genai. The key comes from the variable the config names, as the
/// own wire reads it, and stays in memory.
fn genai_model(
    f: Format,
    cfg: &log10_host::config::ProviderConfig,
) -> Result<log10_genai::GenaiModel, String> {
    let key = match cfg.api_key_env.as_str() {
        "" => String::new(),
        k => std::env::var(k).map_err(|_| format!("environment variable {k} is not set"))?,
    };
    let p = Provider::new(f, &cfg.base_url, &key, &cfg.model);
    log10_genai::GenaiModel::new(p).map_err(|e| e.to_string())
}

#[derive(Clone)]
struct Ctx<'a> {
    o: &'a Opts,
    store: Rc<FsStore>,
    f: Format,
    name: &'a str,
    base_url: &'a str,
    key_env: &'a str,
    /// Added to each row's format (`chat/genai`) when both wires run.
    wire: &'a str,
}

async fn run_cell<M: Model>(
    model: Rc<M>,
    c: &Ctx<'_>,
    w: &World,
    tasks: &[Task],
    rows: &mut Vec<Row>,
) -> Result<(), String> {
    run_cell_with_bytes(model, None, c, w, tasks, rows).await
}

async fn run_cell_with_bytes<M: Model>(
    model: Rc<M>,
    bytes: Option<Rc<Cell<u64>>>,
    c: &Ctx<'_>,
    w: &World,
    tasks: &[Task],
    rows: &mut Vec<Row>,
) -> Result<(), String> {
    let rig = Rig {
        model,
        bytes,
        store: c.store.clone(),
        provider: Provider::new(c.f, c.base_url, "", c.name),
        settings: Settings {
            model: c.name.into(),
            effort: c.o.effort.clone(),
            max_output: None,
            provider: None,
            session: None,
        },
    };
    for t in tasks {
        let rounds =
            c.o.rounds
                .unwrap_or(if t.kind == Kind::Two { 12 } else { 8 });
        let id = format!(
            "{}-{}-{}-{}-{}",
            format_name(c.f),
            w.tools,
            w.arm.name(),
            t.id,
            rows.len()
        );
        let tr = drive(&rig, w, &id, t.text, rounds).await;
        let mut r = row(c.f, w, t, &tr, c.name, &c.o.price);
        if !c.wire.is_empty() {
            r.format = format!("{}/{}", r.format, c.wire);
        }
        let line = serde_json::to_string(&r).map_err(|e| e.to_string())?;
        append_line(&c.o.out.join("results.jsonl"), &line, c.key_env)?;
        rows.push(r);
    }
    Ok(())
}

/// Runs everything, writes `results.jsonl` and `summary.txt` into `out`, returns the rows.
pub fn execute(o: &Opts) -> Result<(Vec<Row>, String), String> {
    let env: Option<ProviderEnv> = if o.scripted.is_some() {
        None
    } else {
        Some(provider_from_env(o.model.as_deref())?)
    };
    let key_env = env
        .as_ref()
        .map_or("LOG10_API_KEY_ENV", |e| e.cfg.api_key_env.as_str())
        .to_owned();
    let name = o
        .model
        .clone()
        .or_else(|| env.as_ref().map(|e| e.cfg.model.clone()))
        .unwrap_or_else(|| "scripted".into());
    std::fs::create_dir_all(&o.out).map_err(|e| e.to_string())?;
    let results = o.out.join("results.jsonl");
    std::fs::write(&results, "").map_err(|e| e.to_string())?;
    let meta = json!({"kind": "meta", "model": name, "scripted": o.scripted.map(|v| format!("{v:?}")), "tasks": o.tasks.len()});
    append_line(&results, &meta.to_string(), &key_env)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let store = Rc::new(FsStore::open(o.out.join("store")).map_err(|e| e.to_string())?);
    let mut rows = Vec::new();
    for &f in &o.formats {
        if let Some(e) = &env
            && e.format != f
        {
            let why = format!(
                "no {} endpoint configured (LOG10_PROVIDER selects {})",
                format_name(f),
                format_name(e.format)
            );
            append_line(
                &results,
                &json!({"kind": "skipped", "format": format_name(f), "reason": why}).to_string(),
                &key_env,
            )?;
            continue;
        }
        for &size in &o.sizes {
            for &arm in &o.arms {
                let w = match World::build(size, arm, f) {
                    Ok(w) => w,
                    Err(e) => return Err(format!("size {size}: {e}")),
                };
                let base = env
                    .as_ref()
                    .map_or("http://scripted.invalid", |e| e.cfg.base_url.as_str());
                let c = Ctx {
                    o,
                    store: store.clone(),
                    f,
                    name: &name,
                    base_url: base,
                    key_env: &key_env,
                    wire: "",
                };
                let res = rt.block_on(async {
                    if let Some(v) = o.scripted {
                        for t in &o.tasks {
                            let p = Provider::new(f, base, "", &name);
                            // The wire-length cell is shared with `Shared` so the scripted
                            // model's token estimate reuses one encode instead of two.
                            let bytes = Rc::new(Cell::new(0u64));
                            let m = Scripted::with_total(plan(t, &w, v), p, Some(bytes.clone()));
                            run_cell_with_bytes(
                                Rc::new(m),
                                Some(bytes),
                                &c,
                                &w,
                                std::slice::from_ref(t),
                                &mut rows,
                            )
                            .await?;
                        }
                        Ok(())
                    } else {
                        let mut cfg = env.as_ref().map(|e| e.cfg.clone()).ok_or("no provider")?;
                        cfg.model = name.clone();
                        if o.wires == ["own"] {
                            let m = Rc::new(ConfiguredModel::new(cfg));
                            return run_cell(m, &c, &w, &o.tasks, &mut rows).await;
                        }
                        let tagged = o.wires.len() > 1;
                        for (i, t) in o.tasks.iter().enumerate() {
                            let mut order = o.wires.clone();
                            if i % 2 == 1 {
                                order.reverse();
                            }
                            for wire in order {
                                let c = Ctx {
                                    wire: if tagged { wire } else { "" },
                                    ..c.clone()
                                };
                                let one = std::slice::from_ref(t);
                                if wire == "genai" {
                                    let m = genai_model(f, &cfg)?;
                                    run_cell(Rc::new(m), &c, &w, one, &mut rows).await?;
                                } else {
                                    let m = ConfiguredModel::new(cfg.clone());
                                    run_cell(Rc::new(m), &c, &w, one, &mut rows).await?;
                                }
                            }
                        }
                        Ok(())
                    }
                });
                if let Err(e) = res {
                    return Err(redact(&e, &key_env));
                }
            }
        }
    }
    let text = summary(&rows);
    write_file(&o.out.join("summary.txt"), &text, &key_env)?;
    Ok((rows, text))
}

pub fn main(args: &[String]) -> Result<i32, String> {
    let o = parse(args)?;
    let (_, text) = execute(&o)?;
    let mut out = std::io::stdout().lock();
    write!(out, "{text}").map_err(|e| e.to_string())?;
    Ok(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    fn opts(size: usize, arm: Arm, f: Format, v: Variant, tasks: &str, dir: &str) -> Opts {
        Opts {
            sizes: vec![size],
            arms: vec![arm],
            tasks: tasks::select(tasks).unwrap(),
            model: None,
            out: std::env::temp_dir()
                .join(format!("log10-bench-test-{dir}-{}", std::process::id())),
            scripted: Some(v),
            price: Price(1.0, 0.1, 4.0),
            formats: vec![f],
            effort: None,
            rounds: None,
            wires: vec!["own"],
        }
    }

    #[test]
    fn scripted_follow_solves_every_task_in_every_arm_and_format() {
        for f in [Format::Chat, Format::Anthropic] {
            for size in [30, 300, 1000] {
                for arm in [Arm::Direct, Arm::Deferred, Arm::Auto] {
                    let o = opts(size, arm, f, Variant::Follow, "all", "all");
                    let (rows, _) = execute(&o).unwrap();
                    let bad: Vec<_> = rows
                        .iter()
                        .filter(|r| !r.solved)
                        .map(|r| (&r.task, &r.fail, &r.rejected_detail, &r.error))
                        .take(2)
                        .collect();
                    assert!(bad.is_empty(), "{f:?} {size} {arm:?}: {bad:?}");
                    assert!(rows.iter().all(|r| r.tools_stable && r.wrong_calls == 0));
                    std::fs::remove_dir_all(&o.out).ok();
                }
            }
        }
    }

    #[test]
    fn scripted_metrics_are_as_expected() {
        let get = |arm, v| {
            let o = opts(300, arm, Format::Chat, v, "s09", "m");
            let (rows, _) = execute(&o).unwrap();
            std::fs::remove_dir_all(&o.out).ok();
            rows.into_iter().next().unwrap()
        };
        let d = get(Arm::Direct, Variant::Follow);
        assert_eq!((d.rounds, d.searches), (2, 0));
        let s = get(Arm::Deferred, Variant::Follow);
        assert_eq!((s.rounds, s.searches, s.wrong_calls), (3, 1, 0));
        assert!(
            s.first_request_bytes * 10 < d.first_request_bytes,
            "deferred prefix is far smaller"
        );
        assert!(s.input_cached > 0 && s.input_uncached > 0 && s.output > 0);
        assert_eq!(s.index_tier, "described");
        let c = get(Arm::Deferred, Variant::BadSearch);
        assert!(!c.solved);
        assert_eq!(c.fail.as_deref(), Some("searched_wrong_words"));
        let n = get(Arm::Deferred, Variant::NoSearch);
        // An exact-name tool_call loads implicitly now: no search needed.
        assert!(n.solved && n.searches == 0 && n.rejected_calls == 0);
        let dc = get(Arm::Direct, Variant::BadSearch);
        assert_eq!(dc.fail.as_deref(), Some("gave_up"));
    }

    #[test]
    fn no_tool_tasks_score_on_not_calling() {
        let o = opts(
            30,
            Arm::Deferred,
            Format::Chat,
            Variant::Follow,
            "none",
            "n",
        );
        let (rows, _) = execute(&o).unwrap();
        std::fs::remove_dir_all(&o.out).ok();
        assert!(rows.iter().all(|r| r.solved && r.rounds == 1));
    }

    #[test]
    fn results_and_summary_are_written_without_keys() {
        let o = opts(
            30,
            Arm::Deferred,
            Format::Chat,
            Variant::Follow,
            "s01,s02",
            "files",
        );
        let (_, text) = execute(&o).unwrap();
        let jsonl = std::fs::read_to_string(o.out.join("results.jsonl")).unwrap();
        let summ = std::fs::read_to_string(o.out.join("summary.txt")).unwrap();
        std::fs::remove_dir_all(&o.out).ok();
        assert_eq!(jsonl.lines().count(), 3, "meta + 2 results");
        assert!(summ == text && !jsonl.contains("sk-") && !summ.contains("sk-"));
    }

    #[test]
    fn round_limit_keeps_tools_stable_true() {
        let mut o = opts(
            30,
            Arm::Deferred,
            Format::Chat,
            Variant::Follow,
            "s09",
            "round-limit",
        );
        o.rounds = Some(2);
        let (rows, _) = execute(&o).unwrap();
        std::fs::remove_dir_all(&o.out).ok();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].fail.as_deref(), Some("round_limit"));
        assert!(rows[0].tools_stable);
    }
}
