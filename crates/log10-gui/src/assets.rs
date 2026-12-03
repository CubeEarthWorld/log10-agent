//! The page's files, compiled in (build.rs) and served by exact path only: no filesystem lookup,
//! no network fallback. Every response carries the CSP of ui.md §5.
mod built {
    include!(concat!(env!("OUT_DIR"), "/built.rs"));
}

pub(crate) const CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; \
     style-src 'self'; img-src 'self' data:; media-src data:; connect-src 'self' ws: wss:; worker-src 'none'; \
     form-action 'none'; base-uri 'none'; frame-ancestors 'none'; \
     frame-src http://log10-artifact.localhost";

/// Shown when the shell was built before the screen (`scripts/build-ui.ps1`).
const MISSING: &[u8] = "<!doctype html><html lang=\"ja\"><meta charset=\"utf-8\"><title>log10</title>\
     <p>画面が組み込まれていません。scripts/build-ui.ps1 を実行してから、log10-gui を作り直してください。</p></html>"
    .as_bytes();
const LICENSES: &[u8] = include_bytes!("../licenses/third-party.txt");

pub(crate) fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// The bytes for a request path (without the leading `/`).
pub(crate) fn get(path: &str) -> Option<&'static [u8]> {
    if path == "licenses.txt" {
        return Some(LICENSES);
    }
    let found = all().find(|(n, _)| *n == path).map(|(_, b)| b);
    match (found, path) {
        (None, "index.html") if built::BUILT.is_empty() => Some(MISSING),
        (f, _) => f,
    }
}

/// Every built file, for `--export` (a plain browser serves the same page).
pub(crate) fn all() -> impl Iterator<Item = (&'static str, &'static [u8])> {
    built::BUILT.iter().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_is_always_served_and_unknown_paths_are_not() {
        assert!(get("index.html").is_some());
        assert!(get("licenses.txt").is_some());
        assert!(get("../Cargo.toml").is_none());
        assert_eq!(mime("x/y.wasm"), "application/wasm");
        assert_eq!(mime("logo.svg"), "image/svg+xml");
        assert_eq!(mime("noext"), "application/octet-stream");
    }
}
