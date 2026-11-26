//! `read` and `write`.

use crate::{Output, Res, Tools, opt_u, s};
use serde_json::Value;
use std::borrow::Cow;
use std::path::Path;
use tokio::io::AsyncWriteExt;

const MAX_LINES: usize = 2000;
const MAX_BYTES: usize = 50 * 1024;
/// Bytes of one line `read` keeps: past `MAX_BYTES`, so a longer line is known to be cut.
const KEEP_LINE: usize = MAX_BYTES + 4;

/// Reads one line, keeping at most `keep` bytes of it in `buf` and consuming the rest.
/// Returns the bytes consumed and whether the line ended with `\n`.
fn read_line_capped(
    r: &mut impl std::io::BufRead,
    buf: &mut Vec<u8>,
    keep: usize,
) -> std::io::Result<(usize, bool)> {
    let mut n = 0;
    loop {
        let chunk = match r.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok((n, false));
        }
        let (take, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        let room = keep.saturating_sub(buf.len()).min(take);
        buf.extend_from_slice(chunk.get(..room).unwrap_or_default());
        r.consume(take);
        n += take;
        if done {
            return Ok((n, true));
        }
    }
}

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
/// temp name is never followed. An existing file keeps its permissions; a read-only one is
/// refused. On Windows, a file another program holds open (no delete sharing) is rewritten in
/// place, not atomically, rather than failing.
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
    // The replacement keeps the old file's permissions (a script's executable bit); a read-only
    // file is refused on every OS (a rename would replace it on Unix and fail on Windows).
    let old = tokio::fs::metadata(p).await.ok().filter(|m| m.is_file());
    if old.as_ref().is_some_and(|m| m.permissions().readonly()) {
        return Err(format!("{} is read-only; not changing it", p.display()));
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
        f.flush().await?;
        if let Some(m) = &old {
            f.set_permissions(m.permissions()).await?;
        }
        Ok(())
    }
    .await;
    drop(f);
    let r = match wrote {
        Ok(()) => match tokio::fs::rename(&tmp, p).await {
            // Windows: a program holding `p` open without delete sharing (any C runtime `fopen`)
            // blocks the rename but not a write; replace the bytes in place instead.
            Err(e)
                if cfg!(windows)
                    && old.is_some()
                    && e.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                tokio::fs::write(p, data).await
            }
            r => r,
        },
        Err(e) => Err(e),
    };
    tokio::fs::remove_file(&tmp).await.ok();
    r.map_err(err)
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

/// The largest image or PDF `read` attaches: its base64 must fit one reply line (`exec::MAX_LINE`).
pub const ATTACH_MAX: u64 = 3_000_000;

/// The media type of an image or a PDF by its first bytes (never by the file's name).
fn sniff(h: &[u8]) -> Option<&'static str> {
    if h.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if h.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if h.starts_with(b"GIF87a") || h.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if h.starts_with(b"RIFF") && h.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if h.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else {
        None
    }
}

/// Width and height where the header gives them cheaply (PNG, GIF, JPEG).
fn dimensions(media: &str, b: &[u8]) -> Option<(u32, u32)> {
    let be = |i: usize| {
        b.get(i..i + 4)
            .and_then(|x| x.try_into().ok())
            .map(u32::from_be_bytes)
    };
    let le = |i: usize| {
        b.get(i..i + 2)
            .and_then(|x| x.try_into().ok())
            .map(|x| u32::from(u16::from_le_bytes(x)))
    };
    match media {
        "image/png" => Some((be(16)?, be(20)?)),
        "image/gif" => Some((le(6)?, le(8)?)),
        "image/jpeg" => {
            let mut i = 2;
            while i + 9 < b.len() {
                if *b.get(i)? != 0xff {
                    return None;
                }
                let m = *b.get(i + 1)?;
                let len = usize::from(*b.get(i + 2)?) << 8 | usize::from(*b.get(i + 3)?);
                if matches!(m, 0xc0..=0xcf) && !matches!(m, 0xc4 | 0xc8 | 0xcc) {
                    let h = u32::from(*b.get(i + 5)?) << 8 | u32::from(*b.get(i + 6)?);
                    let w = u32::from(*b.get(i + 7)?) << 8 | u32::from(*b.get(i + 8)?);
                    return Some((w, h));
                }
                i += 2 + len;
            }
            None
        }
        _ => None,
    }
}

/// An image or a PDF is a file for the model's eyes, not text: it comes back as an attachment
/// (the Host sends it to a model that reads the type, else says it is not shown) and one line.
fn binary(file: &mut std::fs::File, shown: &str, media: &'static str) -> Res {
    use std::io::Read;
    let size = file.metadata().map_err(|e| format!("{shown}: {e}"))?.len();
    if size > ATTACH_MAX {
        return Ok(Output::text(format!(
            "{shown}: {media}, {size} bytes: over the {ATTACH_MAX} bytes that can be shown to a model; not attached"
        )));
    }
    std::io::Seek::rewind(file).map_err(|e| format!("{shown}: {e}"))?;
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(ATTACH_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{shown}: {e}"))?;
    let dims = dimensions(media, &bytes).map_or(String::new(), |(w, h)| format!(", {w}x{h}"));
    let line = format!("{shown}: {media}{dims}, {} bytes (attached)", bytes.len());
    Ok(Output {
        attachments: vec![(media.to_owned(), bytes)],
        ..Output::text(line)
    })
}

impl Tools {
    pub(crate) async fn read(&self, a: &Value) -> Res {
        let shown = s(a, "path")?;
        let p = self.resolve(shown)?;
        if tokio::fs::metadata(&p).await.is_ok_and(|m| m.is_dir()) {
            return list_dir(&p, shown).await;
        }
        let start = opt_u(a, "offset").unwrap_or(1).max(1) - 1;
        let limit = opt_u(a, "limit").unwrap_or(MAX_LINES);
        if limit == 0 {
            return Err("limit must be at least 1 (omit it to read up to 2000 lines)".into());
        }
        let shown = shown.to_owned();
        tokio::task::spawn_blocking(move || -> Res {
            use std::io::{BufReader, Read};
            let mut file = std::fs::File::open(&p).map_err(|e| format!("{shown}: {e}"))?;
            let mut head = [0u8; 16];
            let got = file.read(&mut head).map_err(|e| format!("{shown}: {e}"))?;
            if let Some(media) = head.get(..got).and_then(sniff) {
                return binary(&mut file, &shown, media);
            }
            std::io::Seek::rewind(&mut file).map_err(|e| format!("{shown}: {e}"))?;
            let mut reader = BufReader::with_capacity(64 * 1024, file);
            let mut buf = Vec::new();
            let mut total = 0usize;
            let mut out = String::new();
            let mut n = 0usize;
            let mut lossy = false;
            let mut full = false;
            loop {
                buf.clear();
                let wanted = total >= start && n < limit && !full;
                // A line of gigabytes (a binary or minified file) must not be held whole.
                let (read, mut last_was_nl) =
                    read_line_capped(&mut reader, &mut buf, if wanted { KEEP_LINE } else { 0 })
                        .map_err(|e| format!("{shown}: {e}"))?;
                if read == 0 {
                    break;
                }
                let cut = buf.len() < read;
                let idx = total;
                total += 1;
                if wanted {
                    let raw = buf.strip_suffix(b"\n").unwrap_or(&buf);
                    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
                    let l = match std::str::from_utf8(raw) {
                        Ok(s) => Cow::Borrowed(s),
                        // Kept part ends inside a character: drop that partial character.
                        Err(e) if cut && e.error_len().is_none() => Cow::Borrowed(
                            std::str::from_utf8(raw.get(..e.valid_up_to()).unwrap_or_default())
                                .unwrap_or_default(),
                        ),
                        Err(_) => {
                            lossy = true;
                            String::from_utf8_lossy(raw)
                        }
                    };
                    if out.len() + l.len() + 1 > MAX_BYTES {
                        if n == 0 {
                            out.push_str(&clip(&l, MAX_BYTES));
                            out.push('\n');
                            n = 1;
                        }
                        full = true;
                    } else {
                        out.push_str(&l);
                        out.push('\n');
                        n += 1;
                    }
                }
                if full || (idx >= start && n >= limit) {
                    let mut rest_buf = [0u8; 65_536];
                    let mut saw_any = false;
                    let mut nl = 0usize;
                    loop {
                        let k = reader
                            .read(&mut rest_buf)
                            .map_err(|e| format!("{shown}: {e}"))?;
                        if k == 0 {
                            break;
                        }
                        saw_any = true;
                        if let Some(slice) = rest_buf.get(..k) {
                            nl += slice.iter().filter(|&&b| b == b'\n').count();
                            last_was_nl = slice.last() == Some(&b'\n');
                        }
                    }
                    total += nl + usize::from(saw_any && !last_was_nl);
                    break;
                }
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
            out.pop();
            if start > 0 || start + n < total {
                out.push_str(&format!("\n[lines {}-{} of {total}]", start + 1, start + n));
            }
            if lossy {
                out.insert_str(0, "[not valid UTF-8; invalid bytes shown as U+FFFD]\n");
            }
            Ok(Output::text(out))
        })
        .await
        .map_err(|e| e.to_string())?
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

    /// An 8x4 PNG header (enough for the sniff and the size).
    fn png() -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        b.extend([0, 0, 0, 8, 0, 0, 0, 4, 8, 6, 0, 0, 0]);
        b
    }

    #[tokio::test]
    async fn read_returns_an_image_by_its_bytes_not_its_name() {
        let (d, t) = tools();
        std::fs::write(d.path().join("shot.dat"), png()).expect("w");
        let o = call(&t, "read", json!({"path": "shot.dat"})).await;
        assert_eq!(o.attachments, vec![("image/png".to_owned(), png())]);
        assert!(
            o.model.contains("image/png, 8x4") && !o.model.contains('\u{fffd}'),
            "{}",
            o.model
        );
        // The reply line carries the file and the client parses it back.
        let line = crate::exec::reply(7, &o);
        let mut v: serde_json::Value = serde_json::from_str(&line).expect("json");
        assert_eq!(crate::exec::parse_reply_val(&mut v), Some((7, o)));
        // A text file named .png is text.
        std::fs::write(d.path().join("t.png"), "hello\n").expect("w");
        let o = call(&t, "read", json!({"path": "t.png"})).await;
        assert!(o.attachments.is_empty() && o.model == "hello");
    }

    #[tokio::test]
    async fn read_attaches_a_pdf_and_refuses_one_that_is_too_big() {
        let (d, t) = tools();
        std::fs::write(d.path().join("a.pdf"), b"%PDF-1.7\n1 0 obj").expect("w");
        let o = call(&t, "read", json!({"path": "a.pdf"})).await;
        assert_eq!(o.attachments.len(), 1);
        assert_eq!(o.attachments[0].0, "application/pdf");
        let mut big = png();
        big.resize(crate::files::ATTACH_MAX as usize + 1, 0);
        std::fs::write(d.path().join("big.png"), big).expect("w");
        let o = call(&t, "read", json!({"path": "big.png"})).await;
        assert!(
            o.attachments.is_empty() && o.model.contains("not attached"),
            "{}",
            o.model
        );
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

    #[tokio::test]
    #[ignore]
    async fn perf_bench() {
        use std::hint::black_box;
        use std::io::Write;
        use std::time::Instant;
        let (d, t) = tools();
        let line = "abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz0123456789\n";
        let mut big = String::with_capacity(10 * 1024 * 1024);
        while big.len() < 10 * 1024 * 1024 {
            big.push_str(line);
        }
        std::fs::write(d.path().join("big.txt"), &big).ok();
        let t0 = Instant::now();
        for _ in 0..10 {
            let o = call(&t, "read", json!({"path": "big.txt", "limit": 50})).await;
            black_box(o.model.len());
        }
        let read_us = t0.elapsed().as_micros();
        for i in 0..300 {
            std::fs::write(d.path().join(format!("f{i}.txt")), "alpha\nneedle\nbeta\n").ok();
        }
        let t1 = Instant::now();
        for _ in 0..10 {
            let o = call(&t, "grep", json!({"pattern": "needle"})).await;
            black_box(o.model.len());
        }
        let grep_us = t1.elapsed().as_micros();
        let mut out = std::io::stdout().lock();
        writeln!(out, "cell_read_10mb_limit50 (10x)       {read_us:>8} us").ok();
        writeln!(out, "cell_grep_300_files (10x)          {grep_us:>8} us").ok();
    }
}
