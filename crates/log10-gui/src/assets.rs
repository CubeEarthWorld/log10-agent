//! Compiled presentation assets, served by exact path only: no filesystem lookup or network
//! fallback. Both transports serve the same renderer; the pages differ only in transport.
pub(crate) struct Asset {
    pub mime: &'static str,
    pub bytes: &'static [u8],
}
const HTML: &str = "text/html; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
macro_rules! page {($transport:literal,$connect:literal)=>{concat!(
    r#"<!doctype html><html lang="ja"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">"#,
    r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; worker-src 'none'; connect-src "#,$connect,r#"; form-action 'none'; base-uri 'none'">"#,
    $transport,r#"<title>log10</title><link rel="stylesheet" href="tokens.css"><link rel="stylesheet" href="components.css"><link rel="stylesheet" href="screens/shell.css"><link rel="stylesheet" href="screens/project.css"><link rel="stylesheet" href="screens/session.css"><link rel="stylesheet" href="screens/dialogs.css"><link rel="stylesheet" href="screens/settings.css"><link rel="stylesheet" href="screens/command.css"><link rel="stylesheet" href="screens/work.css"><script type="module" src="shell.mjs"></script></head><body><div id="root"></div><div id="motion-layer" aria-hidden="true"></div></body></html>"#)}}
const NATIVE_PAGE: &str = page!("", "'none'");
const BROWSER_PAGE: &str = page!(
    r#"<meta name="log10-transport" content="browser">"#,
    "'self'"
);

pub(crate) fn builtin(path: &str, browser: bool) -> Option<Asset> {
    let (mime, text) = match path {
        "index.html" => (HTML, if browser { BROWSER_PAGE } else { NATIVE_PAGE }),
        "input-limits.mjs" => (JS, include_str!("../web/input-limits.mjs")),
        "tokens.css" => ("text/css; charset=utf-8", include_str!("../web/tokens.css")),
        "components.css" => (
            "text/css; charset=utf-8",
            include_str!("../web/components.css"),
        ),
        "screens/project.css" => (
            "text/css; charset=utf-8",
            include_str!("../web/screens/project.css"),
        ),
        "screens/session.css" => (
            "text/css; charset=utf-8",
            include_str!("../web/screens/session.css"),
        ),
        "screens/settings.css" => (
            "text/css; charset=utf-8",
            include_str!("../web/screens/settings.css"),
        ),
        "screens/dialogs.css" => (
            "text/css; charset=utf-8",
            include_str!("../web/screens/dialogs.css"),
        ),
        "screens/command.css" => (
            "text/css; charset=utf-8",
            include_str!("../web/screens/command.css"),
        ),
        "screens/work.css" => (
            "text/css; charset=utf-8",
            include_str!("../web/screens/work.css"),
        ),
        "screens/shell.css" => (
            "text/css; charset=utf-8",
            include_str!("../web/screens/shell.css"),
        ),
        "motion.mjs" => (JS, include_str!("../web/motion.mjs")),
        "shell.mjs" => (JS, include_str!("../web/shell.mjs")),
        "events.mjs" => (JS, include_str!("../web/events.mjs")),
        "viewer.mjs" => (JS, include_str!("../web/viewer.mjs")),
        "fields.mjs" => (JS, include_str!("../web/fields.mjs")),
        "pointer.mjs" => (JS, include_str!("../web/pointer.mjs")),
        "keys.mjs" => (JS, include_str!("../web/keys.mjs")),
        "dioxus-interpreter.mjs" => (JS, dioxus_interpreter_js::SLEDGEHAMMER_JS),
        _ => return None,
    };
    Some(Asset {
        mime,
        bytes: text.as_bytes(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_paths_only_and_pages_differ_only_in_transport() {
        for path in [
            "../Cargo.toml",
            "/index.html",
            "file:///secret",
            "https://example.com",
            "prototype.js",
            "stylesheet.css",
            "bubble-worker.mjs",
            "app.css",
            "dioxus.mjs",
            "",
        ] {
            assert!(
                builtin(path, false).is_none() && builtin(path, true).is_none(),
                "{path}"
            );
        }
        for path in PAGE_FILES {
            assert!(!builtin(path, false).unwrap().bytes.is_empty(), "{path}");
        }
        assert!(
            NATIVE_PAGE.contains("connect-src 'none'") && !NATIVE_PAGE.contains("log10-transport")
        );
        assert_eq!(
            BROWSER_PAGE
                .replace(r#"<meta name="log10-transport" content="browser">"#, "")
                .replace("connect-src 'self'", "connect-src 'none'"),
            NATIVE_PAGE
        );
    }
    /// Every file the page links or imports is served.
    #[test]
    fn linked_files_are_served() {
        for part in NATIVE_PAGE
            .split(r#"href=""#)
            .skip(1)
            .chain(NATIVE_PAGE.split(r#"src=""#).skip(1))
        {
            let path = part.split('"').next().unwrap();
            assert!(
                builtin(path, false).is_some(),
                "{path} is linked but not served"
            );
        }
        for (name, source) in [
            ("shell.mjs", include_str!("../web/shell.mjs")),
            ("events.mjs", include_str!("../web/events.mjs")),
            ("fields.mjs", include_str!("../web/fields.mjs")),
        ] {
            for part in source.split("from './").skip(1) {
                let path = part.split('\'').next().unwrap();
                assert!(builtin(path, false).is_some(), "{name} imports {path}");
            }
        }
    }
    /// R8 items 17/18: windows carry no outline ring in either theme (tone only; the drop-zone
    /// highlight stays), and every window-like surface uses the single --radius-window token.
    #[test]
    fn windows_have_no_outline_and_share_one_corner_radius() {
        let text = |p: &str| {
            std::str::from_utf8(builtin(p, false).unwrap().bytes)
                .unwrap()
                .to_owned()
        };
        let (tokens, shell, dialogs, session) = (
            text("tokens.css"),
            text("screens/shell.css"),
            text("screens/dialogs.css"),
            text("screens/session.css"),
        );
        assert!(
            !tokens.contains("0 0 0 1px var(--line);")
                && tokens.matches("--radius-window:").count() == 1
        );
        let rule = |css: &str, selector: &str| {
            let start = css
                .find(&format!("{selector}{{"))
                .unwrap_or_else(|| panic!("{selector}"));
            css[start..].split('}').next().unwrap().to_owned()
        };
        for (css, selector) in [
            (&shell, ".snap-preview"),
            (&dialogs, ".modal"),
            (&session, ".approval-dock"),
        ] {
            assert!(
                rule(css, selector).contains("border-radius:var(--radius-window)"),
                "{selector}"
            );
        }
        // Tiled windows are square and touch: the 1px splitter line is their only border.
        assert!(rule(&shell, ".window").contains("border-radius:0"));
        for selector in [".window:focus-within", ".window[data-dragged=true]"] {
            let found = shell
                .match_indices(&format!("{selector}{{"))
                .map(|(i, _)| shell[i..].split('}').next().unwrap())
                .collect::<String>();
            assert!(
                !found.contains("outline") && !found.contains("box-shadow"),
                "{selector}: {found}"
            );
        }
    }
    const PAGE_FILES: [&str; 19] = [
        "index.html",
        "tokens.css",
        "components.css",
        "screens/shell.css",
        "screens/project.css",
        "screens/session.css",
        "screens/dialogs.css",
        "screens/settings.css",
        "screens/command.css",
        "screens/work.css",
        "motion.mjs",
        "shell.mjs",
        "events.mjs",
        "fields.mjs",
        "pointer.mjs",
        "keys.mjs",
        "input-limits.mjs",
        "dioxus-interpreter.mjs",
        "tokens.css",
    ];
}
