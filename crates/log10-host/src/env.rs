//! The `<env>` facts that open a session (design §3.13). AGENTS.md is the `instructions`
//! extension's, not the Host's.

use log10_proto::{Approver, Mode};
use std::path::Path;

/// The Host's rule for the calls of one response; the same bytes in every session (cached prefix).
pub const CALLS: &str = "<calls>One response may hold many calls. Calls that touch the same thing run in the order you wrote them (a shell command touches everything in the workspace); the rest run at once. A failed call does not stop the ones after it.</calls>";

/// A value's name as the settings files write it (`read_only`, `none`).
pub fn word<T: serde::Serialize>(t: &T) -> String {
    match serde_json::to_value(t) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}

/// What the session may do, for `<env>`: its mode, who answers confirmations, the network, and
/// any commands on `PATH` that an `os` cell cannot read.
pub fn state(mode: Mode, approver: Approver) -> String {
    state_with_missing(mode, approver, &[])
}

pub fn state_for(mode: Mode, approver: Approver, home: &Path, cell: &str) -> String {
    let missing = if cell == "os" {
        log10_cell::unavailable_commands(home, &std::env::var_os("PATH").unwrap_or_default())
    } else {
        Vec::new()
    };
    state_with_missing(mode, approver, &missing)
}

fn state_with_missing(mode: Mode, approver: Approver, missing: &[String]) -> String {
    let net = match (mode, approver) {
        (Mode::Full, _) => "open",
        (_, Approver::None) => "only hosts a rule allows",
        _ => "each new host asks",
    };
    let gloss = if mode == Mode::ReadOnly {
        " (changes are refused)"
    } else {
        ""
    };
    let mut s = format!(
        "mode={}{gloss}; approver={}; net={net}",
        word(&mode),
        word(&approver)
    );
    if !missing.is_empty() {
        // The list is every PATH command the cell cannot run, often hundreds of desktop apps:
        // as many as fit, then a count, so `<env>` stays small.
        // Well-known runtimes first: those are what a model will try to run.
        let rank = |m: &String| !RUNTIMES.contains(&m.as_str());
        let mut sorted: Vec<&String> = missing.iter().collect();
        sorted.sort_by_key(|m| rank(m));
        let mut shown = Vec::new();
        let mut used = 0;
        for m in sorted {
            used += m.len() + 1;
            if used > MISSING_BUDGET {
                break;
            }
            shown.push(m.as_str());
        }
        s.push_str("; missing=");
        s.push_str(&shown.join(","));
        if shown.len() < missing.len() {
            let left = missing.len() - shown.len();
            s.push_str(&format!(" (+{left} more: log10 doctor lists them)"));
        }
    }
    s
}

/// Most bytes of `missing=` names in `<env>`.
const MISSING_BUDGET: usize = 200;

/// Commands a model reaches for first; listed before the rest when they are missing.
const RUNTIMES: &[&str] = &[
    "python", "python3", "py", "pip", "uv", "node", "npm", "npx", "deno", "bun", "cargo", "rustc",
    "go", "java", "dotnet", "ruby", "perl", "php", "gcc", "clang", "cmake", "make", "git", "rg",
];

/// ~300 bytes of facts. `cell` names the cell kind (`os`, `none`, `host`); `state` is [`state`].
pub fn env_text(workspace: &Path, cell: &str, state: &str) -> String {
    let git = std::fs::read_to_string(workspace.join(".git").join("HEAD")).map_or_else(
        |_| "none".to_owned(),
        |h| match h.trim().strip_prefix("ref: refs/heads/") {
            Some(b) => b.to_owned(),
            None => h.trim().chars().take(8).collect(),
        },
    );
    // The shell the executor actually runs, not the one this machine would pick.
    let shell = log10_cell::Shell::for_cell(cell == "os").name();
    format!(
        "<env>cwd={}; os={}; shell={shell}; date={}; git={git}; cell={cell}; {state}</env>",
        workspace.display(),
        std::env::consts::OS,
        utc_stamp(std::time::SystemTime::now()),
    )
}

/// `2026-11-20T05:32:05Z`: the instant, in UTC. shortcut: no local offset (`Z` states the zone),
/// add `Win32_System_Time` to the cell when `<env>` must name the Operator's own clock.
fn utc_stamp(t: std::time::SystemTime) -> String {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (y, m, d) = civil(i64::try_from(secs / 86_400).unwrap_or(0));
    let sod = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        sod / 3600,
        sod % 3600 / 60,
        sod % 60
    )
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::testutil::tmp;

    #[test]
    fn utc_stamp_is_civil() {
        use std::time::{Duration, UNIX_EPOCH};
        assert_eq!(utc_stamp(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        assert_eq!(
            utc_stamp(UNIX_EPOCH + Duration::from_secs(1_794_441_600)),
            "2026-11-12T00:00:00Z"
        );
        assert_eq!(
            utc_stamp(UNIX_EPOCH + Duration::from_secs(1_794_441_600 + 3_723)),
            "2026-11-12T01:02:03Z"
        );
    }

    #[test]
    fn env_text_has_the_facts() {
        let ws = tmp("env");
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::write(ws.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let t = env_text(&ws, "none", &state(Mode::ReadOnly, Approver::None));
        assert!(
            t.contains("git=main") && t.contains("cell=none") && t.len() < 500,
            "{t}"
        );
        let date = t
            .split("date=")
            .nth(1)
            .and_then(|r| r.split(';').next())
            .unwrap();
        assert!(date.ends_with('Z') && date.contains('T'), "{date}");
        assert!(
            t.contains("mode=read_only (changes are refused); approver=none; net=only hosts"),
            "{t}"
        );
        assert_eq!(
            state(Mode::Full, Approver::Human),
            "mode=full; approver=human; net=open"
        );
        assert!(t.contains(ws.to_string_lossy().as_ref()));
        assert!(t.contains(&format!(
            "shell={}",
            log10_cell::Shell::for_cell(false).name()
        )));
        let os_env = env_text(&ws, "os", "");
        assert!(os_env.contains(&format!(
            "shell={}",
            log10_cell::Shell::for_cell(true).name()
        )));
        assert_eq!(
            state_with_missing(Mode::Full, Approver::None, &["node".into(), "npm".into()]),
            "mode=full; approver=none; net=open; missing=node,npm"
        );
        let mut many: Vec<String> = (0..300).map(|i| format!("app{i:03}")).collect();
        many.push("python".into());
        let s = state_with_missing(Mode::Full, Approver::None, &many);
        assert!(
            s.len() < 300 && s.ends_with("more: log10 doctor lists them)"),
            "{s}"
        );
        assert!(s.contains("missing=python,app000"), "{s}");
    }
}
