//! U7 (design §12): catalog parity, placeholder substitution, `fmt_bytes`, and a scanner that
//! rejects hard-coded text inside `rsx!` blocks of `src/screens/*.rs`. `catalogs()` is extended by
//! U6.5 with the per-screen catalogs, so every catalog is checked by the same rules.
#![allow(dead_code)]
use crate::link::error_text;
use crate::screens::base_text;
use crate::text::{Lang, Msg, fmt_bytes, tf};

/// Every catalog that must pass the parity tests; U6.5 extends it with the screen catalogs.
pub(crate) fn catalogs() -> Vec<&'static [Msg]> {
    vec![
        crate::text::ALL,
        base_text::ALL,
        error_text::ALL,
        crate::screens::settings_text::ALL,
        crate::screens::project_text::ALL,
        crate::screens::session_text::ALL,
        crate::screens::dialogs_text::ALL,
        crate::screens::command_text::ALL,
        crate::screens::palette_text::ALL,
        crate::screens::work_text::ALL,
    ]
}

/// The `{name}` placeholders of `text`, in order.
fn placeholders(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        match rest[open + 1..].find('}') {
            Some(close) => {
                let name = &rest[open + 1..open + 1 + close];
                if !name.is_empty() {
                    out.push(name);
                }
                rest = &rest[open + 1 + close + 1..];
            }
            None => break,
        }
    }
    out
}

#[test]
fn catalog_texts_are_non_empty_and_placeholders_match_args() {
    for catalog in catalogs() {
        for msg in catalog {
            assert!(!msg.ja.is_empty(), "empty Japanese text: {msg:?}");
            assert!(!msg.en.is_empty(), "empty English text: {msg:?}");
            let mut ja = placeholders(msg.ja);
            let mut en = placeholders(msg.en);
            ja.sort_unstable();
            en.sort_unstable();
            let mut args: Vec<&str> = msg.args.to_vec();
            args.sort_unstable();
            assert_eq!(ja, en, "ja/en placeholders differ: {msg:?}");
            assert_eq!(ja, args, "placeholders and args differ: {msg:?}");
        }
    }
}

#[test]
fn tf_replaces_every_placeholder() {
    for catalog in catalogs() {
        for msg in catalog {
            let args: Vec<(&str, &str)> = msg.args.iter().map(|name| (*name, "value")).collect();
            for lang in [Lang::Ja, Lang::En] {
                let out = tf(lang, *msg, &args);
                assert!(
                    !out.contains('{'),
                    "unreplaced placeholder in {msg:?}: {out}"
                );
                if !msg.args.is_empty() {
                    assert!(out.contains("value"), "no substitution in {msg:?}: {out}");
                }
            }
        }
    }
}

#[test]
fn bytes_are_formatted_in_both_languages() {
    for lang in [Lang::Ja, Lang::En] {
        assert_eq!(fmt_bytes(lang, 0), "0 B");
        assert_eq!(fmt_bytes(lang, 1536), "1.5 KiB");
        assert_eq!(fmt_bytes(lang, 131072), "128 KiB");
    }
}

#[test]
fn screens_have_no_hard_coded_text_in_rsx() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("screens");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .expect("read src/screens")
        .filter_map(|entry| {
            let path = entry.expect("dir entry").path();
            (path.extension().and_then(|e| e.to_str()) == Some("rs")).then_some(path)
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no screen sources to scan");
    let mut found = Vec::new();
    for path in &files {
        let source = std::fs::read_to_string(path).expect("read screen source");
        for (offset, literal) in rsx_literals_with_text(&source) {
            found.push(format!(
                "{}: {literal:?} at byte {offset}",
                path.file_name().expect("file name").to_string_lossy()
            ));
        }
    }
    assert!(
        found.is_empty(),
        "hard-coded text in rsx!; use a catalog key:\n{}",
        found.join("\n")
    );
}

// ---------------------------------------------------------------- rsx! text scanner

/// Every string literal inside an `rsx!{…}` block of `source` that carries text: `(offset, text)`.
fn rsx_literals_with_text(source: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(found) = source[at..].find("rsx!") {
        let open = at + found + 4;
        let Some(body) = source[open..].find('{').map(|offset| open + offset) else {
            break;
        };
        let Some(close) = matching_brace(source, body) else {
            break;
        };
        scan_rsx(&source[body + 1..close], body + 1, &mut out);
        at = close + 1;
    }
    out
}

/// The index of the `}` matching the `{` at `open` (strings, chars and comments skipped).
fn matching_brace(source: &str, open: usize) -> Option<usize> {
    let b = source.as_bytes();
    let mut i = open;
    let mut depth = 0i32;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
            }
            b'"' => {
                i = end_of_string(b, i);
            }
            b'\'' => {
                i = end_of_char(b, i);
            }
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some(i - 1);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Flag literals in one `rsx!` body; a literal is fine when it has no letters, is a `{…}`
/// interpolation, or is the value of `class`/`id`/`role`/`data-*`/`aria-*` (structural, not text).
fn scan_rsx(body: &str, base: usize, out: &mut Vec<(usize, String)>) {
    let b = body.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut structural: Option<usize> = None;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
            }
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                if structural == Some(depth) {
                    structural = None;
                }
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b',' => {
                if structural == Some(depth) {
                    structural = None;
                }
                i += 1;
            }
            b'"' => {
                let end = end_of_string(b, i);
                let text = string_text(body, b, i, end);
                if name_colon(body, end) {
                    if is_allowed_attr(text) && in_attr_position(body, i) {
                        structural = Some(depth);
                    }
                } else if structural.is_none() && !is_plain(text) {
                    out.push((base + i, text.to_string()));
                }
                i = end;
            }
            b'\'' => {
                i = end_of_char(b, i);
            }
            c if is_ident_byte(c) && !c.is_ascii_digit() => {
                let end = ident_end(b, i);
                let name = &body[i..end];
                if name_colon(body, end) && is_allowed_attr(name) && in_attr_position(body, i) {
                    structural = Some(depth);
                }
                i = end;
            }
            _ => i += 1,
        }
    }
}

fn is_allowed_attr(name: &str) -> bool {
    matches!(name, "class" | "id" | "role" | "type")
        || name.starts_with("data-")
        || name.starts_with("aria-")
}

/// Text that needs no catalog key: after removing every `{…}` group no letter remains.
fn is_plain(text: &str) -> bool {
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open + 1..].find('}') else {
            return false;
        };
        rest = &rest[open + 1 + close + 1..];
    }
    !rest.chars().any(char::is_alphabetic)
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}
fn ident_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && is_ident_byte(b[i]) {
        i += 1;
    }
    i
}
fn end_of_string(b: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    b.len()
}
/// A char literal (`'x'`, `'\n'`) is skipped whole; anything else after `'` is a lifetime.
fn end_of_char(b: &[u8], i: usize) -> usize {
    if b.get(i + 1) == Some(&b'\\') && b.get(i + 3) == Some(&b'\'') {
        return i + 4;
    }
    if b.get(i + 2) == Some(&b'\'') {
        return i + 3;
    }
    i + 1
}
fn string_text<'a>(body: &'a str, b: &[u8], i: usize, end: usize) -> &'a str {
    if end > i + 1 && b[end - 1] == b'"' {
        &body[i + 1..end - 1]
    } else {
        &body[i + 1..end]
    }
}
/// True when a `:` follows the token that ends at `from` (so it is an attribute name, not a value).
fn name_colon(body: &str, from: usize) -> bool {
    let b = body.as_bytes();
    let mut i = from;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    b.get(i) == Some(&b':')
}
/// True when the token at `i` sits where an attribute name may appear (after `{` or `,`).
fn in_attr_position(body: &str, i: usize) -> bool {
    let b = body.as_bytes();
    let mut j = i;
    while j > 0 && b[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    j > 0 && matches!(b[j - 1], b'{' | b',')
}
