//! `log10-bench coding`: the W8 log10-vs-pi coding comparison. Each fixture is copied fresh, one
//! harness (`log10 exec --json` or `pi -p --mode json`) is launched as a subprocess, then the
//! fixture's check command decides `solved`. Requests and tokens come from log10's JSON event
//! stream and from pi's session files. The API key only ever lives in the environment variable
//! named by `LOG10_API_KEY_ENV` (log10) / pi's `models.json` (which holds the NAME only).

use crate::fixtures::{self, Fixture};
use crate::util::{Args, Ran, Usage, append_line, provider_from_env, run, shell_ok, write_file};
use log10_host::shape::CUT;
use log10_host::store::{FsStore, Store};
use log10_proto::{Entry, Seq, SessionId};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const HELP: &str = "log10-bench coding --out DIR [--log10 PATH] [--pi PATH] [--harness log10,pi] [--tasks all|t1,t3] \\\n  [--runs N] [--model ID] [--price IN,CACHE_READ,CACHE_WRITE,OUT] [--budget USD] [--timeout SECS] [--calls]\n\n\
Needs LOG10_PROVIDER / LOG10_BASE_URL / LOG10_MODEL / LOG10_API_KEY_ENV (the key is read from that\nvariable by the harnesses; this tool never reads, prints or writes it), plus python and node on PATH.\n";

/// USD per million tokens, W8's formula: `(in*i + cr*cache_read + cw*cache_write + out*o) / 1e6`.
#[derive(Debug, Clone, Copy)]
pub struct Price(pub [f64; 4]);

impl Price {
    pub const W8: Price = Price([0.10, 0.004, 0.125, 0.5]);
    pub fn parse(s: &str) -> Result<Price, String> {
        let v: Vec<f64> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        <[f64; 4]>::try_from(v)
            .map(Price)
            .map_err(|_| "--price needs four numbers: input,cache_read,cache_write,output".into())
    }
    pub fn cost(&self, i: u64, cr: u64, cw: u64, o: u64) -> f64 {
        (i as f64 * self.0[0]
            + cr as f64 * self.0[1]
            + cw as f64 * self.0[2]
            + o as f64 * self.0[3])
            / 1e6
    }
}

/// One model request as a harness reports it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Req {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    /// `None` when the harness does not report it (pi).
    pub reasoning: Option<u64>,
    /// (tool name, first 150 chars of the arguments) per call of the response.
    pub calls: Vec<(String, String)>,
    /// Results of this response's calls that carry a cut note ([`log10_host::shape::CUT`]);
    /// only the log10 harness can say (its session store holds the result text); `None` when it
    /// could not be counted.
    pub cut: Option<usize>,
}

fn cut(v: &Value) -> String {
    v.to_string().chars().take(150).collect()
}

/// `log10 exec --json` stdout: one proto Event JSON per line; the Turn entries (inside
/// `Delta`/`Item` changes) carry usage + calls. The closing `TurnDone` carries no usage.
pub fn parse_log10(stdout: &str) -> Vec<Req> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(a) = d.pointer("/delta/change/item/entry/turn") else {
            continue;
        };
        let n = |k: &str| {
            a.pointer(&format!("/usage/{k}"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        let calls = a
            .get("calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|c| {
                // `args` is a JSON string on the wire; render it as the old `input` value was.
                let args = c.get("args").and_then(Value::as_str).unwrap_or_default();
                let v = serde_json::from_str::<Value>(args)
                    .unwrap_or_else(|_| Value::String(args.to_owned()));
                (
                    c.get("tool")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    cut(&v),
                )
            });
        out.push(Req {
            input: n("input"),
            cache_read: n("cache_read"),
            cache_write: n("cache_write"),
            output: n("output"),
            reasoning: Some(n("reasoning")),
            calls: calls.collect(),
            cut: None,
        });
    }
    out
}

/// pi session files (`*.jsonl`): `message` events of role assistant with `usage`.
pub fn parse_pi(files: &[String]) -> Vec<Req> {
    let mut out = Vec::new();
    for f in files {
        for line in f.lines() {
            let Ok(d) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let m = d.get("message").unwrap_or(&Value::Null);
            if d.get("type").and_then(Value::as_str) != Some("message")
                || m.get("role").and_then(Value::as_str) != Some("assistant")
            {
                continue;
            }
            let n = |k: &str| {
                m.pointer(&format!("/usage/{k}"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
            };
            let calls = m
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|c| c.get("type").and_then(Value::as_str) == Some("toolCall"))
                .map(|c| {
                    (
                        c.get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        cut(c.get("arguments").unwrap_or(&Value::Null)),
                    )
                });
            out.push(Req {
                input: n("input"),
                cache_read: n("cacheRead"),
                cache_write: n("cacheWrite"),
                output: n("output"),
                reasoning: None,
                calls: calls.collect(),
                cut: None,
            });
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct Run {
    pub harness: String,
    pub task: String,
    pub run: usize,
    pub solved: bool,
    pub requests: usize,
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    pub reasoning: Option<u64>,
    pub wall_secs: f64,
    /// Solved on the first attempt (equals `solved` unless a retry was allowed).
    pub pass1: bool,
    /// CPU seconds, peak working set of the launched process and peak commit of its whole tree.
    pub cpu_secs: Option<f64>,
    pub peak_ws: Option<u64>,
    pub tree_peak: Option<u64>,
    pub cost: f64,
    pub first_request_tokens: u64,
    pub per_request_input: Vec<u64>,
    pub calls: Vec<Vec<(String, String)>>,
    /// Results cut by a limit; `None` for pi, whose result text this bench does not read.
    pub cut_results: Option<usize>,
    pub error: Option<String>,
}

pub fn metrics(
    id: (&str, &str, usize),
    solved: bool,
    wall: f64,
    reqs: &[Req],
    price: &Price,
    error: Option<String>,
) -> Run {
    let (harness, task, run) = id;
    let s = |f: &dyn Fn(&Req) -> u64| reqs.iter().map(f).sum::<u64>();
    let per: Vec<u64> = reqs
        .iter()
        .map(|r| r.input + r.cache_read + r.cache_write)
        .collect();
    let (i, cr, cw, o) = (
        s(&|r| r.input),
        s(&|r| r.cache_read),
        s(&|r| r.cache_write),
        s(&|r| r.output),
    );
    Run {
        harness: harness.into(),
        task: task.into(),
        run,
        solved,
        requests: reqs.len(),
        input: i,
        cache_read: cr,
        cache_write: cw,
        output: o,
        reasoning: if harness == "pi" {
            None
        } else {
            Some(s(&|r| r.reasoning.unwrap_or(0)))
        },
        wall_secs: (wall * 10.0).round() / 10.0,
        pass1: solved,
        cpu_secs: None,
        peak_ws: None,
        tree_peak: None,
        cost: price.cost(i, cr, cw, o),
        first_request_tokens: per.first().copied().unwrap_or(0),
        per_request_input: per,
        calls: reqs.iter().map(|r| r.calls.clone()).collect(),
        cut_results: if harness == "pi" {
            None
        } else {
            reqs.iter().map(|r| r.cut).sum()
        },
        error,
    }
}

/// Median and max per harness of wall time, CPU time, peak working set of the launched process and
/// peak commit of its whole process tree (Windows only; `n/a` elsewhere).
pub fn resources(runs: &[Run]) -> String {
    let mut s = String::new();
    writeln!(
        s,
        "
{:<6} {:>9} {:>9} {:>9} {:>9} {:>11} {:>11} {:>11} {:>11}",
        "harn.",
        "wall_med",
        "wall_max",
        "cpu_med",
        "cpu_max",
        "ws_med_MiB",
        "ws_max_MiB",
        "tree_med",
        "tree_max"
    )
    .ok();
    let mut hs: BTreeMap<&str, Vec<&Run>> = BTreeMap::new();
    for r in runs {
        hs.entry(r.harness.as_str()).or_default().push(r);
    }
    let stat = |v: Vec<f64>| -> (String, String) {
        let mut v = v;
        v.sort_by(f64::total_cmp);
        match (v.get(v.len() / 2), v.last()) {
            (Some(m), Some(x)) => (format!("{m:.1}"), format!("{x:.1}")),
            _ => ("n/a".into(), "n/a".into()),
        }
    };
    let mib = |x: u64| x as f64 / 1_048_576.0;
    for (h, v) in &hs {
        let (wm, wx) = stat(v.iter().map(|r| r.wall_secs).collect());
        let (cm, cx) = stat(v.iter().filter_map(|r| r.cpu_secs).collect());
        let (pm, px) = stat(v.iter().filter_map(|r| r.peak_ws).map(mib).collect());
        let (tm, tx) = stat(v.iter().filter_map(|r| r.tree_peak).map(mib).collect());
        writeln!(
            s,
            "{h:<6} {wm:>9} {wx:>9} {cm:>9} {cx:>9} {pm:>11} {px:>11} {tm:>11} {tx:>11}"
        )
        .ok();
    }
    s
}

/// Per harness over all its runs, plus per task x harness lines; `calls` adds the call sequences.
pub fn summary(runs: &[Run], calls: bool) -> String {
    let mut s = String::new();
    writeln!(
        s,
        "{:<18} {:<6} {:>6} {:>5} {:>5} {:>9} {:>8} {:>8} {:>5} {:>6} {:>6} {:>5} {:>9} {:>8}",
        "task",
        "harn.",
        "solved",
        "pass1",
        "req",
        "in/req",
        "uncached",
        "cached",
        "hit%",
        "out",
        "reason",
        "wall",
        "cost_usd",
        "first_in"
    )
    .ok();
    let mut keys: Vec<(String, String)> = Vec::new();
    for r in runs {
        let k = (r.task.clone(), r.harness.clone());
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys.sort();
    let line = |s: &mut String, name: &str, h: &str, v: &[&Run]| {
        let sum = |f: &dyn Fn(&Run) -> u64| v.iter().map(|r| f(r)).sum::<u64>();
        let req = sum(&|r| r.requests as u64);
        let tin = sum(&|r| r.input + r.cache_read + r.cache_write);
        let reason = if v.iter().all(|r| r.reasoning.is_none()) {
            "n/a".to_owned()
        } else {
            sum(&|r| r.reasoning.unwrap_or(0)).to_string()
        };
        let solved = v.iter().filter(|r| r.solved).count();
        let wall: f64 = v.iter().map(|r| r.wall_secs).sum();
        let cost: f64 = v.iter().map(|r| r.cost).sum();
        let first = v.iter().map(|r| r.first_request_tokens).sum::<u64>() / v.len().max(1) as u64;
        writeln!(
            s,
            "{:<18} {:<6} {:>3}/{:<2} {:>5} {:>5} {:>9} {:>8} {:>8} {:>5.1} {:>6} {:>6} {:>5.0} {:>9.5} {:>8}",
            name,
            h,
            solved,
            v.len(),
            v.iter().filter(|r| r.pass1).count(),
            req,
            tin / req.max(1),
            sum(&|r| r.input),
            sum(&|r| r.cache_read),
            100.0 * sum(&|r| r.cache_read) as f64 / tin.max(1) as f64,
            sum(&|r| r.output),
            reason,
            wall,
            cost,
            first
        )
        .ok();
    };
    for (t, h) in &keys {
        let v: Vec<&Run> = runs
            .iter()
            .filter(|r| &r.task == t && &r.harness == h)
            .collect();
        line(&mut s, t, h, &v);
    }
    let mut harnesses: BTreeMap<&str, Vec<&Run>> = BTreeMap::new();
    for r in runs {
        harnesses.entry(r.harness.as_str()).or_default().push(r);
    }
    for (h, v) in &harnesses {
        line(&mut s, "TOTAL", h, v);
    }
    s.push_str(&resources(runs));
    s.push_str(&call_dist(runs));
    s.push_str(&round_trips(runs));
    if calls {
        for r in runs {
            writeln!(
                s,
                "{} {} run{} first_in={:?}",
                r.task,
                r.harness,
                r.run,
                r.per_request_input.first()
            )
            .ok();
            for (i, c) in r.calls.iter().enumerate() {
                let names: Vec<String> = c
                    .iter()
                    .map(|(n, a)| format!("{n}({})", a.chars().take(70).collect::<String>()))
                    .collect();
                writeln!(s, "    {i} {}", names.join(", ")).ok();
            }
        }
    }
    s
}

pub fn cell_shell(log10: &Path) -> &'static str {
    let brush = if cfg!(windows) { "brush.exe" } else { "brush" };
    let has_brush = |dir: &Path| dir.join("tools").join(brush).is_file();
    let found = if log10.components().count() > 1 {
        log10.parent().is_some_and(has_brush)
    } else {
        std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| has_brush(&d)))
    };
    if found {
        "bash"
    } else if cfg!(windows) {
        "non-bash"
    } else {
        "sh"
    }
}

pub fn shell_banner(log10: &Path, runs: usize) -> String {
    let shell = cell_shell(log10);
    let mut s = format!("cell_shell={shell} runs={runs}\n");
    if cfg!(windows) && shell != "bash" {
        s.push_str("WARNING: Windows cell shell is not bash (tools\\brush.exe missing next to log10); copy m0\\tools\\bin to target\\release\\tools\n");
    }
    s
}

/// B1: calls per response, per harness: counts of responses with 0, 1, 2 and 3+ calls, the share
/// of responses with at least 2, and (on the `t6` fixture, which needs four independent reads)
/// the share of runs where one response carried at least 3 calls.
/// shortcut: parallel groups actually run are not in the event stream (the Host derives them from
/// declared touches), so only the calls per response are reported; add a Host event for the groups.
pub fn call_dist(runs: &[Run]) -> String {
    let mut s = String::from("\ncalls per response (B1)\n");
    writeln!(
        s,
        "{:<6} {:>6} {:>6} {:>6} {:>6} {:>8} {:>16}",
        "harn.", "0", "1", "2", "3+", ">=2 %", "t6 one-resp >=3"
    )
    .ok();
    let mut hs: BTreeMap<&str, Vec<&Run>> = BTreeMap::new();
    for r in runs {
        hs.entry(r.harness.as_str()).or_default().push(r);
    }
    for (h, v) in &hs {
        let mut b = [0usize; 4];
        for n in v.iter().flat_map(|r| r.calls.iter().map(Vec::len)) {
            if let Some(c) = b.get_mut(n.min(3)) {
                *c += 1;
            }
        }
        let total: usize = b.iter().sum();
        let t6: Vec<&&Run> = v.iter().filter(|r| r.task == "t6").collect();
        let bundled = t6
            .iter()
            .filter(|r| r.calls.iter().any(|c| c.len() >= 3))
            .count();
        let t6s = if t6.is_empty() {
            "n/a".to_owned()
        } else {
            format!("{bundled}/{}", t6.len())
        };
        writeln!(
            s,
            "{h:<6} {:>6} {:>6} {:>6} {:>6} {:>8.1} {t6s:>16}",
            b[0],
            b[1],
            b[2],
            b[3],
            100.0 * (b[2] + b[3]) as f64 / total.max(1) as f64
        )
        .ok();
    }
    s
}

fn is_change(tool: &str) -> bool {
    matches!(tool, "write" | "edit")
}

/// Q6, per harness: the mean number of requests before the first response that writes or edits
/// (over the runs that did), the results cut by a limit (`n/a` for pi), and the share of
/// write/edit calls with a `bash` call after them in the same response (a change sent together
/// with the command that checks it).
pub fn round_trips(runs: &[Run]) -> String {
    let mut s = String::from(
        "
round trips (Q6)
",
    );
    writeln!(
        s,
        "{:<6} {:>10} {:>5} {:>13}",
        "harn.", "first_chg", "cut", "chg+bash %"
    )
    .ok();
    let mut hs: BTreeMap<&str, Vec<&Run>> = BTreeMap::new();
    for r in runs {
        hs.entry(r.harness.as_str()).or_default().push(r);
    }
    for (h, v) in &hs {
        let first: Vec<usize> = v
            .iter()
            .filter_map(|r| {
                r.calls
                    .iter()
                    .position(|c| c.iter().any(|(n, _)| is_change(n)))
            })
            .collect();
        let first = if first.is_empty() {
            "n/a".to_owned()
        } else {
            format!(
                "{:.1}",
                first.iter().sum::<usize>() as f64 / first.len() as f64
            )
        };
        let cut = if v.iter().all(|r| r.cut_results.is_none()) {
            "n/a".to_owned()
        } else {
            v.iter()
                .filter_map(|r| r.cut_results)
                .sum::<usize>()
                .to_string()
        };
        let (mut changes, mut checked) = (0usize, 0usize);
        for c in v.iter().flat_map(|r| &r.calls) {
            for (i, (n, _)) in c.iter().enumerate() {
                if is_change(n) {
                    changes += 1;
                    checked += usize::from(c.iter().skip(i + 1).any(|(m, _)| m == "bash"));
                }
            }
        }
        let share = if changes == 0 {
            "n/a".to_owned()
        } else {
            format!("{:.1}", 100.0 * checked as f64 / changes as f64)
        };
        writeln!(s, "{h:<6} {first:>10} {cut:>5} {share:>13}").ok();
    }
    s
}

/// The session a `log10 exec --json` stdout is about.
fn session_of(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|l| {
        let v: Value = serde_json::from_str(l).ok()?;
        let s = v
            .pointer("/delta/topic/session")
            .or(v.pointer("/turn_done/session"))?;
        s.as_str().map(str::to_owned)
    })
}

/// Per response of the session in `home`'s store: how many of its results carry a cut note.
fn cut_per_response(home: &Path, session: &str) -> Vec<usize> {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().build() else {
        return Vec::new();
    };
    rt.block_on(async {
        let Ok(store) = FsStore::open(home.join("store")) else {
            return Vec::new();
        };
        let Ok(entries) = store.read(&SessionId(session.into()), Seq(0)).await else {
            return Vec::new();
        };
        let mut out: Vec<usize> = Vec::new();
        let mut turn_of: HashMap<String, usize> = HashMap::new();
        for e in &entries {
            match e {
                Entry::Turn { calls, .. } => {
                    out.push(0);
                    for c in calls {
                        turn_of.insert(c.id.0.clone(), out.len() - 1);
                    }
                }
                Entry::Result { call, body, .. } => {
                    let cut = store
                        .get_blob(body)
                        .await
                        .is_ok_and(|b| String::from_utf8_lossy(&b).contains(CUT));
                    if let Some(n) = cut
                        .then(|| turn_of.get(&call.0))
                        .flatten()
                        .and_then(|i| out.get_mut(*i))
                    {
                        *n += 1;
                    }
                }
                _ => {}
            }
        }
        out
    })
}

/// pi's custom-provider config. It holds the NAME of the key variable, never the key.
pub fn pi_models_json(base_url: &str, model: &str, key_env: &str, price: &Price) -> String {
    let p = price.0;
    let (api, url) = if base_url.contains("generativelanguage.googleapis.com") {
        (
            "google-generative-ai",
            base_url
                .trim_end_matches('/')
                .strip_suffix("/openai")
                .unwrap_or(base_url),
        )
    } else {
        ("openai-completions", base_url)
    };
    let mut model_obj = json!({
        "id": model, "name": model, "reasoning": true, "input": ["text"],
        "contextWindow": 1048576, "maxTokens": 32000,
        "cost": {"input": p[0], "output": p[3], "cacheRead": p[1], "cacheWrite": p[2]}
    });
    if let Ok(prov) = std::env::var("LOG10_OPENROUTER_PROVIDER")
        && !prov.trim().is_empty()
        && let Some(obj) = model_obj.as_object_mut()
    {
        obj.insert(
            "compat".into(),
            json!({"openRouterRouting": {"order": [prov.trim()], "allow_fallbacks": false}}),
        );
    }
    json!({"providers": {"or": {"baseUrl": url, "api": api, "apiKey": key_env,
        "models": [model_obj]}}})
    .to_string()
}

pub struct Opts {
    pub out: PathBuf,
    pub log10: PathBuf,
    pub pi: PathBuf,
    pub harnesses: Vec<String>,
    pub tasks: Vec<&'static Fixture>,
    pub runs: usize,
    pub model: String,
    pub base_url: String,
    pub key_env: String,
    pub price: Price,
    pub budget: f64,
    pub timeout: Duration,
    pub calls: bool,
}

/// A bare command name as the first file of that name in `path`, so its location (the node
/// script next to a `.cmd` shim) can be found; a name with a directory, or none found, stays.
fn on_path(name: &str, path: Option<&std::ffi::OsStr>) -> PathBuf {
    let bare = Path::new(name).components().count() == 1;
    path.filter(|_| bare)
        .and_then(|p| {
            std::env::split_paths(p)
                .map(|d| d.join(name))
                .find(|f| f.is_file())
        })
        .unwrap_or_else(|| name.into())
}

pub fn parse(args: &[String]) -> Result<Opts, String> {
    let a = Args::parse(
        args,
        &["calls"],
        &[
            "out", "log10", "pi", "harness", "tasks", "runs", "model", "price", "budget", "timeout",
        ],
    )?;
    let env = provider_from_env(a.get("model"))?;
    Ok(Opts {
        // absolute: pi gets it through an environment variable and runs in another directory
        out: std::path::absolute(a.get("out").ok_or("--out DIR is required")?)
            .map_err(|e| e.to_string())?,
        log10: a.or("log10", "log10").into(),
        pi: on_path(
            a.or("pi", if cfg!(windows) { "pi.cmd" } else { "pi" }),
            std::env::var_os("PATH").as_deref(),
        ),
        harnesses: a
            .or("harness", "log10,pi")
            .split(',')
            .map(|s| s.trim().to_owned())
            .collect(),
        tasks: fixtures::select(a.or("tasks", "all"))?,
        runs: a.num("runs", 1)?,
        model: env.cfg.model,
        base_url: env.cfg.base_url,
        key_env: env.cfg.api_key_env,
        price: a.get("price").map_or(Ok(Price::W8), Price::parse)?,
        budget: a.num("budget", 3.0)?,
        timeout: Duration::from_secs(a.num("timeout", 900)?),
        calls: a.has("calls"),
    })
}

/// Runs one harness once in `wd` with `prompt`; `aux` holds its home/session files.
/// The agent's own tools must not reach the network: models otherwise download the hidden tests
/// or reference solutions. Both harnesses' model clients ignore these variables (log10's hyper
/// client and Node's fetch), so only child tools (curl, wget, python, npm, cargo, git) are cut off.
/// shortcut: proxy variables, not an OS firewall; a tool that ignores them still gets through, and
/// `fetched` in the results flags such runs.
fn offline(c: &mut Command) {
    for k in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        c.env(k, "http://127.0.0.1:9");
    }
    // pi's client honours the proxy variables: let the model host through, nothing else.
    let model_host = std::env::var("LOG10_BASE_URL")
        .ok()
        .and_then(|u| {
            u.split("://")
                .nth(1)
                .and_then(|r| r.split('/').next())
                .map(String::from)
        })
        .unwrap_or_default();
    c.env("NO_PROXY", &model_host)
        .env("no_proxy", &model_host)
        .env("npm_config_offline", "true")
        .env("CARGO_NET_OFFLINE", "true")
        .env("PIP_NO_INDEX", "1");
}

pub fn launch(
    o: &Opts,
    h: &str,
    wd: &Path,
    aux: &Path,
    prompt: &str,
) -> Result<(Ran, Vec<Req>), String> {
    std::fs::create_dir_all(aux).map_err(|e| e.to_string())?;
    write_file(&aux.join("prompt.txt"), prompt, &o.key_env)?;
    match h {
        "log10" => {
            let home = aux.join("home");
            std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
            // The fixtures are throwaway copies: running them in mode full is the bench's
            // consent, written as the operator's exec cap in this scratch home.
            std::fs::write(
                home.join("settings.json"),
                r#"{"exec":{"mode":"full","approver":"none"}}"#,
            )
            .map_err(|e| e.to_string())?;
            let mut c = Command::new(&o.log10);
            c.args([
                "exec", "--json", "--cell", "host", "--mode", "full", "--home",
            ])
            .arg(&home)
            .arg("--workspace")
            .arg(wd)
            .args(["--model", &o.model])
            .arg(prompt);
            offline(&mut c);
            let r = run(&mut c, o.timeout, &mut |_| {})?;
            write_file(&aux.join("stdout.jsonl"), &r.stdout, &o.key_env)?;
            write_file(&aux.join("stderr.txt"), &r.stderr, &o.key_env)?;
            let mut reqs = parse_log10(&r.stdout);
            if let Some(id) = session_of(&r.stdout) {
                let cuts = cut_per_response(&home, &id);
                if cuts.len() == reqs.len() {
                    for (q, c) in reqs.iter_mut().zip(cuts) {
                        q.cut = Some(c);
                    }
                }
            }
            Ok((r, reqs))
        }
        _ => {
            let sess = aux.join("sess");
            // A .cmd shim cannot take a multi-line prompt (Rust refuses newlines in batch arguments):
            // run its node script directly.
            let cli =
                o.pi.parent()
                    .map(|d| d.join("node_modules/@mariozechner/pi-coding-agent/dist/cli.js"))
                    .filter(|p| o.pi.extension().is_some_and(|e| e == "cmd") && p.exists());
            let mut c = match cli {
                Some(js) => {
                    let mut c = Command::new("node");
                    c.arg(js);
                    c
                }
                None => Command::new(&o.pi),
            };
            c.args(["--provider", "or", "--model", &o.model, "--session-dir"])
                .arg(&sess)
                .args(["-p", "--mode", "json", prompt]);
            c.current_dir(wd)
                .env("PI_CODING_AGENT_DIR", o.out.join("pi-agent"))
                .env("PI_OFFLINE", "1")
                .env("PI_TELEMETRY", "0");
            offline(&mut c);
            let r = run(&mut c, o.timeout, &mut |_| {})?;
            let files: Vec<String> = std::fs::read_dir(&sess)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
                .filter_map(|e| std::fs::read_to_string(e.path()).ok())
                .collect();
            Ok((r, parse_pi(&files)))
        }
    }
}

pub fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::remove_dir_all(to).ok();
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for e in std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
        let e = e.map_err(|e| e.to_string())?;
        let t = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &t)?;
        } else {
            std::fs::copy(e.path(), &t).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Folds the attempts of one run into a `Run`: requests and cost add up, wall and CPU add up, peaks
/// take the maximum.
pub fn finish(
    id: (&str, &str, usize),
    solved: bool,
    pass1: bool,
    parts: &[(Ran, Vec<Req>)],
    price: &Price,
) -> Run {
    let reqs: Vec<Req> = parts.iter().flat_map(|(_, r)| r.clone()).collect();
    let wall = parts.iter().map(|(r, _)| r.secs).sum();
    let err = parts.iter().find_map(|(r, q)| {
        if r.timed_out {
            Some("timeout".to_owned())
        } else if q.is_empty() {
            Some(r.stderr.chars().take(300).collect())
        } else {
            None
        }
    });
    let mut m = metrics(id, solved, wall, &reqs, price, err);
    m.pass1 = pass1;
    let sum = |f: &dyn Fn(&Usage) -> Option<f64>| {
        let v: Vec<f64> = parts.iter().filter_map(|(r, _)| f(&r.usage)).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>())
    };
    let max =
        |f: &dyn Fn(&Usage) -> Option<u64>| parts.iter().filter_map(|(r, _)| f(&r.usage)).max();
    m.cpu_secs = sum(&|u| u.cpu_secs).map(|c| (c * 100.0).round() / 100.0);
    m.peak_ws = max(&|u| u.peak_ws);
    m.tree_peak = max(&|u| u.tree_peak);
    m
}

fn one(o: &Opts, h: &str, f: &Fixture, k: usize) -> Result<Run, String> {
    let tag = format!("{}-{h}-r{k}", f.id);
    let wd = o.out.join("work").join(&tag);
    fixtures::materialize(f, &wd)?;
    let aux = o.out.join("aux").join(&tag);
    std::fs::remove_dir_all(&aux).ok();
    let part = launch(o, h, &wd, &aux, f.prompt)?;
    let solved = shell_ok(f.check, &wd, Duration::from_secs(120));
    Ok(finish((h, f.id, k), solved, solved, &[part], &o.price))
}

pub fn execute(o: &Opts) -> Result<Vec<Run>, String> {
    std::fs::create_dir_all(&o.out).map_err(|e| e.to_string())?;
    write_file(
        &o.out.join("pi-agent").join("models.json"),
        &pi_models_json(&o.base_url, &o.model, &o.key_env, &o.price),
        &o.key_env,
    )?;
    write_file(&o.out.join("pi-agent").join("auth.json"), "{}", &o.key_env)?;
    let results = o.out.join("results.jsonl");
    std::fs::write(&results, "").map_err(|e| e.to_string())?;
    let mut runs = Vec::new();
    let mut spent = 0.0;
    for f in &o.tasks {
        for k in 1..=o.runs {
            for h in &o.harnesses {
                if spent > o.budget {
                    return Err(format!("budget exceeded (${spent:.4} > ${})", o.budget));
                }
                let r = one(o, h, f, k)?;
                spent += r.cost;
                append_line(
                    &results,
                    &serde_json::to_string(&r).map_err(|e| e.to_string())?,
                    &o.key_env,
                )?;
                runs.push(r);
            }
        }
    }
    let text = format!(
        "{}{}",
        shell_banner(&o.log10, o.runs),
        summary(&runs, o.calls)
    );
    write_file(&o.out.join("summary.txt"), &text, &o.key_env)?;
    Ok(runs)
}

pub fn main(args: &[String]) -> Result<i32, String> {
    let o = parse(args)?;
    let runs = execute(&o)?;
    let mut out = std::io::stdout().lock();
    write!(
        out,
        "{}{}",
        shell_banner(&o.log10, o.runs),
        summary(&runs, o.calls)
    )
    .map_err(|e| e.to_string())?;
    Ok(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    const L10: &str = r#"{"delta":{"topic":{"session":"s"},"seq":1,"change":{"item":{"seq":1,"entry":{"turn":{"text":"","reasoning":[],"calls":[{"id":"1","tool":"bash","args":"{\"command\":\"ls\"}"}],"usage":{"input":1087,"output":50,"cache_read":0,"cache_write":0,"reasoning":10},"model":"m"}}}}}}
not json
{"delta":{"topic":{"session":"s"},"seq":2,"change":{"item":{"seq":2,"entry":{"turn":{"text":"done","reasoning":[],"calls":[],"usage":{"input":200,"output":30,"cache_read":1000,"cache_write":0,"reasoning":5},"model":"m"}}}}}}
{"turn_done":{"session":"s","outcome":"done"}}"#;
    const PI: &str = r#"{"type":"session"}
{"type":"message","message":{"role":"user","content":[]}}
{"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"x"},{"type":"toolCall","name":"edit","arguments":{"path":"a.py"}}],"usage":{"input":900,"cacheRead":100,"cacheWrite":0,"output":40,"cost":{"total":0.001}}}}"#;

    #[test]
    fn parses_both_harness_formats() {
        let r = parse_log10(L10);
        assert_eq!(r.len(), 2);
        assert_eq!(
            (r[0].input, r[0].reasoning, r[0].calls.len()),
            (1087, Some(10), 1)
        );
        assert_eq!(r[0].calls[0].0, "bash");
        assert_eq!(r[1].cache_read, 1000);
        let p = parse_pi(&[PI.to_owned()]);
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].cache_read, p[0].reasoning), (100, None));
        assert_eq!(
            p[0].calls,
            vec![("edit".to_owned(), "{\"path\":\"a.py\"}".to_owned())]
        );
    }

    #[test]
    fn metrics_follow_the_w8_formula() {
        let m = metrics(
            ("log10", "t1", 1),
            true,
            10.24,
            &parse_log10(L10),
            &Price::W8,
            None,
        );
        assert_eq!(
            (m.requests, m.input, m.cache_read, m.output, m.reasoning),
            (2, 1287, 1000, 80, Some(15))
        );
        assert_eq!(m.first_request_tokens, 1087);
        assert_eq!(m.per_request_input, vec![1087, 1200]);
        let want = (1287.0 * 0.10 + 1000.0 * 0.004 + 80.0 * 0.5) / 1e6;
        assert!((m.cost - want).abs() < 1e-12);
        assert_eq!(m.wall_secs, 10.2);
        assert_eq!(
            metrics(("pi", "t1", 1), false, 1.0, &[], &Price::W8, None).reasoning,
            None
        );
    }

    #[test]
    fn call_distribution() {
        let c = |n: usize| Req {
            calls: vec![("read".into(), String::new()); n],
            ..Req::default()
        };
        let reqs = [c(1), c(3), c(0), c(2)];
        let r = metrics(("log10", "t6", 1), true, 1.0, &reqs, &Price::W8, None);
        let s = call_dist(&[r]);
        let row = s.lines().find(|l| l.starts_with("log10")).unwrap();
        let f: Vec<&str> = row.split_whitespace().collect();
        assert_eq!(&f[1..6], ["1", "1", "1", "1", "50.0"], "{row}");
        assert_eq!(f[6], "1/1");
    }

    #[test]
    fn a_bare_pi_name_is_found_on_path_so_its_script_can_be_found() {
        let d = std::env::temp_dir().join(format!("log10-pi-path-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("pi.cmd"), "").unwrap();
        let path = std::env::join_paths([Path::new("nowhere"), d.as_path()]).unwrap();
        assert_eq!(on_path("pi.cmd", Some(&path)), d.join("pi.cmd"));
        assert_eq!(on_path("gone.cmd", Some(&path)), Path::new("gone.cmd"));
        let given = d.join("x").join("pi.cmd");
        assert_eq!(on_path(given.to_str().unwrap(), Some(&path)), given);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn round_trip_numbers_come_from_the_calls_and_the_session_store() {
        let call = |names: &[&str], cut: usize| Req {
            calls: names
                .iter()
                .map(|n| ((*n).to_owned(), String::new()))
                .collect(),
            cut: Some(cut),
            ..Req::default()
        };
        // read | write+bash (checked) | edit, write, bash (both checked) | edit alone | done
        let reqs = [
            call(&["read"], 0),
            call(&["write", "bash"], 1),
            call(&["edit", "write", "bash"], 0),
            call(&["edit"], 0),
            call(&[], 0),
        ];
        let r = metrics(("log10", "t1", 1), true, 1.0, &reqs, &Price::W8, None);
        assert_eq!(r.cut_results, Some(1));
        let pi = metrics(("pi", "t1", 1), true, 1.0, &reqs, &Price::W8, None);
        assert_eq!(pi.cut_results, None);
        // A log10 run whose cut count was not determined is n/a, not 0.
        let unknown = [Req::default()];
        let u = metrics(("log10", "t1", 1), true, 1.0, &unknown, &Price::W8, None);
        assert_eq!(u.cut_results, None);
        let s = round_trips(&[r, pi]);
        let row = |h: &str| -> Vec<String> {
            let l = s.lines().find(|l| l.starts_with(h)).unwrap();
            l.split_whitespace().skip(1).map(str::to_owned).collect()
        };
        // First change is the second response (one request before it); 3 of 4 changes checked.
        assert_eq!(row("log10"), ["1.0", "1", "75.0"], "{s}");
        assert_eq!(row("pi"), ["1.0", "n/a", "75.0"], "{s}");
        assert_eq!(
            round_trips(&[metrics(
                ("log10", "t", 1),
                false,
                1.0,
                &[],
                &Price::W8,
                None
            )])
            .lines()
            .last()
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>(),
            ["log10", "n/a", "0", "n/a"]
        );
    }

    #[test]
    fn cut_results_are_found_in_a_small_synthetic_session() {
        use log10_proto::{Call, CallId, Json, Outcome, Usage};
        let home = std::env::temp_dir().join(format!("log10-bench-cut-{}", std::process::id()));
        std::fs::remove_dir_all(&home).ok();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let sid = SessionId("s".into());
        rt.block_on(async {
            let store = FsStore::open(home.join("store")).unwrap();
            let turn = |ids: &[&str]| Entry::Turn {
                text: String::new(),
                reasoning: vec![],
                calls: ids
                    .iter()
                    .map(|i| Call {
                        id: CallId((*i).into()),
                        tool: "bash".into(),
                        args: Json("{}".into()),
                    })
                    .collect(),
                usage: Usage::default(),
                model: "m".into(),
            };
            let result = |id: &str, body| Entry::Result {
                call: CallId(id.into()),
                status: Outcome::Ok,
                body,
                display: None,
                labels: Default::default(),
                rules: vec![],
            };
            let cut = store
                .put_blob(
                    format!(
                        "head
[... 9{CUT}full output: x ...]
tail"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let whole = store.put_blob(b"fine").await.unwrap();
            for e in [
                turn(&["a", "b"]),
                result("a", cut),
                result("b", whole),
                turn(&["c"]),
                result("c", cut),
                turn(&[]),
            ] {
                store.append(&sid, &e).await.unwrap();
            }
        });
        assert_eq!(cut_per_response(&home, "s"), [1, 1, 0]);
        let out = r#"{"delta":{"topic":{"session":"s"},"seq":1}}"#;
        assert_eq!(session_of(out).as_deref(), Some("s"));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn summary_table() {
        let runs = vec![
            metrics(
                ("log10", "t1", 1),
                true,
                10.0,
                &parse_log10(L10),
                &Price::W8,
                None,
            ),
            metrics(
                ("pi", "t1", 1),
                false,
                20.0,
                &parse_pi(&[PI.to_owned()]),
                &Price::W8,
                None,
            ),
        ];
        let s = summary(&runs, true);
        assert!(s.lines().next().unwrap().starts_with("task"));
        assert!(s.contains("  1/1 ") || s.contains("1/1"));
        assert!(
            s.contains("TOTAL") && s.contains("n/a") && s.contains("bash(") && s.contains("edit(")
        );
    }

    #[test]
    fn pi_config_and_results_never_hold_the_key() {
        let fake = "sk-or-v1-0123456789abcdef0123456789";
        // The config names the variable; a key that reached any text is redacted on write.
        let cfg = pi_models_json(
            "https://openrouter.ai/api/v1",
            "m/x",
            "OPENROUTER_API_KEY",
            &Price::W8,
        );
        assert!(cfg.contains("OPENROUTER_API_KEY") && !cfg.contains("sk-"));
        let dir = std::env::temp_dir().join(format!("log10-bench-secret-{}", std::process::id()));
        let leaky = metrics(
            ("log10", "t1", 1),
            true,
            1.0,
            &[Req {
                calls: vec![("bash".into(), format!("echo {fake}"))],
                ..Req::default()
            }],
            &Price::W8,
            Some(format!("auth {fake}")),
        );
        let line = serde_json::to_string(&leaky).unwrap();
        append_line(&dir.join("results.jsonl"), &line, "NO_SUCH_VAR_FOR_TEST").unwrap();
        write_file(
            &dir.join("summary.txt"),
            &summary(&[leaky], true),
            "NO_SUCH_VAR_FOR_TEST",
        )
        .unwrap();
        for f in ["results.jsonl", "summary.txt"] {
            let t = std::fs::read_to_string(dir.join(f)).unwrap();
            assert!(!t.contains("sk-"), "{f}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
