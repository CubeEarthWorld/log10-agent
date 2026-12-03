//! What a call is, as the gate sees it (§3.3): the subject, its instance key (binds a Grant and
//! coalesces requests) and its scope key (what session/run/always answers become rules for).

use crate::log::canonical;
use log10_proto::{InstanceKey, Json, Pattern, ScopeKey, Target, Touch};
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

/// An ASCII host: IDNA to punycode, lowercase, no trailing dot, only `[a-z0-9.-]` (or an IP).
fn host(h: &str) -> Option<String> {
    match url::Host::parse(h).ok()? {
        url::Host::Domain(d) => {
            // One root dot only: `0x7f.1..` is a domain, but `0x7f.1` is an address.
            let d = d.strip_suffix('.').unwrap_or(&d);
            let ok = !d.is_empty()
                && d.split('.').all(|l| !l.is_empty())
                && d.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.'
                });
            ok.then(|| d.to_owned())
        }
        ip => Some(ip.to_string()),
    }
}

/// `net:<host>[:<port>]`; userinfo, paths, queries and fragments are refused.
fn net(rest: &str) -> Option<String> {
    if rest.contains(['@', '/', '?', '#']) {
        return None;
    }
    let (h, port) = match rest.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            (h, Some(p.parse::<u16>().ok()?))
        }
        _ => (rest, None),
    };
    let h = host(h)?;
    Some(match port {
        Some(p) => format!("{h}:{p}"),
        None => h,
    })
}

/// `web:<scheme>://<host>[:<port>]<path>` with the default port dropped and dot segments
/// resolved; userinfo, queries and fragments are refused.
fn web(rest: &str) -> Option<String> {
    let u = url::Url::parse(rest).ok()?;
    let refused = !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some();
    if refused {
        return None;
    }
    let h = host(u.host_str()?)?;
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some(format!("{}://{h}{port}{}", u.scheme(), u.path()))
}

/// `/`-separated, without empty and `.` segments; `..` is kept (the Host resolves links on the
/// filesystem, a lexical fold would merge `a/link/..` with `a`). Case-folded on Windows.
fn cell(rest: &str) -> String {
    let mut out = String::new();
    for s in rest
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
    {
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(s);
    }
    if cfg!(windows) {
        out.to_lowercase()
    } else {
        out
    }
}

/// The canonical name of a target: the namespace lowercased; `cell:`, `net:` and `web:` names
/// canonicalised as above. `None`: a `net:`/`web:` name that is refused.
pub fn canonical_target(t: &str) -> Option<String> {
    let Some((ns, rest)) = t.split_once(':') else {
        return Some(t.to_owned());
    };
    let ns = ns.to_ascii_lowercase();
    let rest = match ns.as_str() {
        "cell" => cell(rest),
        "net" => net(rest)?,
        "web" => web(rest)?,
        _ => rest.to_owned(),
    };
    Some(format!("{ns}:{rest}"))
}

/// A rule's name in the same form (a `*.` is kept): canonical when it parses, else folded as an
/// [`open_prefix`].
///
/// Memoized per thread by the pattern text: the result is a pure function of that text, so a
/// changed rule set can never be served an old answer (a new text is a new key).
pub(crate) fn canonical_pattern(p: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local! {
        // `None` value means the canonical form equals the key, avoiding a String clone on hit.
        static MEMO: RefCell<HashMap<String, Option<String>>> = RefCell::new(HashMap::new());
    }
    /// shortcut: a full memo is dropped whole; one pattern per distinct rule text stays small.
    const MEMO_MAX: usize = 4096;
    let cached = MEMO.with(|m| m.borrow().get(p).cloned());
    if let Some(opt) = cached {
        return match opt {
            None => Cow::Borrowed(p),
            Some(c) => Cow::Owned(c),
        };
    }
    let c = canonical_pattern_uncached(p);
    let same = c == p;
    MEMO.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() >= MEMO_MAX {
            m.clear();
        }
        m.insert(p.to_owned(), (!same).then(|| c.clone()));
    });
    if same {
        Cow::Borrowed(p)
    } else {
        Cow::Owned(c)
    }
}

/// A `*.` pattern goes through [`canonical_target`] with a plain label in place of the `*`, so
/// the rest of the name gets exactly the form its targets have.
///
/// The label found again must be the written one: folding may spell it elsewhere, and a `..` may
/// drop it. Two labels of different lengths give the same text only when it is (a dropped label
/// leaves one and the same name, where replacing either length by `*` differs). A longer label
/// is tried when folding spells one elsewhere.
fn canonical_wildcard(p: &str) -> Option<String> {
    let (head, dom) = p.split_once("*.")?;
    let starred = |zeros: usize| {
        let mark = format!("wildcard{}", "0".repeat(zeros));
        let c = canonical_target(&format!("{head}{mark}.{dom}"))?;
        (c.matches(&mark).count() == 1).then(|| c.replacen(&mark, "*", 1))
    };
    (0..=p.len()).find_map(|n| starred(n).filter(|c| starred(n + 1).as_ref() == Some(c)))
}

/// A `net:` or `web:` prefix that is no whole name: `net:<host>:` (any port), or a namespace or
/// scheme alone (`web:HTTPS://`), which have no case. Nothing else refused as a target can be a
/// prefix of one.
fn open_prefix(p: &str) -> String {
    let any_port = p
        .split_once(':')
        .filter(|(ns, _)| ns.eq_ignore_ascii_case("net"))
        .and_then(|(_, rest)| host(rest.strip_suffix(':')?));
    match any_port {
        Some(h) => format!("net:{h}:"),
        None => p.to_ascii_lowercase(),
    }
}

fn canonical_pattern_uncached(p: &str) -> String {
    let canon = if p.contains("*.") {
        canonical_wildcard(p)
    } else {
        canonical_target(p)
    };
    canon.unwrap_or_else(|| open_prefix(p))
}

/// The names a deny or ask also applies to: the host without its port, and a web origin's host
/// as a `net:` name (`net:evil.org` covers `web:https://evil.org:8443/x`).
pub(crate) fn host_forms(s: &str) -> Vec<String> {
    fn strip_port(hp: &str) -> &str {
        match hp.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => h,
            _ => hp,
        }
    }
    if let Some(rest) = s.strip_prefix("net:") {
        let h = strip_port(rest);
        return if h.len() == rest.len() {
            Vec::new()
        } else {
            vec![format!("net:{h}")]
        };
    }
    let Some((scheme, rest)) = s.strip_prefix("web:").and_then(|r| r.split_once("://")) else {
        return Vec::new();
    };
    let (hp, path) = rest.split_once('/').unwrap_or((rest, ""));
    let h = strip_port(hp);
    vec![format!("web:{scheme}://{h}/{path}"), format!("net:{h}")]
}

/// JSON with duplicate object keys refused (serde_json keeps the last one silently).
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(StrictVisitor).map(Strict)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON without duplicate keys")
    }

    fn visit_bool<E>(self, b: bool) -> Result<Value, E> {
        Ok(Value::Bool(b))
    }

    fn visit_i64<E>(self, n: i64) -> Result<Value, E> {
        Ok(n.into())
    }

    fn visit_u64<E>(self, n: u64) -> Result<Value, E> {
        Ok(n.into())
    }

    fn visit_f64<E>(self, n: f64) -> Result<Value, E> {
        Ok(n.into())
    }

    fn visit_str<E>(self, s: &str) -> Result<Value, E> {
        Ok(Value::String(s.to_owned()))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Value, A::Error> {
        let mut v = Vec::new();
        while let Some(Strict(x)) = a.next_element()? {
            v.push(x);
        }
        Ok(Value::Array(v))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Value, A::Error> {
        let mut m = serde_json::Map::new();
        while let Some((k, Strict(x))) = a.next_entry::<String, Strict>()? {
            if m.insert(k, x).is_some() {
                return Err(de::Error::custom("duplicate key"));
            }
        }
        Ok(Value::Object(m))
    }
}

/// `s` is `p` or lies below it at a boundary: after a `/` that follows `p`, or anywhere after `p`
/// when `p` itself ends with `:` or `/`. `cell:src` covers `cell:src/a.rs`, never `cell:srcx`;
/// `net:pypi.org` covers only itself, never `net:pypi.org.evil.com` or another port.
pub fn under(p: &str, s: &str) -> bool {
    s.strip_prefix(p)
        .is_some_and(|r| r.is_empty() || r.starts_with('/') || p.ends_with(['/', ':']))
}

/// A prefix pattern. `*.` stands for one or more whole host labels, written explicitly:
/// `net:*.pypi.org` covers `net:files.pypi.org`, never `net:pypi.org` or `net:xpypi.org`; a path
/// after the domain (`web:https://*.a.org/simple`) must be covered as in [`under`].
pub fn covers(p: &str, s: &str) -> bool {
    let Some((head, dom)) = p.split_once("*.") else {
        return under(p, s);
    };
    let Some(rest) = s.strip_prefix(head) else {
        return false;
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (dhost, dpath) = match dom.split_once('/') {
        Some((h, d)) => (h, Some(d)),
        None => (dom, None),
    };
    // Whole labels of `[a-z0-9-]` only: a canonical host, never a port, userinfo or wildcard.
    let label = host
        .strip_suffix(dhost)
        .and_then(|l| l.strip_suffix('.'))
        .is_some_and(|l| {
            l.split('.').all(|x| {
                !x.is_empty()
                    && x.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
        });
    // `*.a.org/` is the whole origin, as `a.org/` is in `under`.
    label && dpath.is_none_or(|d| d.is_empty() || under(d, path))
}

/// Whether some target can match the pattern. `false` only when none can (`net:*.`, a query, a
/// bad host, an exact `net:*.a.org`), so a deny written that way would silently do nothing.
/// Tried on sample names: only `net:` and `web:` names can be refused.
///
/// shortcut: a `*` inside a punycode label (`net:xn--*.org`) counts as unreachable; add a
/// punycode sample if such a rule is ever wanted.
pub fn reachable(p: &Pattern) -> bool {
    let is_target = |s: &str| canonical_target(s).as_deref() == Some(s);
    let x = match p {
        Pattern::Any => return true,
        Pattern::Exact(x) => return is_target(&canonical_pattern(x)),
        Pattern::Prefix(x) => x,
    };
    let c = canonical_pattern(x);
    if let Some((head, dom)) = c.split_once("*.") {
        return ["a", "1"].iter().any(|l| {
            let s = format!("{head}{l}.{dom}");
            is_target(&s) && covers(&c, &s)
        });
    }
    // A name that stops at a boundary: a namespace, a scheme, any port, or inside an IPv6 address.
    is_target(&c)
        || (c.ends_with([':', '/'])
            && (["a", "1", "a/", "/a/", "//a/", "https://a/"]
                .iter()
                .any(|end| is_target(&format!("{c}{end}")))
                || c.rsplit_once('[')
                    .is_some_and(|(_, v6)| v6.bytes().all(|b| b.is_ascii_hexdigit() || b == b':'))))
}

/// `/`-separated, without empty and `.` segments; `..` is kept as a segment (no lexical fold:
/// the Host canonicalises on the filesystem). An absolute path keeps a leading `/` marker.
fn segments(p: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    if p.starts_with('/') || p.starts_with('\\') {
        out.push("/");
    }
    out.extend(p.split(['/', '\\']).filter(|s| !s.is_empty() && *s != "."));
    out
}

fn join(segs: &[&str]) -> String {
    match segs.split_first() {
        Some((first, rest)) if *first == "/" => format!("/{}", rest.join("/")),
        _ if segs.is_empty() => ".".to_owned(),
        _ => segs.join("/"),
    }
}

/// `path` relative to the cell root when it is inside it; otherwise normalised as it is.
pub fn relative(path: &str, root: &str) -> String {
    let (p, r) = (segments(path), segments(root));
    let matches_root = !r.is_empty()
        && p.len() >= r.len()
        && p.iter().zip(&r).all(|(a, b)| {
            if cfg!(windows) {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        });
    if matches_root {
        join(p.get(r.len()..).unwrap_or_default())
    } else {
        join(&p)
    }
}

/// The call as the gate judges it. Built once per call, so the arguments the conditions read and
/// the hash a Grant carries cannot drift apart.
#[derive(Debug, Clone, PartialEq)]
pub struct Subject {
    tool: String,
    touch: Touch,
    args: Option<Value>,
    hash: [u8; 32],
    instance: InstanceKey,
    refused: bool,
}

impl Subject {
    /// `paths` are the tool's path fields (`ToolSpec::paths`), `root` the cell root. The target
    /// is canonicalised ([`canonical_target`]); a refused one is kept as given and denied.
    pub fn new(tool: &str, touch: &Touch, args: &Json, paths: &[String], root: &str) -> Self {
        let canon = canonical_target(&touch.target.0);
        let refused = canon.is_none();
        let touch = Touch {
            target: Target(canon.unwrap_or_else(|| touch.target.0.clone())),
            class: touch.class,
        };
        let parsed: Option<Value> = serde_json::from_str::<Strict>(&args.0).ok().map(|s| s.0);
        let mut h = blake3::Hasher::new();
        // A normalised copy is only needed when a path field is actually rewritten; the common
        // call has no path fields (or none present), so the arguments are hashed by reference.
        let keyed = parsed
            .as_ref()
            .filter(|v| {
                let Value::Object(m) = v else { return false };
                paths
                    .iter()
                    .any(|f| matches!(m.get(f), Some(Value::String(_))))
            })
            .map(|v| {
                let mut keyed = v.clone();
                if let Value::Object(m) = &mut keyed {
                    for f in paths {
                        if let Some(Value::String(s)) = m.get_mut(f) {
                            *s = relative(s, root);
                        }
                    }
                }
                keyed
            });
        let mut bytes = Vec::new();
        match keyed
            .as_ref()
            .or(parsed.as_ref())
            .map(|v| canonical(v, &mut bytes))
        {
            Some(Ok(())) => h.update(b"j").update(&bytes),
            _ => h.update(b"r").update(args.0.as_bytes()),
        };
        let hash = *h.finalize().as_bytes();
        let mut k = blake3::Hasher::new();
        for part in [tool.as_bytes(), touch.target.0.as_bytes()] {
            k.update(&(part.len() as u64).to_le_bytes()).update(part);
        }
        k.update(&[touch.class as u8]).update(&hash);
        let instance = InstanceKey(k.finalize().to_hex().to_string());
        Self {
            tool: tool.to_owned(),
            touch,
            args: parsed,
            hash,
            instance,
            refused,
        }
    }

    /// The target could not be canonicalised (userinfo, query, fragment, a bad host): denied.
    pub fn refused(&self) -> bool {
        self.refused
    }

    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// Normalised.
    pub fn touch(&self) -> &Touch {
        &self.touch
    }

    /// `None` when the arguments are not JSON or repeat a key: no argument condition holds then.
    pub fn args(&self) -> Option<&Value> {
        self.args.as_ref()
    }

    pub fn args_hash(&self) -> [u8; 32] {
        self.hash
    }

    pub fn instance(&self) -> &InstanceKey {
        &self.instance
    }

    pub fn scope(&self) -> ScopeKey {
        ScopeKey {
            tool: self.tool.clone(),
            target: self.touch.target.clone(),
            class: self.touch.class,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memo_never_changes_a_canonical_pattern() {
        for p in [
            "net:A.ORG",
            "net:evíl.org:80",
            "web:HTTPS://X.org:443/a/../b",
            "*.Evil.org",
            "cell:./a//B",
            "plain",
            "net:a@b",
            "NET:a.org",
        ] {
            let want = canonical_pattern_uncached(p);
            assert_eq!(canonical_pattern(p), want, "first {p}");
            assert_eq!(canonical_pattern(p), want, "memoized {p}");
        }
    }
    use log10_proto::Class;

    fn subject(tool: &str, target: &str, class: Class, args: &str, root: &str) -> Subject {
        let touch = Touch {
            target: Target(target.into()),
            class,
        };
        Subject::new(tool, &touch, &Json(args.into()), &["cwd".into()], root)
    }

    #[test]
    fn prefixes_match_only_at_boundaries() {
        let yes = [
            ("net:pypi.org", "net:pypi.org"),
            ("net:", "net:anything"),
            ("cell:src", "cell:src/a.rs"),
            ("cell:src/", "cell:src/a.rs"),
            ("cell:", "cell:src"),
            ("svc:mail", "svc:mail/send"),
            ("web:https://a.org", "web:https://a.org/simple/x"),
            ("net:*.pypi.org", "net:files.pypi.org"),
            ("net:*.pypi.org", "net:a.b.pypi.org"),
            (
                "web:https://*.a.org/simple",
                "web:https://x.a.org/simple/pkg",
            ),
            ("web:https://*.a.org", "web:https://x.a.org/any"),
        ];
        let no = [
            ("net:pypi.org", "net:pypi.org.evil.com"),
            ("net:pypi.org", "net:pypi.org:8080"),
            ("net:pypi.org", "net:pypi.orgx"),
            ("cell:src", "cell:srcx/a.rs"),
            ("svc:mail", "svc:mailer/send"),
            ("web:https://a.org", "web:https://a.org.evil.com/"),
            ("web:https://a.org", "web:https://a.org@evil.com"),
            ("net:*.pypi.org", "net:pypi.org"),
            ("net:*.pypi.org", "net:xpypi.org"),
            ("net:*.pypi.org", "net:.pypi.org"),
            ("net:*.pypi.org", "net:x.pypi.org.evil.com"),
            ("net:*.pypi.org", "net:x_y.pypi.org"),
            ("net:*.pypi.org", "net:X.pypi.org"),
            ("net:*.pypi.org", "net:u@x.pypi.org"),
            ("net:*.pypi.org", "net:*.pypi.org"),
            ("web:https://*.a.org/simple", "web:https://x.a.org/simplex"),
            ("", "cell:x"),
        ];
        for (p, s) in yes {
            assert!(covers(p, s), "{p} should cover {s}");
        }
        for (p, s) in no {
            assert!(!covers(p, s), "{p} should not cover {s}");
        }
    }

    /// A rule is matched against a canonical target, so a wildcard pattern must reach the same
    /// form: else a deny silently stops applying, and an allow applies to another path.
    #[test]
    fn a_wildcard_pattern_is_canonical_like_a_target() {
        let hit =
            |p: &str, t: &str| covers(&canonical_pattern(p), &canonical_target(t).expect("target"));
        for (p, t) in [
            ("net:*.Evil.org", "net:a.evil.org"),
            ("net:*.例え.jp", "net:a.例え.jp"),
            ("net:*.evil.org.", "net:a.evil.org"),
            ("net:*.evil.org:0443", "net:a.evil.org:443"),
            ("web:https://*.evil.org:443/", "web:https://a.evil.org/x"),
            (
                "web:HTTPS://*.Evil.org/Admin",
                "web:https://a.evil.org/Admin",
            ),
            ("web:https://*.evil.org/a/../b", "web:https://a.evil.org/b"),
            ("web:https://*.evil.org", "web:https://a.evil.org/any"),
            ("web:https://*.evil.org/", "web:https://a.evil.org/any"),
            ("cell:Docs/*.md", "cell:Docs/a.md"),
            ("svc:Mail/*.Send", "svc:Mail/a.Send"),
            ("*.Evil.org", "a.Evil.org"),
        ] {
            assert!(hit(p, t), "{p} should cover {t}");
        }
        for (p, t) in [
            (
                "web:https://*.evil.org/Admin",
                "web:https://a.evil.org/admin",
            ),
            ("net:*.evil.org", "net:evil.org"),
            ("net:*.evil.org", "net:a.evil.org:443"),
        ] {
            assert!(!hit(p, t), "{p} should not cover {t}");
        }
    }

    /// The `*` is found again only where it was written: folding may spell the same letters
    /// elsewhere, and a `..` in the path may drop the written one.
    #[test]
    fn the_star_never_moves() {
        let hit = |p: &str, t: &str| {
            let t = canonical_target(t).expect("target");
            covers(&canonical_pattern(p), &t)
        };
        for p in [
            "web:https://Wildcard.org/*./../x",
            "web:https://ｗildcard.org/*./../x",
            "web:https://WILDCARD0.org/*./../x",
        ] {
            assert!(!hit(p, "web:https://a.org/x"), "{p}");
        }
        assert!(hit("net:*.Wildcard.org", "net:a.wildcard.org"));
        assert!(hit("net:*.ｗildcard.org", "net:a.wildcard.org"));
        assert!(hit(
            "net:*.Wildcard0.WILDCARD.org",
            "net:a.wildcard0.wildcard.org"
        ));
        assert!(hit("cell:wildcard/*.md", "cell:wildcard/a.md"));
        if cfg!(windows) {
            assert!(hit("cell:WildCard/*.md", "cell:wildcard/a.md"));
        }
    }

    /// A prefix that is no whole name still folds like the targets it is a prefix of.
    #[test]
    fn open_prefixes_fold_like_their_targets() {
        let hit = |p: &str, t: &str| {
            let t = canonical_target(t).expect("target");
            covers(&canonical_pattern(p), &t)
        };
        assert!(hit("WEB:HTTPS://", "web:https://a.org/x"));
        assert!(hit("web:Https:", "web:https://a.org/x"));
        assert!(hit("net:Evil.ORG:", "net:evil.org:443"));
        assert!(hit("net:例え.jp:", "net:例え.jp:443"));
        assert!(!hit("net:evil.org:", "net:evil.org"));
        assert!(!hit("WEB:HTTPS://", "web:http://a.org/x"));
    }

    proptest::proptest! {
        // The premises of `n2_canonical_target_idempotent` (Why3) about the URL parser and std.
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(20_000))]
        #[test]
        fn any_canonical_name_is_stable(
            ns in "(net:|web:https://|web:HTTP://|web:foo://|cell:)",
            rest in r"([0-9a-fxA-F.:/\\%\[\]-]|xn--|%2[eEfF5]|[A-Zぁ-ん。．ｗ０-９ßİΣςK]){0,14}",
        ) {
            if let Some(c) = canonical_target(&format!("{ns}{rest}")) {
                proptest::prop_assert_eq!(canonical_target(&c), Some(c));
            }
        }

        // A rule that matches something is never reported as matching nothing: the settings
        // file that holds it would not load.
        #[test]
        fn a_pattern_that_matches_is_reachable(
            t in r"(net:(([a-c0-9]{1,3}\.){0,2}[a-z]{1,3}|\[[0-9a-f]{1,4}(:[0-9a-f]{1,4}){7}\]|\[[0-9a-f]{0,2}::[0-9a-f]{1,2}\])(:[0-9]{1,4})?|web:(https|http|foo)://([a-c0-9]{1,2}\.){0,2}[a-z]{1,2}(:[0-9]{1,4})?(/[a-c*.]{0,4}){0,2}|cell:[a-c*./]{0,8})",
            cut in 0usize..60,
            star in proptest::bool::ANY,
        ) {
            let Some(t) = canonical_target(&t) else { return Ok(()) };
            proptest::prop_assert!(reachable(&Pattern::Exact(t.clone())), "exact {t}");
            let mut p: String = t.chars().take(cut).collect();
            if star && let Some((head, rest)) = t.split_once('.') {
                let at = head.rfind([':', '/']).map_or(0, |i| i + 1);
                p = format!("{}*.{rest}", head.get(..at).unwrap_or_default());
            }
            if covers(&canonical_pattern(&p), &t) {
                proptest::prop_assert!(reachable(&Pattern::Prefix(p.clone())), "{p} matches {t}");
            }
        }
    }

    #[test]
    fn a_pattern_no_target_can_match_is_unreachable() {
        let prefix = |p: &str| reachable(&Pattern::Prefix(p.into()));
        let exact = |p: &str| reachable(&Pattern::Exact(p.into()));
        for p in [
            "net:*.",
            "net:*.pypi.org:",
            "net:*.1",
            "net:u@a.org",
            "net:a.org/x",
            "net:a..org",
            "web:https://a.org/*./../x",
            "web:https://a.org/x?q=1",
            "web:https://u@a.org/",
            "web:*.a.org",
            "web:a.org",
        ] {
            assert!(!prefix(p), "{p}");
        }
        for p in ["net:*.a.org", "net:", "net:a.org:", "web:https://"] {
            assert!(!exact(p), "{p}");
        }
        for p in [
            "net:",
            "NET:",
            "net:Evil.ORG:",
            "net:[::1]:",
            "net:[fe80:",
            "net:*.例え.jp",
            "net:*.a.org:443",
            "web:",
            "web:HTTPS:",
            "web:HTTPS://",
            "web:foo:",
            "web:https://[2001:db8:",
            "web:https://*.a.org/simple",
            "web:https://a.org/*.js",
            "cell:",
            "cell:src/*.rs",
            "cell:*.",
            "svc:mail",
            "config:",
        ] {
            assert!(prefix(p), "{p}");
        }
        for p in ["net:A.org", "web:https://a.org/*.js", "cell:a/b?c"] {
            assert!(exact(p), "{p}");
        }
        assert!(reachable(&Pattern::Any));
    }

    #[test]
    fn canonical_names_stay_canonical() {
        for t in [
            "net:0x7f.1..",
            "net:2130706433..",
            "net:127.1..",
            "web:https://0x7f.1../",
            "net:a.b.1..",
            "net:evil.org..",
        ] {
            assert_eq!(canonical_target(t), None, "{t}");
        }
        for t in [
            "net:0x7f.1.",
            "net:127.1",
            "net:evil.org.",
            "net:例え.jp.:80",
            "web:https://2130706433./a/../b",
            "cell:./A//b",
        ] {
            let c = canonical_target(t).expect(t);
            assert_eq!(canonical_target(&c).as_ref(), Some(&c), "{t}");
        }
        assert_eq!(
            canonical_target("net:0x7f.1.").as_deref(),
            Some("net:127.0.0.1")
        );
    }

    #[test]
    fn targets_are_canonical() {
        let c = |t: &str| canonical_target(t);
        let s = |t: &str| Some(t.to_owned());
        assert_eq!(c("Config:Mode"), s("config:Mode"));
        assert_eq!(c("NET:Evil.ORG."), s("net:evil.org"));
        assert_eq!(c("net:evil.org:0443"), s("net:evil.org:443"));
        assert_eq!(c("net:[::1]:80"), s("net:[::1]:80"));
        assert_eq!(
            c("web:HTTPS://Evil.org.:443/a/./b/../c"),
            s("web:https://evil.org/a/c")
        );
        assert_eq!(
            c("web:http://evil.org:8080"),
            s("web:http://evil.org:8080/")
        );
        for bad in [
            "net:user@evil.org",
            "net:evil.org/x",
            "net:evil.org:99999",
            "net:",
            "net:a..b",
            "net:a_b.org",
            "web:https://u:p@evil.org/",
            "web:https://evil.org/?q",
            "web:https://evil.org/#f",
            "web:not a url",
        ] {
            assert_eq!(c(bad), None, "{bad}");
        }
        let cell = if cfg!(windows) {
            "cell:src/a.rs"
        } else {
            "cell:Src/a.rs"
        };
        assert_eq!(c("CELL:.\\Src//./a.rs"), s(cell));
        assert_eq!(c("cell:a/../b"), s("cell:a/../b"));
        let touch = Touch {
            target: Target("web:https://u@evil.org/".into()),
            class: log10_proto::Class::Read,
        };
        assert!(Subject::new("f", &touch, &Json("{}".into()), &[], "/").refused());
    }

    #[test]
    fn paths_are_relative_to_the_root() {
        assert_eq!(relative("/wt/a/src/x.rs", "/wt/a"), "src/x.rs");
        assert_eq!(relative("C:\\wt\\a\\.\\src", "C:/wt/a"), "src");
        if cfg!(windows) {
            assert_eq!(relative("C:\\wt\\a\\src\\lib.rs", "c:/WT/A"), "src/lib.rs");
        }
        assert_eq!(relative("/wt/a", "/wt/a/"), ".");
        // `..` is never folded lexically: a link may point anywhere.
        assert_eq!(relative("/wt/a/../b/x", "/wt/a"), "../b/x");
        assert_eq!(relative("src/./y/../x", "/wt/a"), "src/y/../x");
        assert_ne!(relative("/wt/a/link/..", "/"), relative("/wt/a", "/"));
        assert_eq!(relative("/x", ""), "/x");
        assert_eq!(relative("/../x", "/"), "../x");
    }

    /// 1,000 agents asking for the same `cargo test` in their own worktrees make one instance.
    #[test]
    fn same_command_in_other_worktrees_has_one_instance_key() {
        let a = subject(
            "bash",
            "host:cargo",
            Class::Commit,
            r#"{"command":"cargo test","cwd":"/wt/a"}"#,
            "/wt/a",
        );
        let b = subject(
            "bash",
            "host:cargo",
            Class::Commit,
            r#"{"cwd":"/wt/b/","command":"cargo test"}"#,
            "/wt/b",
        );
        assert_eq!(a.instance(), b.instance());
        assert_eq!(a.args_hash(), b.args_hash());
        let c = subject(
            "bash",
            "host:cargo",
            Class::Commit,
            r#"{"command":"cargo test --release","cwd":"/wt/a"}"#,
            "/wt/a",
        );
        assert_ne!(a.instance(), c.instance());
        assert_eq!(a.scope(), c.scope());
    }

    #[test]
    fn every_part_of_the_subject_is_in_the_instance_key() {
        let base = subject("fetch", "net:a.org", Class::Read, "{}", "/");
        for other in [
            subject("fetch2", "net:a.org", Class::Read, "{}", "/"),
            subject("fetch", "net:b.org", Class::Read, "{}", "/"),
            subject("fetch", "net:a.org", Class::Change, "{}", "/"),
            subject("fetch", "net:a.org", Class::Read, r#"{"q":1}"#, "/"),
            subject("fetch", "net:a.org", Class::Read, "{not json", "/"),
        ] {
            assert_ne!(base.instance(), other.instance());
        }
        // Length prefixes: moving a byte between tool and target changes the key.
        assert_ne!(
            subject("ab", "c", Class::Read, "{}", "/").instance(),
            subject("a", "bc", Class::Read, "{}", "/").instance()
        );
        assert_eq!(
            subject("fetch", "NET:A.org.", Class::Read, "{}", "/").instance(),
            base.instance()
        );
    }
}
