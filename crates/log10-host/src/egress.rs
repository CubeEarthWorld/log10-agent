//! Network egress (design §3.4, unit C3): everything reaches the net only through here. Like
//! every port that leaves the cell, it takes a Grant by value.
//!
//! The cell's relay (`log10_cell::relay`, started by the executor from `LOG10_PROXY_PIPE`) carries
//! each TCP connection of the cell's tools to the session's pipe (Windows) or socket (Unix); the
//! tools find it through `HTTP(S)_PROXY`. Here each connection is one `CONNECT host:port`, taken
//! in the design's order: the gate (`net:<host>` Read: outside contact is disclosure, §3.3) → one
//! DNS lookup → those addresses only (pinned) → loopback, private, link-local and metadata
//! addresses refused. The tunnel carries the cell's bytes unchanged: nothing is ever added, so no
//! secret of the Host reaches relayed traffic. Allowed traffic marks the session `external`.

use crate::error::Error;
use crate::host::Host;
use crate::model::Model;
use crate::store::Store;
use futures_util::future::LocalBoxFuture;
use log10_kernel::grant::Grant;
use log10_proto::SessionId;
use std::net::{IpAddr, SocketAddr};
use std::rc::Rc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// The Host's own requests (web tools, HTTP MCP). Contract: `send` refuses a request its grant
/// was not made for (tool, Touch, arguments), then resolves the destination once, pins it,
/// refuses internal addresses and sends.
#[allow(
    async_fn_in_trait,
    reason = "generic use only; hosts run on one current_thread runtime"
)]
pub trait Egress {
    async fn send(&self, req: Request, grant: Grant) -> Result<Response, Error>;
}

/// The tool name relayed connections are judged under: a rule naming it (with `net:<host>`)
/// pre-allows a package registry.
pub const RELAY: &str = "egress";

/// Canonical `Subject` for an egress `CONNECT host:port` request, shared by the gate and `relay_with`.
pub(crate) fn relay_subject(host: &str, port: u16) -> log10_kernel::key::Subject {
    let touch = log10_proto::Touch {
        target: log10_proto::Target(format!("net:{host}")),
        class: log10_proto::Class::Read,
    };
    let args = log10_proto::Json(serde_json::json!({"host": host, "port": port}).to_string());
    log10_kernel::key::Subject::new(RELAY, &touch, &args, &[], "")
}
/// Longest CONNECT head accepted.
const HEAD_MAX: usize = 8 * 1024;
/// How long one pinned address may take to answer.
const DIAL: Duration = Duration::from_secs(10);

/// Decides one outbound connection of a cell.
pub trait Gate {
    fn allow<'a>(&'a self, host: &'a str, port: u16) -> LocalBoxFuture<'a, Result<Grant, String>>;
}

/// A session's gate: [`Host::authorize_net`].
pub struct SessionGate<S: Store, M: Model> {
    pub host: Rc<Host<S, M>>,
    pub session: SessionId,
}

impl<S: Store, M: Model> Gate for SessionGate<S, M> {
    fn allow<'a>(&'a self, host: &'a str, port: u16) -> LocalBoxFuture<'a, Result<Grant, String>> {
        Box::pin(self.host.authorize_net(&self.session, host, port))
    }
}

/// An address the cell must never reach: loopback, private, link-local (the cloud metadata
/// service is 169.254.169.254 and fd00:ec2::254), shared, reserved, multicast, and the IPv6
/// forms that embed such an IPv4 address.
pub fn internal(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [x, y, z, _] = a.octets();
            a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || a.is_multicast()
                || a.is_documentation()
                || x == 0
                || x >= 240
                || (x == 100 && (64..128).contains(&y))
                || (x == 192 && y == 0 && z == 0)
                || (x == 198 && (y == 18 || y == 19))
        }
        IpAddr::V6(a) => {
            let [s0, s1, s2, _, _, _, s6, s7] = a.segments();
            let v4 = |hi: u16, lo: u16| {
                let [a, b] = hi.to_be_bytes();
                let [c, d] = lo.to_be_bytes();
                internal(IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d)))
            };
            a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (s0 & 0xfe00) == 0xfc00
                || (s0 & 0xffc0) == 0xfe80
                || (s0 & 0xffc0) == 0xfec0
                || a.to_ipv4().is_some_and(|v| internal(IpAddr::V4(v)))
                || (s0 == 0x64 && s1 == 0xff9b && v4(s6, s7))
                || (s0 == 0x2002 && v4(s1, s2))
                || (s0 == 0x2001 && s1 == 0x0db8)
                || (s0 == 0x2001 && s1 == 0)
        }
    }
}

/// `CONNECT host:port HTTP/1.x` → (lower-case host without a trailing dot, port).
fn target(head: &str) -> Option<(String, u16)> {
    let mut words = head.lines().next()?.split(' ');
    let (method, authority, version) = (words.next()?, words.next()?, words.next()?);
    if method != "CONNECT" || !version.starts_with("HTTP/1.") || words.next().is_some() {
        return None;
    }
    let (host, port) = authority.rsplit_once(':')?;
    let port = port.parse::<u16>().ok().filter(|p| *p != 0)?;
    if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        let v6 = v6.parse::<std::net::Ipv6Addr>().ok()?;
        return Some((format!("[{v6}]"), port));
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let name = |c: u8| c.is_ascii_alphanumeric() || b".-_".contains(&c);
    let ok = !host.is_empty() && host.len() <= 253 && host.bytes().all(name);
    ok.then_some((host, port))
}

/// The request head and the bytes that came after it.
async fn read_head<S: AsyncRead + Unpin>(s: &mut S) -> Result<(String, Vec<u8>), String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = s.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("closed before the request head".into());
        }
        buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(p + 4);
            return Ok((String::from_utf8_lossy(&buf).into_owned(), rest));
        }
        if buf.len() > HEAD_MAX {
            return Err("request head too long".into());
        }
    }
}

async fn answer<S: AsyncWrite + Unpin>(s: &mut S, status: &str, why: &str) -> Result<(), String> {
    let why = why.replace(['\r', '\n'], " ");
    let msg = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{why}",
        why.len()
    );
    s.write_all(msg.as_bytes()).await.ok();
    Err(format!("{status}: {why}"))
}

/// Serves one relayed connection to its end. `Err` says why it was refused or broke.
pub async fn relay<S, G>(s: S, gate: &G) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
    G: Gate + ?Sized,
{
    relay_with(s, gate, internal).await
}

async fn relay_with<S, G>(mut s: S, gate: &G, refuse: fn(IpAddr) -> bool) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
    G: Gate + ?Sized,
{
    let (head, early) = tokio::time::timeout(DIAL, read_head(&mut s))
        .await
        .map_err(|_| "timed out reading request head".to_owned())??;
    let Some((host, port)) = target(&head) else {
        return answer(&mut s, "405 Method Not Allowed", "only CONNECT host:port").await;
    };
    // The rules first: a refused host is not even looked up.
    let grant = match gate.allow(&host, port).await {
        Ok(g) => g,
        Err(why) => return answer(&mut s, "403 Forbidden", &why).await,
    };
    // Grants carry the kernel's canonical target (IDNA, IPv6 compressed); redeem checks tool,
    // touch (including Class::Read), and args_hash.
    let subject = relay_subject(&host, port);
    if grant.redeem(&subject).is_err() {
        return answer(&mut s, "403 Forbidden", "the grant is for something else").await;
    }
    // One lookup; every address it gave is checked, and only those are dialled.
    let addrs: Vec<SocketAddr> =
        match tokio::net::lookup_host((host.trim_start_matches('[').trim_end_matches(']'), port))
            .await
        {
            Ok(a) => a.collect(),
            Err(e) => return answer(&mut s, "502 Bad Gateway", &format!("{host}: {e}")).await,
        };
    if let Some(a) = addrs.iter().find(|a| refuse(a.ip())) {
        let why = format!("{host} is an internal address ({})", a.ip());
        return answer(&mut s, "403 Forbidden", &why).await;
    }
    let mut up = None;
    for a in &addrs {
        if let Ok(Ok(t)) = tokio::time::timeout(DIAL, TcpStream::connect(a)).await {
            up = Some(t);
            break;
        }
    }
    let Some(mut up) = up else {
        return answer(
            &mut s,
            "502 Bad Gateway",
            &format!("{host}:{port} unreachable"),
        )
        .await;
    };
    let e = |e: std::io::Error| e.to_string();
    s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await
        .map_err(e)?;
    up.write_all(&early).await.map_err(e)?;
    tokio::io::copy_bidirectional(&mut s, &mut up)
        .await
        .map(drop)
        .map_err(e)
}

/// Serves the session's egress pipe (`log10_cell::windows::egress_pipe`: the owner and the
/// session's container only) until it fails. Runs in a `LocalSet`.
#[cfg(windows)]
pub async fn serve_pipe(session: &str, gate: Rc<dyn Gate>) -> std::io::Result<()> {
    let make = |first| log10_cell::windows::egress_pipe(session, first);
    serve_pipe_with(make, gate, internal).await
}

/// [`serve_pipe`] over pipes `make` creates (`first` for the first instance), refusing the
/// addresses `refuse` names. Production passes [`internal`]; a test passes a narrower one to
/// reach a loopback server.
#[cfg(windows)]
pub async fn serve_pipe_with(
    make: impl Fn(bool) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer>,
    gate: Rc<dyn Gate>,
    refuse: fn(IpAddr) -> bool,
) -> std::io::Result<()> {
    let mut server = make(true)?;
    loop {
        server.connect().await?;
        let conn = std::mem::replace(&mut server, make(false)?);
        let gate = Rc::clone(&gate);
        tokio::task::spawn_local(async move { relay_with(conn, gate.as_ref(), refuse).await });
    }
}

/// Serves a cell's egress socket, made with `log10_cell::ipc::unix_listener` in a directory
/// only the cell's mount exposes. Runs in a `LocalSet`.
#[cfg(unix)]
pub async fn serve_unix(l: tokio::net::UnixListener, gate: Rc<dyn Gate>) -> std::io::Result<()> {
    loop {
        let (conn, _) = l.accept().await?;
        let gate = Rc::clone(&gate);
        tokio::task::spawn_local(async move { relay(conn, gate.as_ref()).await });
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]
mod tests {
    use super::*;
    use crate::host::{Front, Input, Role, Start};
    use crate::store::FsStore;
    use crate::testutil::{MemCell, Scripted, call, calls, seal, text, tmp};
    use crate::tool::{Cx, Extension, Output, Tool};
    use log10_proto::{
        Approver, Callers, Choice, Class, EXTERNAL, Entry, Json, Mode, OperatorId, Part, RoleName,
        Scope, Target, ToolSpec, Touch,
    };
    use serde_json::{Value, json};
    use tokio::io::duplex;
    use tokio::net::TcpListener;

    #[test]
    fn internal_addresses_are_recognised() {
        for a in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd00:ec2::254",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::a00:1",
            "2002:a00:1::",
        ] {
            assert!(internal(a.parse().unwrap()), "{a}");
        }
        for a in ["1.1.1.1", "140.82.112.3", "2606:4700::1111"] {
            assert!(!internal(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn only_connect_with_a_host_and_port_is_a_target() {
        let t = |s: &str| target(s);
        assert_eq!(
            t("CONNECT Crates.IO.:443 HTTP/1.1\r\n"),
            Some(("crates.io".into(), 443))
        );
        assert_eq!(t("CONNECT [::1]:80 HTTP/1.1"), Some(("[::1]".into(), 80)));
        for bad in [
            "GET http://x/ HTTP/1.1",
            "CONNECT x HTTP/1.1",
            "CONNECT x:0 HTTP/1.1",
            "CONNECT a b:1 HTTP/1.1",
            "CONNECT a/b:1 HTTP/1.1",
            "CONNECT a:b:1 HTTP/1.1",
        ] {
            assert_eq!(t(bad), None, "{bad}");
        }
    }

    /// Allows the hosts it lists, with a grant made for exactly that touch.
    struct Allow(Vec<&'static str>);

    impl Gate for Allow {
        fn allow<'a>(
            &'a self,
            host: &'a str,
            port: u16,
        ) -> LocalBoxFuture<'a, Result<Grant, String>> {
            Box::pin(async move {
                if !self.0.contains(&host) {
                    return Err(format!("denied: {host} is not allowed"));
                }
                let s = relay_subject(host, port);
                let rules = log10_kernel::decide::Rules::default();
                let m = log10_proto::Mandate {
                    view: log10_proto::View {
                        workspace: log10_proto::Workspace::Rw,
                        hidden: Default::default(),
                        readonly: Default::default(),
                        labelled: Default::default(),
                    },
                    mode: Mode::Full,
                    rules: Vec::new(),
                    budget: log10_proto::Budget {
                        tokens: u64::MAX,
                        deadline_ms: None,
                        agents: u32::MAX,
                        concurrency: u32::MAX,
                        writers: u32::MAX,
                        questions: u32::MAX,
                    },
                };
                log10_kernel::grant::authorize(&s, &rules, &Default::default(), &m)
                    .map_err(|v| format!("{v:?}"))
            })
        }
    }

    /// An upstream that records what it received and answers "pong".
    async fn upstream() -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut got = vec![0u8; 11];
            s.read_exact(&mut got).await.unwrap();
            s.write_all(b"pong").await.unwrap();
            got
        });
        (port, h)
    }

    /// Sends `head` (and "hello world" with it) through a relay; returns everything it answered.
    async fn through(head: String, gate: Allow, refuse: fn(IpAddr) -> bool) -> String {
        let (mut client, server) = duplex(1 << 16);
        let talk = async move {
            client
                .write_all(format!("{head}\r\n\r\nhello world").as_bytes())
                .await
                .unwrap();
            let mut out = Vec::new();
            let mut b = [0u8; 256];
            while let Ok(Ok(n)) =
                tokio::time::timeout(Duration::from_secs(5), client.read(&mut b)).await
            {
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&b[..n]);
                if out.ends_with(b"pong") {
                    break;
                }
            }
            out
        };
        let (_, out) = tokio::join!(relay_with(server, &gate, refuse), talk);
        String::from_utf8_lossy(&out).into_owned()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_allowed_host_is_tunnelled_byte_for_byte() {
        let (port, got) = upstream().await;
        // Loopback stands in for a public host here; `relay` itself refuses it (next test).
        let out = through(
            format!("CONNECT localhost:{port} HTTP/1.1\r\nProxy-Authorization: x"),
            Allow(vec!["localhost"]),
            |_| false,
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        assert!(out.ends_with("pong"), "{out}");
        // Exactly the cell's bytes after the head: nothing added (no credentials).
        assert_eq!(got.await.unwrap(), b"hello world");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn internal_addresses_and_refused_hosts_get_no_connection() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let all = || {
            Allow(vec![
                "127.0.0.1",
                "localhost",
                "10.0.0.1",
                "169.254.169.254",
                "[::ffff:127.0.0.1]",
            ])
        };
        for host in [
            "127.0.0.1",
            "localhost",
            "10.0.0.1",
            "169.254.169.254",
            "[::ffff:127.0.0.1]",
        ] {
            let out = through(format!("CONNECT {host}:{port} HTTP/1.1"), all(), internal).await;
            assert!(
                out.starts_with("HTTP/1.1 403") && out.contains("internal"),
                "{host}: {out}"
            );
        }
        // The gate refuses before any lookup (a lookup of `.invalid` would be a 502).
        let out = through(
            "CONNECT nowhere.invalid:443 HTTP/1.1".into(),
            all(),
            internal,
        )
        .await;
        assert!(
            out.starts_with("HTTP/1.1 403") && out.contains("not allowed"),
            "{out}"
        );
        let out = through("GET http://x/ HTTP/1.1".into(), all(), internal).await;
        assert!(out.starts_with("HTTP/1.1 405"), "{out}");
        // Nothing ever reached the listener.
        let none = tokio::time::timeout(Duration::from_millis(100), l.accept()).await;
        assert!(none.is_err(), "a refused connection was dialled");
    }

    /// The relay's way in on Windows: a named pipe the cell's relay opens.
    #[cfg(windows)]
    #[tokio::test(flavor = "current_thread")]
    async fn the_pipe_serves_connect_like_the_cells_relay_sends_it() {
        let (port, got) = upstream().await;
        let name = format!(r"\\.\pipe\log10-egress-test-{}", std::process::id());
        let n2 = name.clone();
        let make = move |first| log10_cell::ipc::pipe_server(&n2, "D:P(A;;GA;;;OW)", first);
        let gate: Rc<dyn Gate> = Rc::new(Allow(vec!["localhost"]));
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async move {
                tokio::task::spawn_local(serve_pipe_with(make, gate, |_| false));
                tokio::task::yield_now().await;
                let mut c = tokio::net::windows::named_pipe::ClientOptions::new()
                    .open(&name)
                    .unwrap();
                c.write_all(
                    format!("CONNECT localhost:{port} HTTP/1.1\r\n\r\nhello world").as_bytes(),
                )
                .await
                .unwrap();
                let mut out = Vec::new();
                let mut b = [0u8; 256];
                while !out.ends_with(b"pong") {
                    let n = c.read(&mut b).await.unwrap();
                    assert!(n > 0, "{}", String::from_utf8_lossy(&out));
                    out.extend_from_slice(&b[..n]);
                }
                assert!(out.starts_with(b"HTTP/1.1 200"));
            })
            .await;
        assert_eq!(got.await.unwrap(), b"hello world");
    }

    /// `t` touches the cell; it stands in for the command that used the relay.
    struct Inside(ToolSpec);

    impl Tool for Inside {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        fn touches(&self, _: &Value) -> Vec<Touch> {
            vec![Touch {
                target: Target("cell:".into()),
                class: Class::Change,
            }]
        }
        fn run<'a>(&'a self, _: Value, _: Vec<Grant>, _: Cx<'a>) -> LocalBoxFuture<'a, Output> {
            Box::pin(async { Output::ok("fetched") })
        }
    }

    struct Ext;

    impl Extension for Ext {
        fn id(&self) -> &str {
            "x"
        }
        fn tools(&self) -> Vec<Rc<dyn Tool>> {
            vec![Rc::new(Inside(ToolSpec {
                name: "t".into(),
                summary: "t".into(),
                schema: Json(r#"{"type":"object"}"#.into()),
                callers: Callers::Both,
                retryable: false,
                paths: Vec::new(),
            }))]
        }
    }

    async fn session(
        mode: Mode,
        approver: Approver,
        model: Scripted,
    ) -> Rc<Host<FsStore, Scripted>> {
        let root = tmp("egress");
        let store = Rc::new(FsStore::open(root.join("store")).unwrap());
        let role = Role {
            name: RoleName("general".into()),
            system: "test".into(),
            extensions: vec!["x".into()],
        };
        let h = Host::new(
            store,
            Rc::new(model),
            seal(),
            root.join("home"),
            vec![Rc::new(Ext)],
            vec![role],
        )
        .unwrap();
        let op = seal().operator(OperatorId("me".into()), RoleName("admin".into()));
        let start = Start {
            role: RoleName("general".into()),
            model: "m".into(),
            mode: Some(mode),
            approver: Some(approver),
            workspace: root.join("ws"),
            front: Front::Interactive,
            cell: Rc::new(MemCell::default()),
            cell_kind: "none",
        };
        h.start(&op, SessionId("s".into()), start).await.unwrap();
        Rc::new(h)
    }

    fn gate(h: &Rc<Host<FsStore, Scripted>>) -> SessionGate<FsStore, Scripted> {
        SessionGate {
            host: Rc::clone(h),
            session: SessionId("s".into()),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_unknown_host_is_refused_headless_and_allowed_in_full() {
        let h = session(Mode::Normal, Approver::None, Scripted::default()).await;
        let e = gate(&h).allow("example.com", 443).await.unwrap_err();
        assert!(e.contains("denied"), "{e}");
        let h = session(Mode::ReadOnly, Approver::None, Scripted::default()).await;
        assert!(gate(&h).allow("example.com", 443).await.is_err());
        let h = session(Mode::Full, Approver::None, Scripted::default()).await;
        let g = gate(&h).allow("example.com", 443).await.unwrap();
        assert_eq!(
            (g.tool(), g.touch().target.0.as_str()),
            (RELAY, "net:example.com")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_person_is_asked_and_relayed_traffic_marks_the_next_result_external() {
        let model = Scripted::new(vec![calls(vec![call("c1", "t", json!({}))]), text("ok")]);
        let h = session(Mode::Normal, Approver::Human, model).await;
        let op = seal().operator(OperatorId("me".into()), RoleName("admin".into()));
        let g = gate(&h);
        let asked = g.allow("crates.io", 443);
        tokio::pin!(asked);
        let answered = loop {
            tokio::select! {
                r = &mut asked => break r,
                () = tokio::task::yield_now() => {
                    if let Some(c) = h.cards().pop() {
                        let i = &c.instances[0];
                        assert_eq!(i.touch.target.0, "net:crates.io");
                        h.answer(&op, c.request.clone(), i.key.clone(), Choice::Allow, Scope::Once)
                            .await
                            .unwrap();
                    }
                }
            }
        };
        drop(answered.unwrap());
        let input = Input::Operator(&op, vec![Part::Text("go".into())]);
        h.run(&SessionId("s".into()), Some(input)).await.unwrap();
        let labels: Vec<_> = h
            .entries(&SessionId("s".into()))
            .unwrap()
            .into_iter()
            .filter_map(|e| match e {
                Entry::Result { labels, .. } => Some(labels),
                _ => None,
            })
            .collect();
        assert_eq!(labels.len(), 1);
        assert!(labels[0].0.iter().any(|l| l.0 == EXTERNAL), "{labels:?}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn relay_with_refuses_mismatched_class_or_args() {
        struct BadClassGate;
        impl Gate for BadClassGate {
            fn allow<'a>(
                &'a self,
                host: &'a str,
                port: u16,
            ) -> LocalBoxFuture<'a, Result<Grant, String>> {
                Box::pin(async move {
                    let touch = Touch {
                        target: Target(format!("net:{host}")),
                        class: Class::Commit,
                    };
                    let args = Json(serde_json::json!({"host": host, "port": port}).to_string());
                    let s = log10_kernel::key::Subject::new(RELAY, &touch, &args, &[], "");
                    let rules = log10_kernel::decide::Rules::default();
                    let m = log10_proto::Mandate {
                        view: log10_proto::View {
                            workspace: log10_proto::Workspace::Rw,
                            hidden: Default::default(),
                            readonly: Default::default(),
                            labelled: Default::default(),
                        },
                        mode: Mode::Full,
                        rules: Vec::new(),
                        budget: log10_proto::Budget {
                            tokens: u64::MAX,
                            deadline_ms: None,
                            agents: u32::MAX,
                            concurrency: u32::MAX,
                            questions: u32::MAX,
                            writers: u32::MAX,
                        },
                    };
                    Ok(
                        log10_kernel::grant::authorize(&s, &rules, &Default::default(), &m)
                            .unwrap(),
                    )
                })
            }
        }

        tokio::task::LocalSet::new()
            .run_until(async {
                let (mut client, server) = duplex(1024);
                let srv = tokio::task::spawn_local(async move {
                    relay_with(server, &BadClassGate, |_| false).await
                });
                client
                    .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n")
                    .await
                    .unwrap();
                let mut resp = Vec::new();
                client.read_to_end(&mut resp).await.unwrap();
                assert!(srv.await.unwrap().is_err());
                let head = String::from_utf8_lossy(&resp);
                assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
            })
            .await;
    }

    #[test]
    fn teredo_prefix_is_internal() {
        let teredo: IpAddr = "2001:0000:4136:e378:8000:63bf:3fff:fdd2".parse().unwrap();
        let teredo2: IpAddr = "2001:0000:1234::1".parse().unwrap();
        let public_v6: IpAddr = "2001:0001::1".parse().unwrap();
        assert!(internal(teredo));
        assert!(internal(teredo2));
        assert!(!internal(public_v6));
    }
}
