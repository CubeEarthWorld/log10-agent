//! log10 benchmarks, one binary: tool search among many tools (`run`), the log10-vs-pi coding
//! comparison (`coding`) and peak memory (`rss`). See spec/workplan.md W8, W16, W18.

mod agent;
mod catalogs;
mod coding;
mod fixtures;
mod perf;
mod polyglot;
mod report;
mod rss;
mod run;
mod score;
mod scripted;
mod tasks;
mod util;
mod world;

use std::io::Write;
use std::process::ExitCode;

const HELP: &str = "log10-bench: benchmarks for log10\n\nSUBCOMMANDS\n  run     find and call the right tool among 30/300/1000 (tool search); --scripted for an offline self-test\n  coding  log10 vs pi on five coding fixtures (W8)\n  polyglot  Aider polyglot subset (python, rust, javascript) per harness\n  rss     peak memory of a log10 run vs the 10,000,000 B contract\n\nWINDOWS SETUP\n  Before measuring with target\\release\\log10.exe, copy m0\\tools\\bin to target\\release\\tools\n  (so brush.exe is next to log10.exe and the cell shell is bash, not cmd.exe).\n\nlog10-bench <subcommand> --help for options\n";

/// `--scripted` alone means `--scripted follow`.
fn scripted_default(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, a) in args.iter().enumerate() {
        out.push(a.clone());
        if a == "--scripted" && args.get(i + 1).is_none_or(|n| n.starts_with("--")) {
            out.push("follow".into());
        }
    }
    out
}

fn dispatch(args: &[String]) -> Result<i32, String> {
    let (cmd, rest) = args
        .split_first()
        .ok_or("missing subcommand (try --help)")?;
    let help = rest.iter().any(|a| a == "--help" || a == "-h");
    let say = |s: &str| {
        writeln!(std::io::stdout(), "{s}")
            .map(|()| 0)
            .map_err(|e| e.to_string())
    };
    match cmd.as_str() {
        "--help" | "-h" | "help" => say(HELP),
        "run" if help => say(run::HELP),
        "coding" if help => say(coding::HELP),
        "polyglot" if help => say(polyglot::HELP),
        "rss" if help => say(rss::HELP),
        "perf" if help => say(perf::HELP),
        "run" => run::main(&scripted_default(rest)),
        "coding" => coding::main(rest),
        "polyglot" => polyglot::main(rest),
        "rss" => rss::main(rest),
        "perf" => perf::main(rest),
        c => Err(format!("unknown subcommand `{c}` (try --help)")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args) {
        Ok(c) => ExitCode::from(u8::try_from(c).unwrap_or(1)),
        Err(e) => {
            writeln!(std::io::stderr(), "log10-bench: {e}").ok();
            ExitCode::from(2)
        }
    }
}
