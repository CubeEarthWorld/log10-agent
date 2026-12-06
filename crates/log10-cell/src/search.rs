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

/// `.git` and `.log10` below the walk's root: never listed or searched.
fn skip_private(e: &ignore::DirEntry) -> bool {
    e.depth() == 0 || !matches!(e.file_name().to_str(), Some(".git" | ".log10"))
}

/// Files under `base` (or `base` itself), sorted, honouring .gitignore even without a .git dir.
/// Hidden entries (`.github`, `.env.example`) are included; `.git` and `.log10` are not.
fn files(base: &Path, glob: Option<&str>) -> Result<impl Iterator<Item = PathBuf>, String> {
    let mut b = WalkBuilder::new(base);
    b.hidden(false)
        .require_git(false)
        .git_global(false)
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(skip_private);
    // Filter afterwards: as a walker override, a whitelist glob would defeat .gitignore.
    let ov = match glob {
        Some(g) => {
            // Relative to the folder searched; for one file, the folder holding it.
            let at = if base.is_file() {
                base.parent().unwrap_or(base)
            } else {
                base
            };
            // Windows paths use `\`, which a glob would read as an escape.
            let g = if cfg!(windows) {
                g.replace('\\', "/")
            } else {
                g.to_owned()
            };
            let mut o = OverrideBuilder::new(at);
            o.add(&g).map_err(|e| format!("bad glob: {e}"))?;
            Some(o.build().map_err(|e| format!("bad glob: {e}"))?)
        }
        None => None,
    };
    Ok(b.build()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .map(ignore::DirEntry::into_path)
        .filter(move |p| {
            ov.as_ref()
                .is_none_or(|o| o.matched(p, false).is_whitelist())
        }))
}

/// Append matches (and `ctx` lines around them) of one file; `left` is the remaining match budget.
fn grep_file(
    re: &Regex,
    make_label: impl FnOnce() -> String,
    text: &str,
    ctx: usize,
    left: &mut usize,
    out: &mut Vec<String>,
) {
    if ctx == 0 {
        let mut label: Option<String> = None;
        let mut make = Some(make_label);
        for (i, l) in text.lines().enumerate() {
            if *left == 0 {
                break;
            }
            if re.is_match(l) {
                let lbl =
                    label.get_or_insert_with(|| make.take().map_or_else(String::new, |f| f()));
                out.push(format!("{lbl}:{}:{}", i + 1, clip(l, 300)));
                *left -= 1;
            }
        }
        return;
    }
    let lines: Vec<&str> = text.lines().collect();
    let hits: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| re.is_match(l))
        .map(|(i, _)| i)
        .take(*left)
        .collect();
    if hits.is_empty() {
        return;
    }
    let label = make_label();
    *left -= hits.len();
    let mut next = 0; // first line index not yet printed
    for &h in &hits {
        let from = h.saturating_sub(ctx).max(next);
        if next > 0 && from > next {
            out.push("--".into());
        }
        for (k, l) in lines
            .get(from..(h + ctx + 1).min(lines.len()))
            .into_iter()
            .flatten()
            .enumerate()
        {
            let j = from + k;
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

/// Most entries `list` returns. shortcut: a flat directory of more is cut (its count too), raise if `<files>` must count it.
const MAX_LIST: usize = 20_000;
/// Most bytes `list` returns (the consumer keeps 1 KB; the executor refuses lines over 4 MiB).
const MAX_LIST_BYTES: usize = 256 * 1024;

impl Tools {
    /// The first two levels of the workspace for `<env>` (an executor call, not a model tool):
    /// one `name` or `name/` per line, a directory followed by its children as `dir/child`.
    /// Honours .gitignore, leaves out `.git` and `.log10`, siblings by name.
    pub(crate) async fn list(&self) -> Res {
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut b = WalkBuilder::new(&this.root);
            b.hidden(false)
                .require_git(false)
                .git_global(false)
                .max_depth(Some(2))
                .sort_by_file_path(|a, b| a.cmp(b))
                .filter_entry(skip_private);
            let mut used = 0;
            let out: Vec<String> = b
                .build()
                .filter_map(Result::ok)
                .skip(1)
                .take(MAX_LIST)
                .map(|e| {
                    let slash = if e.file_type().is_some_and(|t| t.is_dir()) {
                        "/"
                    } else {
                        ""
                    };
                    format!("{}{slash}", this.rel(e.path()))
                })
                // A newline in a name would forge lines in the host's `<files>` text.
                .filter(|l| !l.chars().any(char::is_control))
                .take_while(|l| {
                    used += l.len() + 1;
                    used <= MAX_LIST_BYTES
                })
                .collect();
            Ok(Output::text(out.join("\n")))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub(crate) async fn grep(&self, a: &Value) -> Res {
        let re = Regex::new(s(a, "pattern")?).map_err(|e| format!("bad regex: {e}"))?;
        let base = self.resolve(opt_s(a, "path").unwrap_or("."))?;
        let ctx = opt_u(a, "context").unwrap_or(0).min(20);
        let glob = opt_s(a, "glob").map(str::to_owned);
        let this = self.clone();
        let body = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            let mut left = MAX_MATCHES;
            let (mut big, mut binary) = (0, 0);
            let mut bytes = Vec::new();
            for f in files(&base, glob.as_deref())? {
                if left == 0 {
                    break;
                }
                let Ok(mut file) = std::fs::File::open(&f) else {
                    big += 1;
                    continue;
                };
                if file.metadata().map_or(true, |m| m.len() > MAX_FILE_BYTES) {
                    big += 1;
                    continue;
                }
                use std::io::Read;
                fn read_head(file: &mut std::fs::File, head: &mut [u8]) -> Option<usize> {
                    let mut len = 0;
                    while len < head.len() {
                        let Some(dst) = head.get_mut(len..) else {
                            break;
                        };
                        match file.read(dst) {
                            Ok(0) => break,
                            Ok(k) => len += k,
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                            Err(_) => return None,
                        }
                    }
                    Some(len)
                }
                let mut head = [0u8; 8192];
                let Some(head_len) = read_head(&mut file, &mut head) else {
                    big += 1;
                    continue;
                };
                let head_slice = head.get(..head_len).unwrap_or_default();
                if head_slice.contains(&0) {
                    binary += 1;
                    continue;
                }
                bytes.clear();
                bytes.extend_from_slice(head_slice);
                if head_len == head.len() && file.read_to_end(&mut bytes).is_err() {
                    big += 1;
                    continue;
                }
                grep_file(
                    &re,
                    || this.rel(&f),
                    &String::from_utf8_lossy(&bytes),
                    ctx,
                    &mut left,
                    &mut out,
                );
            }
            if out.is_empty() {
                out.push("(no matches)".to_owned());
            }
            if left == 0 {
                out.push(format!(
                    "[capped at {MAX_MATCHES} matches; narrow the pattern or path]"
                ));
            }
            if big + binary > 0 {
                out.push(format!(
                    "[skipped {binary} binary and {big} unreadable or over-{} MB files]",
                    MAX_FILE_BYTES / 1_000_000
                ));
            }
            Ok::<_, String>(out.join("\n"))
        })
        .await
        .map_err(|e| e.to_string())??;
        // Same head/tail and spill-to-file shaping as `bash`.
        Ok(Output::text(self.shape("grep", String::new(), body).await))
    }

    pub(crate) async fn glob(&self, a: &Value) -> Res {
        let pat = s(a, "pattern")?.to_owned();
        let base = self.resolve(opt_s(a, "path").unwrap_or("."))?;
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            let mut total = 0usize;
            for f in files(&base, Some(&pat))? {
                total += 1;
                if out.len() < MAX_FILES {
                    out.push(this.rel(&f));
                }
            }
            if total == 0 {
                return Ok(Output::text("(no matches)"));
            }
            if total > MAX_FILES {
                out.push(format!(
                    "[capped at {MAX_FILES} of {total} files; narrow the pattern]"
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
    async fn grep_and_glob_search_hidden_dirs_but_not_git_or_log10() {
        let (d, t) = tools();
        let p = d.path();
        for dir in [".github/workflows", ".git", ".log10/tmp"] {
            fs::create_dir_all(p.join(dir)).expect("d");
        }
        fs::write(p.join(".github/workflows/ci.yml"), "NEEDLE\n").expect("w");
        fs::write(p.join(".git/config"), "NEEDLE\n").expect("w");
        fs::write(p.join(".log10/tmp/x.yml"), "NEEDLE\n").expect("w");
        let o = call(&t, "grep", json!({"pattern": "NEEDLE"})).await.model;
        assert_eq!(o, ".github/workflows/ci.yml:1:NEEDLE");
        let o = call(&t, "glob", json!({"pattern": "*.yml"})).await.model;
        assert_eq!(o, ".github/workflows/ci.yml");
    }

    #[tokio::test]
    async fn grep_reports_skipped_binary_and_big_files() {
        let (d, t) = tools();
        fs::write(d.path().join("b.bin"), b"NEEDLE\0").expect("w");
        let big = fs::File::create(d.path().join("big.txt")).expect("c");
        big.set_len(super::MAX_FILE_BYTES + 1).expect("len");
        let o = call(&t, "grep", json!({"pattern": "NEEDLE"})).await.model;
        assert_eq!(
            o,
            "(no matches)\n[skipped 1 binary and 1 unreadable or over-10 MB files]"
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

    #[tokio::test]
    async fn list_gives_two_levels_without_ignored_git_and_log10() {
        let (d, t) = tools();
        let p = d.path();
        fs::create_dir_all(p.join("src/deep/more")).expect("d");
        fs::create_dir_all(p.join(".git/x")).expect("d");
        fs::create_dir_all(p.join("target/x")).expect("d");
        fs::write(p.join("src/a.rs"), "").expect("w");
        fs::write(p.join("src/deep/b.rs"), "").expect("w");
        fs::write(p.join("b.txt"), "").expect("w");
        fs::write(p.join("ign.rs"), "").expect("w");
        fs::write(p.join(".gitignore"), "ign.rs\ntarget/\n").expect("w");
        // `tools()` made `.log10/tmp`; a scratch file there must not show either.
        fs::write(p.join(".log10/tmp/x"), "").expect("w");
        let o = call(&t, "list", json!({})).await.model;
        assert_eq!(o, ".gitignore\nb.txt\nsrc/\nsrc/a.rs\nsrc/deep/");
    }

    #[tokio::test]
    async fn list_stops_at_its_byte_budget_and_the_cell_keeps_working() {
        let (d, t) = tools();
        for i in 0..1500 {
            fs::write(d.path().join(format!("{i:04}{}", "n".repeat(200))), "").expect("w");
        }
        let o = call(&t, "list", json!({})).await.model;
        assert!(o.len() <= super::MAX_LIST_BYTES, "{}", o.len());
        assert!(o.lines().count() > 1000 && o.lines().count() < 1500);
        assert_eq!(call(&t, "list", json!({})).await.model, o);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn list_skips_names_with_control_characters() {
        let (d, t) = tools();
        fs::write(d.path().join("a\nforged"), "").expect("w");
        fs::write(d.path().join("ok"), "").expect("w");
        assert_eq!(call(&t, "list", json!({})).await.model, "ok");
    }

    /// 10,000 files, all at the two levels the listing reads (the worst case).
    #[tokio::test]
    async fn list_of_ten_thousand_files_is_fast() {
        let (d, t) = tools();
        for i in 0..100 {
            let dir = d.path().join(format!("d{i:03}"));
            fs::create_dir_all(&dir).expect("d");
            for j in 0..100 {
                fs::write(dir.join(format!("f{j}.txt")), "").expect("w");
            }
        }
        let start = std::time::Instant::now();
        let o = call(&t, "list", json!({})).await.model;
        let ms = start.elapsed().as_millis();
        println!("list of 10,000 files: {ms} ms");
        assert_eq!(o.lines().count(), 10_100);
        assert!(ms < 200, "{ms} ms");
    }

    #[tokio::test]
    async fn grep_long_output_is_shaped_and_spilled() {
        let (d, t) = tools();
        fs::write(
            d.path().join("m.txt"),
            format!("{}\n", "x".repeat(250)).repeat(500),
        )
        .expect("w");
        let o = call(&t, "grep", json!({"pattern": "x"})).await.model;
        assert!(o.len() < 49_500, "{}", o.len());
        let path = o
            .split("full output: ")
            .nth(1)
            .and_then(|r| r.split([';', ']']).next())
            .expect("path");
        assert!(path.starts_with(".log10/out/grep-"), "{path}");
        let full = fs::read_to_string(d.path().join(path)).expect("spool");
        assert!(full.len() > 100_000 && full.ends_with("narrow the pattern or path]"));
    }
}
