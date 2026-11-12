//! CSS owns color values. These tests inspect the included stylesheet itself,
//! including contrast, theme consistency and use of tokens by components.

/// WCAG 2.x contrast ratio between two `#rrggbb` colours (1.0 … 21.0). Order does not matter.
pub(crate) fn contrast(a: &str, b: &str) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Relative luminance of an `#rrggbb` colour (sRGB linearisation).
fn luminance(hex: &str) -> f64 {
    let h = hex.strip_prefix('#').expect("token colour must be #rrggbb");
    let channel = |at: usize| {
        let c = u8::from_str_radix(&h[at..at + 2], 16).expect("hex digit") as f64 / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(0) + 0.7152 * channel(2) + 0.0722 * channel(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Colour pairs used as foreground/background by the components; all must reach AA (4.5:1).
    const TEXT_PAIRS: &[(&str, &str)] = &[
        ("--text", "--bg"),
        ("--text", "--surface"),
        ("--text", "--surface2"),
        ("--muted", "--surface"),
        ("--muted", "--surface2"),
        ("--muted", "--bg"),
        ("--text", "--nav-bg"),
        ("--muted", "--nav-bg"),
        ("--text", "--desk"),
        ("--muted", "--desk"),
        ("--on-accent", "--accent"),
        ("--bad", "--surface"),
        ("--ask-text", "--surface"),
        ("--ask-text", "--surface2"),
        ("--focus", "--surface"),
        ("--focus", "--surface2"),
        ("--focus", "--sel-bg"),
        ("--ok", "--surface"),
        ("--done", "--surface"),
        ("--done", "--surface2"),
        ("--st-running", "--surface"),
        ("--st-running", "--surface2"),
        ("--text", "--sel-bg"),
        ("--muted", "--sel-bg"),
        ("--fact-text", "--fact-bg"),
        ("--selected-text", "--selected"),
        ("--muted", "--selected"),
        ("--focus", "--selected"),
    ];

    fn strip_comments(mut css: &str) -> String {
        let mut out = String::with_capacity(css.len());
        loop {
            match css.find("/*") {
                None => {
                    out.push_str(css);
                    return out;
                }
                Some(at) => {
                    out.push_str(&css[..at]);
                    match css[at + 2..].find("*/") {
                        None => return out,
                        Some(end) => css = &css[at + 2 + end + 2..],
                    }
                }
            }
        }
    }

    /// The body of the first block introduced by `marker` (declaration blocks nest no braces).
    fn block<'a>(css: &'a str, marker: &str) -> &'a str {
        let at = css
            .find(marker)
            .unwrap_or_else(|| panic!("tokens.css: missing `{marker}`"));
        let after = &css[at + marker.len()..];
        let open = after.find('{').expect("opening brace");
        let body = &after[open + 1..];
        &body[..body.find('}').expect("closing brace")]
    }

    fn decls(body: &str) -> Vec<(String, String)> {
        body.split(';')
            .filter_map(|d| {
                let (k, v) = d.trim().split_once(':')?;
                if k.trim().starts_with("--") {
                    Some((k.trim().to_owned(), v.trim().to_owned()))
                } else {
                    None
                }
            })
            .collect()
    }

    type Table = Vec<(String, String)>;

    /// Split `a,b` at the top-level comma (a colour may itself be `rgba(0,0,0,.4)`).
    fn halves(value: &str) -> (String, String) {
        let inner = value
            .strip_prefix("light-dark(")
            .and_then(|v| v.strip_suffix(')'))
            .unwrap_or_else(|| panic!("not a light-dark() value: {value}"));
        let mut depth = 0;
        for (at, c) in inner.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => return (inner[..at].to_owned(), inner[at + 1..].to_owned()),
                _ => {}
            }
        }
        panic!("light-dark() needs two values: {value}")
    }

    /// The single colour table: (light, dark), each token once with both of its values.
    fn palette(css: &str) -> (Table, Table) {
        decls(block(css, ":root"))
            .into_iter()
            .map(|(name, value)| {
                let (light, dark) = halves(&value);
                ((name.clone(), light), (name, dark))
            })
            .unzip()
    }

    /// One table holds both themes; names are unique and the theme only sets `color-scheme`.
    #[test]
    fn css_themes_are_one_light_dark_table() {
        let css = strip_comments(include_str!("../../web/tokens.css"));
        let (light, dark) = palette(&css);
        let mut names: Vec<_> = light.iter().map(|(key, _)| key.clone()).collect();
        names.sort_unstable();
        assert!(
            names.windows(2).all(|pair| pair[0] != pair[1]),
            "duplicate token"
        );
        assert_eq!(light.len(), dark.len());
        for scheme in ["light", "dark"] {
            assert!(css.contains(&format!(
                "html:has(.shell[data-theme={scheme}]){{color-scheme:{scheme}}}"
            )));
        }
        assert!(
            !css.contains("data-theme=system"),
            "system is the default `light dark`"
        );
    }
    #[test]
    fn palettes_are_monotone_except_errors_and_questions() {
        let css = strip_comments(include_str!("../../web/tokens.css"));
        let (light, dark) = palette(&css);
        for (mode, table) in [("light", light), ("dark", dark)] {
            for (name, value) in table {
                if let Some(hex) = value.strip_prefix('#')
                    && !matches!(
                        name.as_str(),
                        "--warn"
                            | "--ask-text"
                            | "--fact-mark"
                            | "--s-mark"
                            | "--bad"
                            | "--s-red"
                            // The one hue besides alerts: blue (accent, focus, selected/current).
                            | "--accent"
                            | "--focus"
                            | "--selected"
                            | "--selected-line"
                            | "--selected-text"
                    )
                {
                    assert!(
                        hex[0..2] == hex[2..4] && hex[2..4] == hex[4..6],
                        "{mode}: {name} {value}"
                    );
                }
            }
        }
        for removed in ["--accent2:", "--st-ask:", "--st-done:"] {
            assert!(!css.contains(removed));
        }
    }

    /// (b) Every component text pair and the focus ring meet WCAG AA in both themes.
    #[test]
    fn contrast_meets_wcag_aa() {
        let css = strip_comments(include_str!("../../web/tokens.css"));
        let (light, dark) = palette(&css);
        for (mode, table) in [("light", light), ("dark", dark)] {
            let value = |name: &str| {
                table
                    .iter()
                    .find(|(k, _)| k == name)
                    .unwrap_or_else(|| panic!("{mode}: missing {name}"))
                    .1
                    .as_str()
            };
            for &(fg, bg) in TEXT_PAIRS {
                let ratio = contrast(value(fg), value(bg));
                assert!(ratio >= 4.5, "{mode}: {fg} on {bg} = {ratio:.2} < 4.5");
            }
            for bg in ["--surface", "--surface2"] {
                let ring = contrast(value("--focus"), value(bg));
                assert!(ring >= 3.0, "{mode}: focus on {bg} = {ring:.2}");
            }
            // The selected outline is a non-text cue on every surface it can sit on (WCAG 1.4.11).
            for bg in [
                "--bg",
                "--surface",
                "--surface2",
                "--nav-bg",
                "--chrome",
                "--selected",
            ] {
                let line = contrast(value("--selected-line"), value(bg));
                assert!(line >= 3.0, "{mode}: selected outline on {bg} = {line:.2}");
            }
        }
    }

    /// A colour literal in hex or function form (same scanner as `assets::tests::colour_literals`).
    fn colour_literals(text: &str) -> Vec<String> {
        let mut found = Vec::new();
        let bytes = text.as_bytes();
        for (at, byte) in bytes.iter().enumerate() {
            if *byte == b'#' {
                let run = bytes[at + 1..]
                    .iter()
                    .take_while(|c| c.is_ascii_hexdigit())
                    .count();
                if matches!(run, 3 | 4 | 6 | 8)
                    && !bytes
                        .get(at + 1 + run)
                        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
                {
                    found.push(text[at..at + 1 + run].to_owned());
                }
            }
        }
        for function in ["rgb(", "rgba(", "hsl(", "hsla(", "oklch(", "oklab("] {
            if text.contains(function) {
                found.push(function.to_owned());
            }
        }
        found
    }

    /// The component and screen stylesheets (everything except tokens.css).
    const SHEETS: &[(&str, &str)] = &[
        ("components.css", include_str!("../../web/components.css")),
        (
            "screens/project.css",
            include_str!("../../web/screens/project.css"),
        ),
        (
            "screens/session.css",
            include_str!("../../web/screens/session.css"),
        ),
        (
            "screens/settings.css",
            include_str!("../../web/screens/settings.css"),
        ),
        (
            "screens/dialogs.css",
            include_str!("../../web/screens/dialogs.css"),
        ),
        (
            "screens/command.css",
            include_str!("../../web/screens/command.css"),
        ),
        (
            "screens/work.css",
            include_str!("../../web/screens/work.css"),
        ),
        (
            "screens/shell.css",
            include_str!("../../web/screens/shell.css"),
        ),
    ];

    /// (c) Component and screen CSS carry no colour literals: colours only come from tokens.css.
    #[test]
    fn components_and_screens_use_tokens_only() {
        for (name, css) in SHEETS {
            let found = colour_literals(css);
            assert!(
                found.is_empty(),
                "{name} must use tokens only, found {found:?}"
            );
        }
    }

    /// A stray `*/` turns the text after it into the prelude of the next rule, which the browser
    /// then drops silently; every comment must open and close exactly once.
    #[test]
    fn stylesheet_comments_are_balanced() {
        for (name, css) in SHEETS
            .iter()
            .chain([("tokens.css", include_str!("../../web/tokens.css"))].iter())
        {
            assert!(
                !strip_comments(css).contains("*/"),
                "{name}: stray comment terminator"
            );
        }
    }

    /// (d) Text size: no stylesheet fixes a font size in px (it would ignore the preference), and
    /// every saved size other than 100 % has a rule that sets `--ts`.
    #[test]
    fn font_sizes_scale_with_the_text_size_token() {
        for (name, css) in SHEETS {
            for needle in ["font-size:", "font:"] {
                for (at, _) in css.match_indices(needle) {
                    let rest = &css[at + needle.len()..];
                    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
                    assert!(
                        digits == 0 || !rest[digits..].starts_with("px"),
                        "{name}: fixed px font size near {:?}",
                        &rest[..rest.len().min(24)]
                    );
                }
            }
        }
        let tokens = strip_comments(include_str!("../../web/tokens.css"));
        for (size, zoom) in [(900, ".9"), (1150, "1.15"), (1300, "1.3")] {
            assert!(
                tokens.contains(&format!(
                    ".shell[data-text-size=\"{size}\"]){{--zoom:{zoom}}}"
                )),
                "no --zoom rule for {size}"
            );
        }
    }

    /// Every `.class` selector in the sheets is emitted by some Rust or page script; a rule nobody
    /// can match is dead weight.
    #[test]
    fn css_class_selectors_are_used() {
        fn sources(dir: &std::path::Path, out: &mut String) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    sources(&path, out);
                } else if path.file_name().is_some_and(|n| n != "tokens.rs")
                    && matches!(
                        path.extension().and_then(|e| e.to_str()),
                        Some("rs" | "mjs")
                    )
                {
                    out.push_str(&std::fs::read_to_string(&path).unwrap());
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut haystack = String::new();
        sources(&root.join("src"), &mut haystack);
        sources(&root.join("web"), &mut haystack);
        let mut dead = std::collections::BTreeSet::new();
        for (name, css) in SHEETS {
            let css = strip_comments(css);
            let mut rest = css.as_str();
            while let Some(at) = rest.find('.') {
                let after = &rest[at + 1..];
                let len = after
                    .bytes()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_')
                    .count();
                let class = &after[..len];
                // `.` after a digit is a number (`.5rem`); a class starts with a letter.
                let numeric = at > 0 && rest.as_bytes()[at - 1].is_ascii_digit();
                if !numeric
                    && class.starts_with(|c: char| c.is_ascii_alphabetic())
                    // `tool-depth-2` is built as `tool-depth-{n}`.
                    && !haystack.contains(class.trim_end_matches(|c: char| c.is_ascii_digit()))
                {
                    dead.insert(format!("{name}: .{class}"));
                }
                rest = after;
            }
        }
        assert!(dead.is_empty(), "selectors nothing emits: {dead:#?}");
    }
}
