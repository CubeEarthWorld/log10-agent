//! `log10-bench rss`: peak memory of a `log10` run against the 10,000,000-byte contract.
//! Windows: `PeakWorkingSetSize` of the child via `GetProcessMemoryInfo` (read again after it
//! exited; the handle stays open). Linux: `VmHWM` from `/proc/<pid>/status`, polled while it runs.

use crate::util::{Args, run};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

/// The main-process RSS contract (`limits::RSS_TARGET_BYTES`).
pub const CONTRACT_BYTES: u64 = 10_000_000;

pub const HELP: &str = "log10-bench rss --bin PATH_TO_LOG10_NEXT [--limit BYTES] [--runs N] [--timeout SECS] [-- ARGS...]\n\n\
Without ARGS it measures `--version` and `exec --dump-request` (no network; the latter needs\nLOG10_PROVIDER and LOG10_MODEL). Prints one line per scenario and a PASS/FAIL line; exit 1 on FAIL.\n";

/// Peak bytes of `child` so far, if the platform can say.
#[cfg(windows)]
#[allow(unsafe_code, reason = "GetProcessMemoryInfo has no std equivalent")]
fn peak(child: &Child) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    // SAFETY: the zeroed struct is plain data and `cb` is its size; the handle is the live child's
    // process handle, owned by `child`, which outlives this call.
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let ok = GetProcessMemoryInfo(child.as_raw_handle(), &mut c, c.cb);
        (ok != 0).then_some(c.PeakWorkingSetSize as u64)
    }
}

#[cfg(target_os = "linux")]
fn peak(child: &Child) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{}/status", child.id())).ok()?;
    let kb: u64 = s
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(kb * 1024)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn peak(_: &Child) -> Option<u64> {
    None
}

/// Runs `bin args` and returns its peak memory (largest value seen).
pub fn measure(bin: &Path, args: &[String], timeout: Duration) -> Result<u64, String> {
    let mut best: Option<u64> = None;
    let mut c = Command::new(bin);
    c.args(args);
    run(&mut c, timeout, &mut |ch| {
        if let Some(p) = peak(ch) {
            best = Some(best.map_or(p, |b| b.max(p)));
        }
    })?;
    best.ok_or_else(|| "peak memory is not available on this platform".into())
}

pub struct Verdict {
    pub lines: Vec<String>,
    pub pass: bool,
}

pub fn verdict(results: &[(String, u64)], limit: u64) -> Verdict {
    let mut lines = Vec::new();
    let mut max = 0;
    for (name, b) in results {
        max = max.max(*b);
        lines.push(format!(
            "{name:<28} {b:>12} B  {:>8.2} MiB  {}",
            *b as f64 / 1_048_576.0,
            if *b <= limit { "ok" } else { "OVER" }
        ));
    }
    let pass = !results.is_empty() && max <= limit;
    lines.push(format!(
        "RSS contract {limit} B: {} (max {max} B)",
        if pass { "PASS" } else { "FAIL" }
    ));
    Verdict { lines, pass }
}

pub fn main(args: &[String]) -> Result<i32, String> {
    let a = Args::parse(args, &[], &["bin", "limit", "runs", "timeout"])?;
    let bin: PathBuf = a.get("bin").ok_or("--bin PATH is required")?.into();
    let limit = a.num("limit", CONTRACT_BYTES)?;
    let runs: usize = a.num("runs", 1)?;
    let timeout = Duration::from_secs(a.num("timeout", 120)?);
    let scenarios: Vec<(String, Vec<String>)> = if a.rest.is_empty() {
        vec![
            ("--version".into(), vec!["--version".into()]),
            (
                "exec --dump-request".into(),
                ["exec", "--dump-request", "--", "hello"]
                    .map(String::from)
                    .to_vec(),
            ),
        ]
    } else {
        vec![(a.rest.join(" "), a.rest.clone())]
    };
    let mut results = Vec::new();
    for (name, argv) in &scenarios {
        let mut worst = 0;
        for _ in 0..runs.max(1) {
            worst = worst.max(measure(&bin, argv, timeout)?);
        }
        results.push((name.clone(), worst));
    }
    let v = verdict(&results, limit);
    let mut out = std::io::stdout().lock();
    for l in &v.lines {
        writeln!(out, "{l}").map_err(|e| e.to_string())?;
    }
    Ok(if v.pass { 0 } else { 1 })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn verdict_lines() {
        let v = verdict(
            &[("a".into(), 7_000_000), ("b".into(), 9_999_999)],
            CONTRACT_BYTES,
        );
        assert!(
            v.pass
                && v.lines.last().unwrap().contains("PASS")
                && v.lines.last().unwrap().contains("9999999")
        );
        let v = verdict(&[("a".into(), 10_000_001)], CONTRACT_BYTES);
        assert!(!v.pass && v.lines.last().unwrap().contains("FAIL") && v.lines[0].contains("OVER"));
        assert!(
            !verdict(&[], CONTRACT_BYTES).pass,
            "nothing measured is not a pass"
        );
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn measures_a_real_child() {
        let (bin, args): (&str, Vec<String>) = if cfg!(windows) {
            ("cmd", vec!["/C".into(), "echo hi".into()])
        } else {
            ("sh", vec!["-c".into(), "echo hi; sleep 0.2".into()])
        };
        let b = measure(Path::new(bin), &args, Duration::from_secs(20)).unwrap();
        assert!(b > 100_000 && b < 500_000_000, "{b}");
    }
}
