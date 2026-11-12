//! The `<env>` text that opens a session (design §3.4).

use std::path::Path;

const AGENTS_MAX: usize = 16 * 1024;

/// `<env>` facts (design §3.4), ~200 B, followed by AGENTS.md (cap 16 KB) when present.
pub fn env_text(workspace: &Path, net: &str, sandbox: &str) -> String {
    let git = std::fs::read_to_string(workspace.join(".git").join("HEAD")).map_or_else(
        |_| "none".to_owned(),
        |h| match h.trim().strip_prefix("ref: refs/heads/") {
            Some(b) => b.to_owned(),
            None => h.trim().chars().take(8).collect(),
        },
    );
    let shell = log10_cell::Shell::detect().name();
    let mut t = format!(
        "<env>cwd={}; os={}; shell={shell}; date={}; git={git}; net={net}; sandbox={sandbox}</env>",
        workspace.display(),
        std::env::consts::OS,
        utc_date(std::time::SystemTime::now()),
    );
    if let Ok(b) = std::fs::read(workspace.join("AGENTS.md")) {
        let cut = b.get(..AGENTS_MAX).unwrap_or(&b);
        t.push('\n');
        t.push_str(&String::from_utf8_lossy(cut));
    }
    t
}

fn utc_date(t: std::time::SystemTime) -> String {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let z = i64::try_from(secs / 86_400).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::tmp;

    #[test]
    fn utc_date_is_civil() {
        use std::time::{Duration, UNIX_EPOCH};
        assert_eq!(utc_date(UNIX_EPOCH), "1970-01-01");
        assert_eq!(
            utc_date(UNIX_EPOCH + Duration::from_secs(1_794_441_600)),
            "2026-11-12"
        );
    }

    #[test]
    fn env_text_has_the_facts_and_caps_agents_md() {
        let ws = tmp("env");
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::write(ws.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(ws.join("AGENTS.md"), "x".repeat(40_000)).unwrap();
        let t = env_text(&ws, "none", "none");
        let (env, agents) = t.split_once('\n').unwrap();
        assert!(
            env.contains("git=main") && env.contains("net=none") && env.len() < 400,
            "{env}"
        );
        assert_eq!(agents.len(), AGENTS_MAX);
        assert!(env.contains(ws.to_string_lossy().as_ref()));
        let shell = format!("shell={};", log10_cell::Shell::detect().name());
        assert!(env.contains(&shell), "{env}");
    }
}
