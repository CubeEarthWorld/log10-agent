//! `read` and `write`.

use crate::{Output, Res, Tools, opt_u, s};
use serde_json::Value;
use std::borrow::Cow;
use std::path::Path;
use tokio::io::AsyncWriteExt;

const MAX_LINES: usize = 2000;
const MAX_BYTES: usize = 50 * 1024;

pub(crate) fn clip(l: &str, max: usize) -> String {
    match l.get(..l.floor_char_boundary(max)) {
        Some(h) if h.len() < l.len() => format!("{h}…"),
        _ => l.to_owned(),
    }
}

/// Unpredictable per call: `RandomState` keys are random per process and advance per call.
fn nonce() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.finish()
}

/// Write via a fresh temp file in the same directory, then rename over `p`. Neither `p` nor its
/// directory may be a link or junction (renaming would replace the link, not write through it;
/// refusing is clearer), and the temp file is made with `create_new`, so a link planted at the
/// temp name is never followed.
pub(crate) async fn write_atomic(p: &Path, data: &[u8]) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", p.display());
    let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else {
        return Err(format!("{}: not a file path", p.display()));
    };
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    for q in [dir, p] {
        if tokio::fs::symlink_metadata(q)
            .await
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(format!(
                "{} is a link or junction; not writing through it",
                q.display()
            ));
        }
    }
    let tmp = dir.join(format!(
        ".{}.{:016x}.l10tmp",
        name.to_string_lossy(),
        nonce()
    ));
    let mut f = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .await
        .map_err(err)?;
    let wrote = async {
        f.write_all(data).await?;
        f.flush().await
    }
    .await;
    drop(f);
    if let Err(e) = match wrote {
        Ok(()) => tokio::fs::rename(&tmp, p).await,
        Err(e) => Err(e),
    } {
        tokio::fs::remove_file(&tmp).await.ok();
        return Err(err(e));
    }
    Ok(())
}

const MAX_ENTRIES: usize = 200;

/// Short listing for `read` on a directory: sorted names, `/` after directories.
async fn list_dir(p: &Path, shown: &str) -> Res {
    let err = |e: std::io::Error| format!("{shown}: {e}");
    let mut rd = tokio::fs::read_dir(p).await.map_err(err)?;
    let mut names = Vec::new();
    while let Some(e) = rd.next_entry().await.map_err(err)? {
        let dir = e.file_type().await.is_ok_and(|t| t.is_dir());
        let n = e.file_name().to_string_lossy().into_owned();
        names.push(if dir { format!("{n}/") } else { n });
    }
    names.sort();
    let total = names.len();
    names.truncate(MAX_ENTRIES);
    let mut out = names.join("\n");
    if total > MAX_ENTRIES {
        out.push_str(&format!("\n[first {MAX_ENTRIES} of {total} entries]"));
    }
    if out.is_empty() {
        out.push_str("(empty directory)");
    }
    Ok(Output::text(out))
}

impl Tools {
    pub(crate) async fn read(&self, a: &Value) -> Res {
        let shown = s(a, "path")?;
        let p = self.resolve(shown)?;
        if tokio::fs::metadata(&p).await.is_ok_and(|m| m.is_dir()) {
            return list_dir(&p, shown).await;
        }
        let bytes = tokio::fs::read(&p)
            .await
            .map_err(|e| format!("{shown}: {e}"))?;
        let text = String::from_utf8_lossy(&bytes);
        let lossy = matches!(text, Cow::Owned(_));
        let lines: Vec<&str> = text.lines().collect();
        let total = lines.len();
        let start = opt_u(a, "offset").unwrap_or(1).max(1) - 1;
        let limit = opt_u(a, "limit").unwrap_or(MAX_LINES);
        if limit == 0 {
            return Err("limit must be at least 1 (omit it to read up to 2000 lines)".into());
        }
        if total == 0 {
            return Ok(Output::text("(empty file)"));
        }
        if start >= total {
            return Err(format!(
                "offset {} is past the end ({total} lines)",
                start + 1
            ));
        }
        let mut out = String::new();
        let mut n = 0;
        for l in lines.iter().skip(start).take(limit) {
            if out.len() + l.len() + 1 > MAX_BYTES {
                if n == 0 {
                    out.push_str(&clip(l, MAX_BYTES));
                    out.push('\n');
                    n = 1;
                }
                break;
            }
            out.push_str(l);
            out.push('\n');
            n += 1;
        }
        out.pop();
        if start > 0 || start + n < total {
            out.push_str(&format!("\n[lines {}-{} of {total}]", start + 1, start + n));
        }
        if lossy {
            out.insert_str(0, "[not valid UTF-8; invalid bytes shown as U+FFFD]\n");
        }
        Ok(Output::text(out))
    }

    pub(crate) async fn write(&self, a: &Value) -> Res {
        let shown = s(a, "path")?;
        let content = s(a, "content")?;
        write_atomic(&self.resolve(shown)?, content.as_bytes()).await?;
        Ok(Output::text(format!(
            "wrote {shown} ({} bytes)",
            content.len()
        )))
    }
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use serde_json::json;

    fn numbered(n: usize) -> String {
        (1..=n).map(|i| format!("line{i}\n")).collect()
    }

    #[tokio::test]
    async fn read_caps_lines_and_reports_range() {
        let (d, t) = tools();
        std::fs::write(d.path().join("f.txt"), numbered(2500)).expect("w");
        let o = call(&t, "read", json!({"path": "f.txt"})).await.model;
        assert!(
            o.ends_with("[lines 1-2000 of 2500]"),
            "{}",
            o.get(o.len() - 30..).unwrap_or_default()
        );
        let o = call(&t, "read", json!({"path": "f.txt", "offset": 2001}))
            .await
            .model;
        assert!(o.starts_with("line2001\n") && o.ends_with("[lines 2001-2500 of 2500]"));
        let o = call(
            &t,
            "read",
            json!({"path": "f.txt", "offset": 3, "limit": 2}),
        )
        .await
        .model;
        assert_eq!(o, "line3\nline4\n[lines 3-4 of 2500]");
    }

    #[tokio::test]
    async fn read_caps_bytes() {
        let (d, t) = tools();
        let long = format!("{}\n", "x".repeat(99));
        std::fs::write(d.path().join("b.txt"), long.repeat(1000)).expect("w");
        let o = call(&t, "read", json!({"path": "b.txt"})).await.model;
        assert!(o.len() <= 50 * 1024 + 40, "{}", o.len());
        assert!(o.contains("[lines 1-") && o.ends_with("of 1000]"));
    }

    #[tokio::test]
    async fn read_whole_small_file_has_no_footer_and_survives_binary() {
        let (d, t) = tools();
        std::fs::write(d.path().join("s.txt"), "a\nb\n").expect("w");
        assert_eq!(
            call(&t, "read", json!({"path": "s.txt"})).await.model,
            "a\nb"
        );
        std::fs::write(d.path().join("bin"), [b'o', b'k', 0xff, b'\n']).expect("w");
        let o = call(&t, "read", json!({"path": "bin"})).await.model;
        assert!(
            o.starts_with("[not valid UTF-8") && o.contains("ok\u{fffd}"),
            "{o}"
        );
        assert!(
            call(&t, "read", json!({"path": "missing"}))
                .await
                .model
                .starts_with("error:")
        );
    }

    #[tokio::test]
    async fn read_directory_lists_entries_capped() {
        let (d, t) = tools();
        std::fs::create_dir_all(d.path().join("sub")).expect("d");
        std::fs::write(d.path().join("a.txt"), "x").expect("w");
        let o = call(&t, "read", json!({"path": "."})).await.model;
        assert_eq!(o, ".log10/\na.txt\nsub/");
        let big = d.path().join("big");
        std::fs::create_dir_all(&big).expect("d");
        for i in 0..205 {
            std::fs::write(big.join(format!("f{i:03}")), "").expect("w");
        }
        let o = call(&t, "read", json!({"path": "big"})).await.model;
        assert_eq!(o.lines().count(), 201);
        assert!(o.ends_with("[first 200 of 205 entries]"), "{o}");
    }

    /// Finding 1: a link planted at the old, predictable temp name must not redirect a write.
    #[tokio::test]
    async fn write_does_not_follow_a_planted_temp_link() {
        let (d, t) = tools();
        let out = temp();
        let victim = out.path().join("target.txt");
        std::fs::write(&victim, "original").expect("w");
        if !file_link(&victim, &d.path().join(".victim.txt.l10tmp")) {
            return;
        }
        let o = call(&t, "write", json!({"path": "victim.txt", "content": "new"})).await;
        assert_eq!(o.model, "wrote victim.txt (3 bytes)");
        assert_eq!(std::fs::read_to_string(&victim).expect("r"), "original");
        assert_eq!(
            std::fs::read_to_string(d.path().join("victim.txt")).expect("r"),
            "new"
        );
        // A target that is itself a link (even one inside the workspace) is not replaced.
        std::fs::write(d.path().join("real.txt"), "keep").expect("w");
        assert!(file_link(
            &d.path().join("real.txt"),
            &d.path().join("alias.txt")
        ));
        let o = call(&t, "write", json!({"path": "alias.txt", "content": "x"})).await;
        assert!(o.model.contains("link"), "{}", o.model);
    }

    #[tokio::test]
    async fn read_limit_zero_is_an_error() {
        let (d, t) = tools();
        std::fs::write(d.path().join("a.txt"), "1\n2\n3\n").expect("w");
        let o = call(&t, "read", json!({"path": "a.txt", "limit": 0})).await;
        assert!(
            o.model.starts_with("error: limit must be at least 1"),
            "{}",
            o.model
        );
    }

    #[tokio::test]
    async fn write_creates_dirs_and_replaces_atomically() {
        let (d, t) = tools();
        let o = call(&t, "write", json!({"path": "a/b/c.txt", "content": "one"})).await;
        assert_eq!(o.model, "wrote a/b/c.txt (3 bytes)");
        call(&t, "write", json!({"path": "a/b/c.txt", "content": "two"})).await;
        let dir = d.path().join("a/b");
        assert_eq!(
            std::fs::read_to_string(dir.join("c.txt")).expect("r"),
            "two"
        );
        assert_eq!(
            std::fs::read_dir(dir).expect("rd").count(),
            1,
            "temp file left behind"
        );
    }
}
