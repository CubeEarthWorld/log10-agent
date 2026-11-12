//! User-entered browser navigation; no Host command or model authority.
pub(crate) fn web_url(text: &str) -> Option<String> {
    let text = text.trim();
    let rest = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty()
        || authority.contains('@')
        || text.len() > 2048
        || text
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    if authority
        .split(':')
        .next()
        .unwrap_or("")
        .eq_ignore_ascii_case("log10.localhost")
    {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url
            .host_str()?
            .trim_end_matches('.')
            .eq_ignore_ascii_case("log10.localhost")
    {
        return None;
    }
    Some(url.to_string())
}
/// A person may preview one local HTML document without starting a server.
pub(crate) fn page_url(text: &str) -> Option<String> {
    if let Some(url) = web_url(text) {
        return Some(url);
    }
    if text.len() > 2048 || text.chars().any(|c| c.is_control()) {
        return None;
    }
    let url = url::Url::parse(text.trim()).ok()?;
    if url.scheme() != "file"
        || url.host_str().is_some_and(|host| !host.is_empty())
        || url.query().is_some()
    {
        return None;
    }
    let path = url.to_file_path().ok()?;
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
    {
        return None;
    }
    Some(url.to_string())
}

pub(crate) fn navigation_allowed(initial: &str, target: &str) -> bool {
    if web_url(target).is_some() {
        return true;
    }
    let (Some(mut initial), Some(mut target)) = (
        page_url(initial).and_then(|u| url::Url::parse(&u).ok()),
        page_url(target).and_then(|u| url::Url::parse(&u).ok()),
    ) else {
        return false;
    };
    initial.set_fragment(None);
    target.set_fragment(None);
    initial == target
}
#[cfg(test)]
mod tests {
    #[test]
    fn browser_navigation_cannot_reach_host_schemes_or_credentials() {
        for url in [
            "file:///C:/secret",
            "javascript:alert(1)",
            "log10://localhost/index.html",
            "http://log10.localhost/index.html",
            "https://user:password@example.com/",
            "http://example.com\\@localhost/",
        ] {
            assert!(super::web_url(url).is_none(), "{url}");
        }
        assert_eq!(
            super::web_url("http://127.0.0.1:8178/"),
            Some("http://127.0.0.1:8178/".into())
        );
    }
    #[test]
    fn local_preview_cannot_navigate_to_another_local_document() {
        let initial = if cfg!(windows) {
            "file:///C:/demo/index.html"
        } else {
            "file:///tmp/demo/index.html"
        };
        assert!(super::page_url(initial).is_some());
        assert!(super::navigation_allowed(
            initial,
            &format!("{initial}#menu")
        ));
        assert!(!super::navigation_allowed(
            initial,
            &initial.replace("index.html", "secret.html")
        ));
        for url in [
            "file://server/share/index.html",
            "file:///C:/secret.txt",
            "javascript:alert(1)",
            "https://log10.localhost./",
        ] {
            assert!(super::page_url(url).is_none(), "{url}");
        }
    }
}
