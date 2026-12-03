//! The Host's own outbound GET (the `web` tools, design §3.4): the one place besides the cell's
//! relay that reaches the net, and like it, only with a Grant. In the order of the design: the
//! grant is redeemed against exactly this call (tool, touch, arguments), the host is resolved
//! once, loopback, private, link-local and metadata addresses are refused, and the connection
//! goes to those addresses only. A redirect is not followed: its target is another host, which
//! is another disclosure and so another call through the gate.

use crate::egress::internal;
use crate::error::Error;
use bytes::Bytes;
use http::header::{ACCEPT, ACCEPT_ENCODING, HOST, USER_AGENT};
use http::{HeaderName, HeaderValue};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use log10_kernel::grant::Grant;
use log10_kernel::key::{Subject, canonical_target};
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

const TOTAL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub status: u16,
    pub content_type: String,
    /// The `Location` of a redirect.
    pub location: Option<String>,
    /// At most the `max` bytes asked for.
    pub body: Vec<u8>,
    pub truncated: bool,
    /// Every response header with a text value, names in lower case.
    pub headers: Vec<(String, String)>,
}

/// The most requests one granted call may make to its host (an MCP handshake and its call).
const CHAIN_MAX: usize = 6;

/// A request: headers added as given, and a body (`POST` when it is not empty).
pub type Next = (Vec<(String, String)>, Vec<u8>);

/// Where a granted call may connect: its host, resolved once and pinned.
struct Target {
    tls: bool,
    host: String,
    path: String,
    addrs: Vec<SocketAddr>,
}

pub struct HttpFetch {
    tls: OnceLock<Result<Arc<rustls::ClientConfig>, String>>,
    /// Tests only: plain `http://` and loopback.
    lax: bool,
}

fn refuse(m: impl Into<String>) -> String {
    format!("refused: {}", m.into())
}

impl HttpFetch {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            tls: OnceLock::new(),
            lax: false,
        })
    }

    fn tls_config(&self) -> Result<&Arc<rustls::ClientConfig>, String> {
        self.tls
            .get_or_init(|| crate::model::client_config().map_err(|e| e.to_string()))
            .as_ref()
            .map_err(Clone::clone)
    }

    #[cfg(test)]
    pub(crate) fn lax() -> Result<Self, Error> {
        Ok(Self {
            lax: true,
            ..Self::new()?
        })
    }

    /// Redeems the grant for this call and fixes where it may connect.
    async fn target(&self, grant: Grant, subject: &Subject, url: &str) -> Result<Target, String> {
        grant
            .redeem(subject)
            .map_err(|_| refuse("the grant is for another call"))?;
        let u = url::Url::parse(url).map_err(|e| refuse(format!("bad url: {e}")))?;
        let tls = match u.scheme() {
            "https" => true,
            "http" if self.lax => false,
            s => return Err(refuse(format!("only https is fetched, not {s}"))),
        };
        let host = u.host_str().ok_or_else(|| refuse("the url has no host"))?;
        // What was approved is this host and no other.
        let want = canonical_target(&format!("net:{host}"));
        if want.as_deref() != Some(subject.touch().target.0.as_str()) {
            return Err(refuse(
                "the url is not at the host the call was approved for",
            ));
        }
        let port = u.port_or_known_default().ok_or_else(|| refuse("no port"))?;
        let lookup_name = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((lookup_name, port))
            .await
            .map_err(|e| format!("dns: {e}"))?
            .collect();
        if addrs.is_empty() || (!self.lax && addrs.iter().any(|a| internal(a.ip()))) {
            return Err(refuse("the host resolves to an internal address"));
        }
        let path = match u.query() {
            Some(q) => format!("{}?{q}", u.path()),
            None => u.path().to_owned(),
        };
        Ok(Target {
            tls,
            host: host.to_owned(),
            path,
            addrs,
        })
    }

    async fn once(
        &self,
        t: &Target,
        headers: &[(String, String)],
        body: Vec<u8>,
        max: usize,
    ) -> Result<Fetched, String> {
        self.once_within(t, headers, body, max, TOTAL).await
    }

    async fn once_within(
        &self,
        t: &Target,
        headers: &[(String, String)],
        body: Vec<u8>,
        max: usize,
        limit: Duration,
    ) -> Result<Fetched, String> {
        let work = async {
            let tcp = TcpStream::connect(t.addrs.as_slice())
                .await
                .map_err(|e| format!("connect: {e}"))?;
            if t.tls {
                let tls = Arc::clone(self.tls_config()?);
                let sni = t
                    .host
                    .strip_prefix('[')
                    .and_then(|h| h.strip_suffix(']'))
                    .unwrap_or(&t.host);
                let name = rustls::pki_types::ServerName::try_from(sni.to_owned())
                    .map_err(|_| refuse("invalid host name"))?;
                let s = TlsConnector::from(tls)
                    .connect(name, tcp)
                    .await
                    .map_err(|e| format!("tls: {e}"))?;
                exchange(s, &t.host, &t.path, headers, body, max).await
            } else {
                exchange(tcp, &t.host, &t.path, headers, body, max).await
            }
        };
        timeout(limit, work)
            .await
            .map_err(|_| "timed out".to_owned())?
    }

    /// GETs `url` for the Host itself, with no grant: only to `hosts`, a list fixed in code (an
    /// extension's archive, a pinned library), never a host a model or a page named. Each hop is
    /// resolved once and refused at an internal address; a redirect is followed (at most 5) only
    /// to another host of the list. A body over `max` bytes, or another status than 200, fails.
    pub async fn get_pinned(
        &self,
        url: &str,
        hosts: &[&str],
        max: usize,
    ) -> Result<Vec<u8>, String> {
        let mut u = url::Url::parse(url).map_err(|e| refuse(format!("bad url: {e}")))?;
        for _ in 0..=5 {
            let tls = match u.scheme() {
                "https" => true,
                "http" if self.lax => false,
                s => return Err(refuse(format!("only https is fetched, not {s}"))),
            };
            let host = u.host_str().ok_or_else(|| refuse("the url has no host"))?;
            if !hosts.contains(&host) {
                return Err(refuse(format!("{host} is not a host log10 downloads from")));
            }
            let port = u.port_or_known_default().ok_or_else(|| refuse("no port"))?;
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
                .await
                .map_err(|e| format!("dns: {e}"))?
                .collect();
            if addrs.is_empty() || (!self.lax && addrs.iter().any(|a| internal(a.ip()))) {
                return Err(refuse("the host resolves to an internal address"));
            }
            let path = match u.query() {
                Some(q) => format!("{}?{q}", u.path()),
                None => u.path().to_owned(),
            };
            let t = Target {
                tls,
                host: host.to_owned(),
                path,
                addrs,
            };
            // A whole archive may take longer than one page.
            let f = self
                .once_within(&t, &[], Vec::new(), max, Duration::from_secs(300))
                .await?;
            match (f.status, f.location) {
                (200, _) if f.truncated => return Err(format!("more than {max} bytes")),
                (200, _) => return Ok(f.body),
                (301 | 302 | 303 | 307 | 308, Some(to)) => {
                    u = u
                        .join(&to)
                        .map_err(|e| refuse(format!("bad redirect: {e}")))?;
                }
                (s, _) => return Err(format!("HTTP {s}")),
            }
        }
        Err(refuse("too many redirects"))
    }

    /// GET `url` for the call `subject` names, whose grant is `grant`. `headers` are added as
    /// given (a search key). The body is cut at `max` bytes.
    pub async fn get(
        &self,
        grant: Grant,
        subject: &Subject,
        url: &str,
        headers: &[(String, String)],
        max: usize,
    ) -> Result<Fetched, String> {
        let t = self.target(grant, subject, url).await?;
        self.once(&t, headers, Vec::new(), max).await
    }

    /// POSTs to `url`, and then to the same url again as long as `next` asks for another
    /// request (an MCP handshake takes three). The one grant is for the whole call: every
    /// request goes to the one pinned host, at most [`CHAIN_MAX`] of them.
    pub async fn post_chain(
        &self,
        grant: Grant,
        subject: &Subject,
        url: &str,
        first: Next,
        next: &mut dyn FnMut(&[Fetched]) -> Option<Next>,
        max: usize,
    ) -> Result<Vec<Fetched>, String> {
        let t = self.target(grant, subject, url).await?;
        let mut done = Vec::new();
        let mut req = Some(first);
        while let Some((headers, body)) = req.take() {
            if done.len() == CHAIN_MAX {
                return Err(refuse("too many requests for one call"));
            }
            done.push(self.once(&t, &headers, body, max).await?);
            req = next(&done);
        }
        Ok(done)
    }

    /// POSTs once to `url` under the one grant; a rate limit (429, 503, 529) is sent again to the
    /// same pinned host after the model wires' backoff, at most 3 sends in all. Other answers,
    /// errors included, are returned as they are: a billed call is not repeated on a guess.
    #[allow(
        clippy::too_many_arguments,
        reason = "the grant, its call and the request"
    )]
    pub async fn post_retry(
        &self,
        grant: Grant,
        subject: &Subject,
        url: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
        max: usize,
        sleep: &crate::model::Sleep,
    ) -> Result<Fetched, String> {
        let t = self.target(grant, subject, url).await?;
        let (mut attempt, mut waited) = (0u32, Duration::ZERO);
        loop {
            let r = self.once(&t, headers, body.clone(), max).await?;
            let after = r
                .headers
                .iter()
                .find(|(k, _)| k == "retry-after")
                .map(|(_, v)| v.as_str());
            let e = crate::model::classify(r.status, after, std::time::SystemTime::now(), "");
            let wait = match e {
                crate::error::ModelError::RateLimited { .. } if attempt + 1 < 3 => {
                    crate::model::backoff(attempt, u64::from(std::process::id()), &e, waited)
                }
                _ => None,
            };
            let Some(d) = wait else { return Ok(r) };
            sleep(d).await;
            waited += d;
            attempt += 1;
        }
    }
}

/// Where artifact libraries come from (owner's decision, 2026-12-02).
pub const CDN_HOST: &str = "cdn.jsdelivr.net";
/// The largest library file (Mermaid is about 5.8 MB).
pub const LIB_LIMIT: usize = 8 * 1024 * 1024;

/// SHA-256 of `bytes` in lower-case hex, from the TLS provider already built in.
pub fn sha256(bytes: &[u8]) -> Option<String> {
    use rustls::crypto::hash::HashAlgorithm;
    let provider = rustls_rustcrypto::provider();
    let hash = provider
        .cipher_suites
        .iter()
        .filter_map(|s| s.tls13())
        .map(|s| s.common.hash_provider)
        .find(|h| h.algorithm() == HashAlgorithm::SHA256)?;
    Some(
        hash.hash(bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// `Command::Library` (extensions.md §6.6): the jsDelivr npm file `npm` placed in
/// `home/cache/artifact-runtime/<sha256>`, downloaded through [`HttpFetch::get_pinned`] (that one
/// host) unless the cache holds it already, and kept only when its SHA-256 is `sha256`.
pub async fn place_library(home: &std::path::Path, npm: &str, sha256: &str) -> Result<(), String> {
    let f = HttpFetch::new().map_err(|e| e.to_string())?;
    place_library_from(
        home,
        npm,
        sha256,
        &f,
        &format!("https://{CDN_HOST}"),
        CDN_HOST,
    )
    .await
}

async fn place_library_from(
    home: &std::path::Path,
    npm: &str,
    want: &str,
    f: &HttpFetch,
    base: &str,
    host: &str,
) -> Result<(), String> {
    let path_ok = (1..=200).contains(&npm.len())
        && !npm
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
        && npm
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"@._/-".contains(&b));
    let hash_ok = want.len() == 64
        && want
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !path_ok || !hash_ok {
        return Err(refuse("not a pinned library (npm path and SHA-256)"));
    }
    let file = home.join("cache/artifact-runtime").join(want);
    if std::fs::read(&file)
        .ok()
        .and_then(|b| sha256(&b))
        .as_deref()
        == Some(want)
    {
        return Ok(());
    }
    let body = f
        .get_pinned(&format!("{base}/npm/{npm}"), &[host], LIB_LIMIT)
        .await?;
    if sha256(&body).as_deref() != Some(want) {
        return Err(format!("{npm} is not the pinned file"));
    }
    let fail = |e: std::io::Error| format!("{}: {}", file.display(), e.kind());
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d).map_err(fail)?;
    }
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, &body).map_err(fail)?;
    std::fs::rename(&tmp, &file).map_err(fail)
}

async fn exchange<I>(
    io: I,
    host: &str,
    path: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
    max: usize,
) -> Result<Fetched, String>
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let post = !body.is_empty();
    let mut b = http::Request::builder()
        .method(if post { "POST" } else { "GET" })
        .uri(if path.is_empty() { "/" } else { path })
        .header(HOST, host)
        .header(ACCEPT_ENCODING, "identity")
        .header(USER_AGENT, "log10");
    if !post {
        b = b.header(
            ACCEPT,
            "text/html, text/plain, application/json;q=0.9, */*;q=0.1",
        );
    }
    for (k, v) in headers {
        let name = HeaderName::try_from(k.as_str()).map_err(|_| refuse("bad header name"))?;
        let mut v = HeaderValue::from_str(v).map_err(|_| refuse("bad header value"))?;
        v.set_sensitive(true);
        b = b.header(name, v);
    }
    let req = b
        .body(Full::new(Bytes::from(body)))
        .map_err(|e| format!("request: {e}"))?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| format!("http: {e}"))?;
    tokio::spawn(async move { drop(conn.await) });
    let resp = sender
        .send_request(req)
        .await
        .map_err(|e| format!("send: {e}"))?;
    let status = resp.status().as_u16();
    let text = |n: http::header::HeaderName| {
        resp.headers()
            .get(n)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let all: Vec<(String, String)> = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect();
    let content_type = text(http::header::CONTENT_TYPE).unwrap_or_default();
    let location = text(http::header::LOCATION);
    let mut body = resp.into_body();
    let (mut out, mut truncated) = (Vec::new(), false);
    while let Some(f) = body.frame().await {
        let f = f.map_err(|e| format!("read: {e}"))?;
        if let Ok(d) = f.into_data() {
            let room = max.saturating_sub(out.len());
            if d.len() > room {
                out.extend_from_slice(d.get(..room).unwrap_or_default());
                truncated = true;
                break;
            }
            out.extend_from_slice(&d);
        }
    }
    Ok(Fetched {
        status,
        content_type,
        location,
        body: out,
        truncated,
        headers: all,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::host::root_mandate;
    use log10_kernel::decide::Rules;
    use log10_kernel::grant;
    use log10_proto::{Class, Json, Labels, Mode, Target, Touch};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn subject(host: &str, args: &str) -> Subject {
        let t = Touch {
            target: Target(format!("net:{host}")),
            class: Class::Read,
        };
        Subject::new("web_fetch", &t, &Json(args.into()), &[], "/w")
    }

    fn grant_for(s: &Subject) -> Grant {
        grant::authorize(
            s,
            &Rules::default(),
            &Labels::default(),
            &root_mandate(Mode::Full),
        )
        .unwrap_or_else(|_| panic!("a full-mode grant"))
    }

    /// One answer over plain HTTP; returns the port.
    async fn server(reply: &'static str) -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            drop(s.read(&mut buf).await);
            s.write_all(reply.as_bytes()).await.unwrap();
            s.shutdown().await.ok();
        });
        port
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_granted_get_returns_the_body_cut_at_the_limit() {
        let port = server("HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 10\r\nconnection: close\r\n\r\n0123456789").await;
        let f = HttpFetch::lax().unwrap();
        let host = "127.0.0.1";
        let s = subject(host, "{}");
        let url = format!("http://{host}:{port}/x?q=1");
        let r = f.get(grant_for(&s), &s, &url, &[], 4).await.unwrap();
        assert_eq!(
            (r.status, r.body.as_slice(), r.truncated),
            (200, &b"0123"[..], true)
        );
        assert_eq!(r.content_type, "text/plain");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_pinned_get_follows_redirects_only_inside_its_hosts() {
        let f = HttpFetch::lax().unwrap();
        let hosts = ["127.0.0.1"];
        let port =
            server("HTTP/1.1 200 OK\r\ncontent-length: 3\r\nconnection: close\r\n\r\nzip").await;
        let ok = f
            .get_pinned(&format!("http://127.0.0.1:{port}/a.zip"), &hosts, 10)
            .await
            .unwrap();
        assert_eq!(ok, b"zip");
        let port = server("HTTP/1.1 302 Found\r\nlocation: http://evil.test/x\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
        let e = f
            .get_pinned(&format!("http://127.0.0.1:{port}/a.zip"), &hosts, 10)
            .await
            .unwrap_err();
        assert!(e.contains("evil.test is not a host"), "{e}");
        let e = f
            .get_pinned("http://localhost/x", &hosts, 10)
            .await
            .unwrap_err();
        assert!(e.contains("not a host"), "{e}");
        let port = server("HTTP/1.1 200 OK\r\ncontent-length: 20\r\nconnection: close\r\n\r\n01234567890123456789").await;
        let e = f
            .get_pinned(&format!("http://127.0.0.1:{port}/a.zip"), &hosts, 10)
            .await
            .unwrap_err();
        assert!(e.contains("more than 10"), "{e}");
    }

    /// Only a file whose SHA-256 is the pinned one is placed; a name the cache could be steered
    /// with is refused before any request.
    #[tokio::test(flavor = "current_thread")]
    async fn a_library_is_kept_only_with_its_pinned_hash() {
        let home = crate::testutil::tmp("library");
        let f = HttpFetch::lax().unwrap();
        let good = sha256(b"abc").unwrap();
        let at = |port: u16| format!("http://127.0.0.1:{port}");
        for (npm, h) in [
            ("../x", good.as_str()),
            ("a/b", "ABC"),
            ("A/b", good.as_str()),
        ] {
            let e = place_library_from(&home, npm, h, &f, &at(1), "127.0.0.1")
                .await
                .unwrap_err();
            assert!(e.contains("not a pinned library"), "{e}");
        }
        let port =
            server("HTTP/1.1 200 OK\r\ncontent-length: 3\r\nconnection: close\r\n\r\nabd").await;
        let e = place_library_from(&home, "x@1/x.js", &good, &f, &at(port), "127.0.0.1")
            .await
            .unwrap_err();
        assert!(e.contains("not the pinned file"), "{e}");
        assert!(!home.join("cache/artifact-runtime").join(&good).exists());
        let port =
            server("HTTP/1.1 200 OK\r\ncontent-length: 3\r\nconnection: close\r\n\r\nabc").await;
        place_library_from(&home, "x@1/x.js", &good, &f, &at(port), "127.0.0.1")
            .await
            .unwrap();
        let kept = std::fs::read(home.join("cache/artifact-runtime").join(&good)).unwrap();
        assert_eq!(kept, b"abc");
        // Cached: no request now (nothing listens on port 1).
        place_library_from(&home, "x@1/x.js", &good, &f, &at(1), "127.0.0.1")
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_redirect_is_reported_not_followed() {
        let port = server("HTTP/1.1 302 Found\r\nlocation: https://other.example/\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
        let f = HttpFetch::lax().unwrap();
        let s = subject("127.0.0.1", "{}");
        let r = f
            .get(
                grant_for(&s),
                &s,
                &format!("http://127.0.0.1:{port}/"),
                &[],
                100,
            )
            .await
            .unwrap();
        assert_eq!(
            (r.status, r.location.as_deref()),
            (302, Some("https://other.example/"))
        );
    }

    /// One grant covers a chain of requests to the one host; each answer shapes the next.
    #[tokio::test(flavor = "current_thread")]
    async fn a_chain_of_posts_spends_one_grant_on_one_host() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            for n in 0..2 {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let k = s.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(buf.get(..k).unwrap_or_default()).into_owned();
                assert!(req.starts_with("POST /rpc "), "{req}");
                let body = format!("answer{n}");
                let r = format!(
                    "HTTP/1.1 200 OK
mcp-session-id: sess
content-length: {}
connection: close

{body}",
                    body.len()
                );
                s.write_all(r.as_bytes()).await.unwrap();
                s.shutdown().await.ok();
            }
        });
        let f = HttpFetch::lax().unwrap();
        let s = subject("127.0.0.1", "{}");
        let url = format!("http://127.0.0.1:{port}/rpc");
        let mut next = |done: &[Fetched]| {
            (done.len() == 1).then(|| {
                let sid = done[0]
                    .headers
                    .iter()
                    .find(|(k, _)| k == "mcp-session-id")
                    .map(|(_, v)| v.clone())
                    .unwrap();
                (vec![("mcp-session-id".to_owned(), sid)], b"{}".to_vec())
            })
        };
        let r = f
            .post_chain(
                grant_for(&s),
                &s,
                &url,
                (vec![], b"{}".to_vec()),
                &mut next,
                100,
            )
            .await
            .unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(
            (r[0].body.as_slice(), r[1].body.as_slice()),
            (&b"answer0"[..], &b"answer1"[..])
        );
    }

    /// A rate limit is sent again under the one grant; any other answer is returned as it is.
    #[tokio::test(flavor = "current_thread")]
    async fn a_rate_limited_post_is_sent_again_and_an_error_is_not() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            for status in ["429 Too Many Requests", "529 Overloaded", "500 Oops"] {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                drop(s.read(&mut buf).await);
                let r = format!(
                    "HTTP/1.1 {status}\r\nretry-after: 0\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                );
                s.write_all(r.as_bytes()).await.unwrap();
                s.shutdown().await.ok();
            }
        });
        let f = HttpFetch::lax().unwrap();
        let s = subject("127.0.0.1", "{}");
        let sleep = crate::model::tokio_sleep();
        let r = f
            .post_retry(
                grant_for(&s),
                &s,
                &format!("http://127.0.0.1:{port}/v1"),
                &[],
                b"{}".to_vec(),
                100,
                &sleep,
            )
            .await
            .unwrap();
        assert_eq!(r.status, 500);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn it_refuses_what_the_grant_was_not_for_and_what_is_internal() {
        let strict = HttpFetch::new().unwrap();
        let s = subject("example.org", "{\"url\":\"a\"}");
        let other = subject("example.org", "{\"url\":\"b\"}");
        let e = strict
            .get(grant_for(&s), &other, "https://example.org/", &[], 10)
            .await
            .unwrap_err();
        assert!(e.contains("another call"), "{e}");
        // The URL's host must be the approved host.
        let e = strict
            .get(grant_for(&s), &s, "https://evil.example/", &[], 10)
            .await
            .unwrap_err();
        assert!(e.contains("approved"), "{e}");
        // Plain http, and an internal address, are refused even with a grant.
        let e = strict
            .get(grant_for(&s), &s, "http://example.org/", &[], 10)
            .await
            .unwrap_err();
        assert!(e.contains("only https"), "{e}");
        let lo = subject("127.0.0.1", "{}");
        let e = strict
            .get(grant_for(&lo), &lo, "https://127.0.0.1/", &[], 10)
            .await
            .unwrap_err();
        assert!(e.contains("internal"), "{e}");
    }
}
