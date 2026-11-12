//! `grep` and `glob`: gitignore-aware walks.

use crate::files::clip;
use crate::{Output, Res, Tools, opt_s, opt_u, s};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use regex::Regex;
use serde_json::Value;
use std::path::{Path, PathBuf};

const MAX_MATCHES: usize = 500;
const MAX_FILES: usize = 1000;
const MAX_FILE_BYTES: u64 = 10_000_000;

/// Files under `base` (or `base` itself), sorted, honouring .gitignore even without a .git dir.
fn files(base: &Path, glob: Option<&str>) -> Result<Vec<PathBuf>, String> {
    let mut b = WalkBuilder::new(base);
    b.require_git(false)
        .git_global(false)
        .sort_by_file_path(|a, b| a.cmp(b));
    // Filter afterwards: as a walker override, a whitelist glob would defeat .gitignore.
    let ov = match glob {
        Some(g) => {
            let mut o = OverrideBuilder::new(base);
            o.add(g).map_err(|e| format!("bad glob: {e}"))?;
            Some(o.build().map_err(|e| format!("bad glob: {e}"))?)
        }
        None => None,
    };
    Ok(b.build()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .map(ignore::DirEntry::into_path)
        .filter(|p| {
            ov.as_ref()
                .is_none_or(|o| o.matched(p, false).is_whitelist())
        })
        .collect())
}

/// Append matches (and `ctx` lines around them) of one file; `left` is the remaining match budget.
fn grep_file(
    re: &Regex,
    label: &str,
    text: &str,
    ctx: usize,
    left: &mut usize,
    out: &mut Vec<String>,
) {
    let lines: Vec<&str> = text.lines().collect();
    let hits: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| re.is_match(l))
        .map(|(i, _)| i)
        .take(*left)
        .collect();
    *left -= hits.len();
    let mut next = 0; // first line index not yet printed
    for &h in &hits {
        let from = h.saturating_sub(ctx).max(next);
        if ctx > 0 && next > 0 && from > next {
            out.push("--".into());
        }
        for (j, l) in lines.iter().enumerate().take(h + ctx + 1).skip(from) {
            let sep = if hits.binary_search(&j).is_ok() {
                ':'
            } else {
                '-'
            };
            out.push(format!("{label}{sep}{}{sep}{}", j + 1, clip(l, 300)));
        }
        next = next.max(h + ctx + 1);
    }
}

impl Tools {
    pub(crate) async fn grep(&self, a: &Value) -> Res {
        let re = Regex::new(s(a, "pattern")?).map_err(|e| format!("bad regex: {e}"))?;
        let base = self.resolve(opt_s(a, "path").unwrap_or("."))?;
        let ctx = opt_u(a, "context").unwrap_or(0).min(20);
        let glob = opt_s(a, "glob").map(str::to_owned);
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            let mut left = MAX_MATCHES;
            for f in files(&base, glob.as_deref())? {
                if left == 0 {
                    break;
                }
                if std::fs::metadata(&f).map_or(true, |m| m.len() > MAX_FILE_BYTES) {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&f) else {
                    continue;
                };
                if bytes.iter().take(8192).any(|&b| b == 0) {
                    continue;
                }
                grep_file(
                    &re,
                    &this.rel(&f),
                    &String::from_utf8_lossy(&bytes),
                    ctx,
                    &mut left,
                    &mut out,
                );
            }
            if out.is_empty() {
                return Ok(Output::text("(no matches)"));
            }
            if left == 0 {
                out.push(format!(
                    "[capped at {MAX_MATCHES} matches; narrow the pattern or path]"
                ));
            }
            Ok(Output::text(out.join("\n")))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub(crate) async fn glob(&self, a: &Value) -> Res {
        let pat = s(a, "pattern")?.to_owned();
        let base = self.resolve(opt_s(a, "path").unwrap_or("."))?;
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let found = files(&base, Some(&pat))?;
            if found.is_empty() {
                return Ok(Output::text("(no matches)"));
            }
            let mut out: Vec<String> = found.iter().take(MAX_FILES).map(|f| this.rel(f)).collect();
            if found.len() > MAX_FILES {
                out.push(format!(
                    "[capped at {MAX_FILES} of {} files; narrow the pattern]",
                    found.len()
                ));
            }
            Ok(Output::text(out.join("\n")))
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use serde_json::json;
    use std::fs;

    #[tokio::test]
    async fn grep_formats_context_and_respects_gitignore() {
        let (d, t) = tools();
        let p = d.path();
        fs::create_dir_all(p.join("src")).expect("d");
        fs::write(
            p.join("src/a.rs"),
            "one\ntwo\nNEEDLE\nfour\nfive\nsix\nseven\nNEEDLE\n",
        )
        .expect("w");
        fs::write(p.join("skip.log"), "NEEDLE\n").expect("w");
        fs::write(p.join(".gitignore"), "*.log\n").expect("w");
        let o = call(&t, "grep", json!({"pattern": "NEEDLE"})).await.model;
        assert_eq!(o, "src/a.rs:3:NEEDLE\nsrc/a.rs:8:NEEDLE");
        let o = call(
            &t,
            "grep",
            json!({"pattern": "NEEDLE", "context": 1, "glob": "*.rs"}),
        )
        .await
        .model;
        assert_eq!(
            o,
            "src/a.rs-2-two\nsrc/a.rs:3:NEEDLE\nsrc/a.rs-4-four\n--\nsrc/a.rs-7-seven\nsrc/a.rs:8:NEEDLE"
        );
        let o = call(&t, "grep", json!({"pattern": "NEEDLE", "path": "skip.log"}))
            .await
            .model;
        assert_eq!(o, "skip.log:1:NEEDLE", "explicit file is searched");
        assert!(
            call(&t, "grep", json!({"pattern": "("}))
                .await
                .model
                .starts_with("error: bad regex")
        );
    }

    #[tokio::test]
    async fn grep_caps_matches() {
        let (d, t) = tools();
        fs::write(d.path().join("m.txt"), "hit\n".repeat(700)).expect("w");
        let o = call(&t, "grep", json!({"pattern": "hit"})).await.model;
        assert_eq!(o.lines().count(), 501);
        assert!(o.ends_with("[capped at 500 matches; narrow the pattern or path]"));
    }

    #[tokio::test]
    async fn glob_lists_matches_honours_gitignore_and_caps() {
        let (d, t) = tools();
        let p = d.path();
        fs::create_dir_all(p.join("src/deep")).expect("d");
        fs::write(p.join("src/a.rs"), "").expect("w");
        fs::write(p.join("src/deep/b.rs"), "").expect("w");
        fs::write(p.join("src/c.txt"), "").expect("w");
        fs::write(p.join("ign.rs"), "").expect("w");
        fs::write(p.join(".gitignore"), "ign.rs\n").expect("w");
        let o = call(&t, "glob", json!({"pattern": "*.rs"})).await.model;
        assert_eq!(o, "src/a.rs\nsrc/deep/b.rs");
        fs::create_dir_all(p.join("many")).expect("d");
        for i in 0..1100 {
            fs::write(p.join(format!("many/{i}.dat")), "").expect("w");
        }
        let o = call(&t, "glob", json!({"pattern": "*.dat"})).await.model;
        assert_eq!(o.lines().count(), 1001);
        assert!(
            o.ends_with("[capped at 1000 of 1100 files; narrow the pattern]"),
            "{}",
            o.lines().last().unwrap_or("")
        );
    }
}
