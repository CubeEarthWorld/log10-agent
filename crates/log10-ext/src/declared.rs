//! What the declared extensions (skills, command tools) share: where their files are. A file is
//! the user's own (`<kind>/` in the home, trusted) or comes in an extension bundle
//! (`bundles/<name>/<kind>/`, a third party's text: never trusted).

use log10_host::tool::Home;

/// (directory under the home, trusted): the user's own first, then each bundle's.
pub(crate) fn dirs(home: &dyn Home, kind: &str) -> Vec<(String, bool)> {
    let mut v = vec![(kind.to_owned(), true)];
    v.extend(
        home.list("bundles")
            .into_iter()
            .map(|b| (format!("bundles/{b}/{kind}"), false)),
    );
    v
}

/// A name a person can type after `/` and the model can call.
pub(crate) fn name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
}

/// A declared description in full (the tool spec), trimmed and cut to this many bytes.
pub(crate) const DESCRIPTION_MAX: usize = 1024;

/// The first line, cut to `max` bytes at a character boundary.
pub(crate) fn one_line(s: &str, max: usize) -> String {
    bounded(s.lines().next().unwrap_or_default(), max)
}

/// `s` trimmed and cut to `max` bytes at a character boundary.
pub(crate) fn bounded(s: &str, max: usize) -> String {
    let s = s.trim();
    let mut n = max.min(s.len());
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s.get(..n).unwrap_or_default().trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::name_ok;

    #[test]
    fn dot_in_name_is_rejected() {
        assert!(name_ok("valid-tool_1"));
        assert!(!name_ok("foo.bar"));
        assert!(!name_ok(""));
        assert!(!name_ok(&"a".repeat(65)));
    }
}
