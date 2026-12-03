//! The secrets port (extensions.md §5.1): keys live in a store behind this trait, never in a home
//! file. The default implementation is the `log10-secrets` crate (the OS store); an embedder can
//! pass its own (environment variables, a vault). Futures, because a store may wait on an unlock
//! dialog and the single-threaded Host must keep serving the other sessions meanwhile.

use futures_util::future::LocalBoxFuture;
use std::path::Path;

pub trait Secrets {
    /// `Ok(None)` when nothing is stored under `name`.
    fn get<'a>(
        &'a self,
        name: &'a SecretName,
    ) -> LocalBoxFuture<'a, Result<Option<String>, String>>;
    fn set<'a>(
        &'a self,
        name: &'a SecretName,
        value: &'a str,
    ) -> LocalBoxFuture<'a, Result<(), String>>;
    /// Deleting a name that holds nothing is not an error.
    fn delete<'a>(&'a self, name: &'a SecretName) -> LocalBoxFuture<'a, Result<(), String>>;
    /// The store's name for the screen ("Windows 資格情報マネージャー"...).
    fn store(&self) -> &'static str;
}

/// A home's id: random, written once to `home/home-id`, never changed (moving the home keeps
/// it). Every secret name holds it, so two homes on one OS account never share a key.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HomeId(String);

const HOME_ID: &str = "home-id";

impl HomeId {
    /// Reads the home's id, creating it on first use. Two processes creating it at once agree:
    /// the id is linked into place only if none is there yet.
    pub fn load(home: &Path) -> Result<Self, String> {
        let path = home.join(HOME_ID);
        let fail = |e: std::io::Error| format!("home id: {}", e.kind());
        if let Some(id) = Self::read(&path) {
            return Ok(id);
        }
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).map_err(|e| format!("home id: {e}"))?;
        let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
        std::fs::create_dir_all(home).map_err(fail)?;
        let tmp = home.join(format!("{HOME_ID}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, &id).map_err(fail)?;
        let linked = std::fs::hard_link(&tmp, &path);
        std::fs::remove_file(&tmp).ok();
        match linked {
            Ok(()) => Ok(Self(id)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Self::read(&path).ok_or_else(|| "home id: the file is not an id".into())
            }
            Err(e) => Err(fail(e)),
        }
    }

    fn read(path: &Path) -> Option<Self> {
        let t = std::fs::read_to_string(path).ok()?;
        let t = t.trim();
        (t.len() == 32 && t.bytes().all(|c| c.is_ascii_hexdigit())).then(|| Self(t.to_owned()))
    }
}

/// What a secret is bound to. Only the constructors below make one, so a key cannot be named
/// without its home, nor a connection's key without the origin it is sent to. The parts are
/// length-prefixed, so a part holding the separator cannot make two names meet.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SecretName(String);

impl SecretName {
    /// A connection's key: the key's id (the connection name in the TUI and GUI) and the origin
    /// of the `base_url` it is sent to. Another origin is another secret, so changing a
    /// connection's host asks for the key again.
    pub fn provider(home: &HomeId, name: &str, base_url: &str) -> Result<Self, String> {
        Ok(Self::of(home, "provider", &[name, &origin(base_url)?]))
    }

    /// A setting an extension unit marked secret. An installed unit gives its `install` id (the
    /// state table's), so the same id installed again is another unit and reads none of it; a
    /// built-in unit has none.
    pub fn unit(home: &HomeId, id: &str, install: Option<&str>, key: &str) -> Self {
        match install {
            Some(i) => Self::of(home, "unit", &[id, i, key]),
            None => Self::of(home, "unit", &[id, key]),
        }
    }

    /// An MCP server's environment variable or header.
    pub fn mcp(home: &HomeId, server: &str, var: &str) -> Self {
        Self::of(home, "mcp", &[server, var])
    }

    /// A name recorded in the state table before its secret was stored (`ext::record_secret`),
    /// read back to delete it. Only the state table's functions rebuild one.
    pub(crate) fn recorded(text: &str) -> Self {
        Self(text.to_owned())
    }

    fn of(home: &HomeId, kind: &str, parts: &[&str]) -> Self {
        let mut s = format!("{}:{kind}", home.0);
        for p in parts {
            s.push_str(&format!(":{}:{p}", p.len()));
        }
        Self(s)
    }

    /// The canonical text a store keys on (it may hash it further).
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Names only: a name is not a secret, but keep the habit of never printing these types whole.
impl std::fmt::Debug for SecretName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretName({})", self.0)
    }
}

/// `scheme://host[:port]`, lowercase, default port dropped; a URL without a host is refused.
fn origin(base_url: &str) -> Result<String, String> {
    let u = url::Url::parse(base_url.trim()).map_err(|_| {
        "the connection has no valid URL, so its key has nowhere to be bound".to_owned()
    })?;
    match u.origin() {
        o @ url::Origin::Tuple(..) => Ok(o.ascii_serialization()),
        url::Origin::Opaque(_) => Err("the connection's URL has no host".into()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn home(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("log10-homeid-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        d
    }

    #[test]
    fn a_home_keeps_one_id_and_two_homes_differ() {
        let (a, b) = (home("a"), home("b"));
        let ia = HomeId::load(&a).unwrap();
        assert_eq!(HomeId::load(&a).unwrap(), ia);
        assert_ne!(HomeId::load(&b).unwrap(), ia);
        // Same connection and URL, two homes: two secrets.
        let n = |h: &HomeId| SecretName::provider(h, "x", "https://api.example.com").unwrap();
        assert_ne!(n(&ia), n(&HomeId::load(&b).unwrap()));
        // A damaged id file is not silently replaced.
        std::fs::write(a.join(HOME_ID), "not an id").unwrap();
        assert!(HomeId::load(&a).is_err());
        for d in [a, b] {
            std::fs::remove_dir_all(d).ok();
        }
    }

    #[test]
    fn a_provider_key_is_bound_to_the_origin_only() {
        let d = home("origin");
        let h = HomeId::load(&d).unwrap();
        let p = |n: &str, u: &str| SecretName::provider(&h, n, u);
        let a = p("x", "https://API.example.com:443/v1/").unwrap();
        assert_eq!(a, p("x", "https://api.example.com/other").unwrap());
        for other in [
            "http://api.example.com/v1",
            "https://api.example.com:8443/v1",
            "https://evil.example.com/v1",
        ] {
            assert_ne!(a, p("x", other).unwrap(), "{other}");
        }
        assert_ne!(a, p("y", "https://api.example.com").unwrap());
        assert!(p("x", "").is_err());
        assert!(p("x", "mailto:a@b").is_err());
        assert_ne!(
            SecretName::unit(&h, "a:1", None, "b"),
            SecretName::unit(&h, "a", None, "1:b")
        );
        assert_ne!(
            SecretName::unit(&h, "a", None, "b"),
            SecretName::mcp(&h, "a", "b")
        );
        // Installed again under the same id: another install id, another name.
        assert_ne!(
            SecretName::unit(&h, "a", Some("i1"), "b"),
            SecretName::unit(&h, "a", Some("i2"), "b")
        );
        assert_ne!(
            SecretName::unit(&h, "a", Some("i1"), "b"),
            SecretName::unit(&h, "a", None, "b")
        );
        std::fs::remove_dir_all(d).ok();
    }
}
