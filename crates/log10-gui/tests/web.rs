//! Who may use the browser-served shell, against the real executable on loopback. Each test has its
//! own home. The executable is copied there: next to `log10` it would start a Host that outlives
//! the test. The socket tests send only `save` (it writes `gui-state.json` in that home) and
//! `ready`; the last test drives the page in the installed Edge or Chrome over CDP.
#![allow(clippy::indexing_slicing, reason = "JSON values read in tests")]
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Served {
    home: PathBuf,
    gui: Child,
    /// `127.0.0.1:<port>`.
    at: String,
    port: u16,
    /// The launch token (the fragment of the URL in `gui-web.url`).
    token: String,
}

impl Drop for Served {
    fn drop(&mut self) {
        self.gui.kill().ok();
        self.gui.wait().ok();
        std::fs::remove_dir_all(&self.home).ok();
    }
}

fn serve() -> Res<Served> {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let home = std::env::temp_dir().join(format!("log10-gui-web-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&home)?;
    let exe = home.join(format!("log10-gui{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_log10-gui"), &exe)?;
    let mut cmd = Command::new(&exe);
    // `ready` fetches the model lists of every provider with a key; none may be contacted here.
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .ends_with("_API_KEY")
        {
            cmd.env_remove(key);
        }
    }
    let gui = cmd
        .args(["--web", "--port", "0", "--home"])
        .arg(&home)
        .current_dir(&home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let mut s = Served {
        home,
        gui,
        at: String::new(),
        port: 0,
        token: String::new(),
    };
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if let Ok(url) = std::fs::read_to_string(s.home.join("gui-web.url"))
            && let Some((at, rest)) = url.strip_prefix("http://").and_then(|u| u.split_once('/'))
        {
            s.port = at.rsplit(':').next().unwrap_or_default().parse()?;
            s.at = at.to_owned();
            s.token = rest.strip_prefix('#').unwrap_or_default().to_owned();
            return Ok(s);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("log10-gui did not start".into())
}

impl Served {
    fn request(&self, head: &str) -> Res<(TcpStream, String)> {
        let mut c = TcpStream::connect(("127.0.0.1", self.port))?;
        c.set_read_timeout(Some(Duration::from_secs(20)))?;
        c.write_all(head.as_bytes())?;
        let (mut got, mut b) = (Vec::new(), [0u8; 1]);
        while !got.ends_with(b"\r\n\r\n") && c.read(&mut b)? == 1 {
            got.extend_from_slice(&b);
        }
        Ok((c, String::from_utf8(got)?))
    }

    /// A WebSocket handshake; the socket if it was accepted, and the status line.
    fn open(&self, host: &str, origin: Option<&str>) -> Res<(TcpStream, String)> {
        let origin = origin.map_or_else(String::new, |o| format!("Origin: {o}\r\n"));
        let (c, head) = self.request(&format!(
            "GET /ws HTTP/1.1\r\nHost: {host}\r\n{origin}Upgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        ))?;
        Ok((c, head.lines().next().unwrap_or_default().to_owned()))
    }

    fn own_origin(&self) -> String {
        format!("http://{}", self.at)
    }

    /// An accepted handshake from the shell's own page.
    fn page(&self) -> Res<TcpStream> {
        let (c, status) = self.open(&self.at, Some(&self.own_origin()))?;
        assert!(status.contains("101"), "{status}");
        Ok(c)
    }

    fn saved(&self, what: &str) -> bool {
        std::fs::read_to_string(self.home.join("gui-state.json")).is_ok_and(|s| s.contains(what))
    }

    /// Waits for the save to arrive.
    fn obeyed(&self, what: &str) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if self.saved(what) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }
}

/// A masked text frame, as a browser sends it.
fn say(c: &mut TcpStream, text: &str) -> std::io::Result<()> {
    let mask = [1u8, 2, 3, 4];
    let len = u8::try_from(text.len()).map_err(std::io::Error::other)?;
    assert!(len < 126);
    let mut f = vec![0x81, 0x80 | len];
    f.extend_from_slice(&mask);
    f.extend(text.bytes().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    c.write_all(&f)
}

fn save(c: &mut TcpStream, what: &str) -> std::io::Result<()> {
    say(c, &format!("{{\"t\":\"save\",\"state\":\"{what}\"}}"))
}

/// Reads until the server ends the connection; the bytes before that. A reset is an end too: the
/// server may close with bytes of ours unread.
fn until_closed(c: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let (mut all, mut b) = (Vec::new(), [0u8; 256]);
    loop {
        match c.read(&mut b) {
            Ok(0) => return Ok(all),
            Ok(n) => all.extend(b.iter().take(n)),
            Err(e) if e.kind() == ErrorKind::ConnectionReset => return Ok(all),
            Err(e) if e.kind() == ErrorKind::ConnectionAborted => return Ok(all),
            Err(e) => return Err(e),
        }
    }
}

/// The connection was ended and nothing was done for it: no save, and no look for a Host
/// (`serve.log` is the first thing that leaves).
fn refused(s: &Served, c: &mut TcpStream, what: &str) -> Res {
    until_closed(c)?;
    std::thread::sleep(Duration::from_millis(200));
    assert!(!s.saved(what), "the message was obeyed");
    assert!(!s.home.join("serve.log").exists(), "the Host link started");
    Ok(())
}

#[test]
fn the_websocket_needs_this_servers_exact_host_and_origin() -> Res {
    let s = serve()?;
    let (me, own) = (s.at.clone(), s.own_origin());
    let next = format!("127.0.0.1:{}", s.port.wrapping_add(1));
    let evil = format!("evil.test:{}", s.port);
    let local = format!("localhost:{}", s.port);
    let cases: [(&str, &str, Option<String>); 9] = [
        ("no Origin", &me, None),
        ("another site", &me, Some("http://evil.test".into())),
        ("Origin: null", &me, Some("null".into())),
        ("another port", &me, Some(format!("http://{next}"))),
        ("https", &me, Some(format!("https://{me}"))),
        (
            "a rebound name, Host and Origin agree",
            &evil,
            Some(format!("http://{evil}")),
        ),
        (
            "another port, Host and Origin agree",
            &next,
            Some(format!("http://{next}")),
        ),
        (
            "localhost, Host and Origin agree",
            &local,
            Some(format!("http://{local}")),
        ),
        ("a rebound Host, our Origin", &evil, Some(own)),
    ];
    for (name, host, origin) in cases {
        let (_, status) = s.open(host, origin.as_deref())?;
        assert!(status.contains("403"), "{name}: {status}");
    }
    Ok(())
}

#[test]
fn the_launch_url_carries_a_long_random_token_in_its_fragment() -> Res {
    let (a, b) = (serve()?, serve()?);
    assert_eq!(a.token.len(), 64, "{}", a.token);
    assert!(a.token.bytes().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a.token, b.token);
    Ok(())
}

#[test]
fn a_command_before_the_token_is_not_handled() -> Res {
    let s = serve()?;
    let mut c = s.page()?;
    save(&mut c, "early")?;
    // The right token afterwards does not help.
    say(&mut c, &s.token).ok();
    save(&mut c, "early").ok();
    refused(&s, &mut c, "early")
}

#[test]
fn a_wrong_token_is_refused_with_its_own_close_code() -> Res {
    let s = serve()?;
    let mut flipped = s.token.clone();
    flipped.pop();
    flipped.push(if s.token.ends_with('0') { '1' } else { '0' });
    for wrong in ["", "x", &flipped, &format!("{}0", s.token)] {
        let mut c = s.page()?;
        // The page sends what it has queued right behind the token.
        say(&mut c, wrong)?;
        save(&mut c, "wrong").ok();
        // 4401 tells the page to ask for the new URL instead of retrying forever.
        let got = until_closed(&mut c)?;
        assert_eq!(got, [0x88, 2, 0x11, 0x31], "{wrong:?}");
        refused(&s, &mut c, "wrong")?;
    }
    Ok(())
}

#[test]
fn a_connection_that_sends_no_token_times_out() -> Res {
    let s = serve()?;
    let mut c = s.page()?;
    let t = Instant::now();
    // The read timeout of `request` is the upper bound: past it, this is an error.
    refused(&s, &mut c, "never")?;
    assert!(t.elapsed() < Duration::from_secs(15));
    Ok(())
}

#[test]
fn the_token_admits_the_page_and_admits_it_again_after_a_reconnect() -> Res {
    let s = serve()?;
    for round in ["first", "again"] {
        let mut c = s.page()?;
        say(&mut c, &s.token)?;
        save(&mut c, round)?;
        assert!(s.obeyed(round), "{round}");
        // A new socket is a new Shell, silent until `ready`; its first answer is the saved state.
        say(&mut c, "{\"t\":\"ready\"}")?;
        let (mut got, mut b) = (Vec::new(), [0u8; 256]);
        while !String::from_utf8_lossy(&got).contains(round) {
            let n = c.read(&mut b)?;
            assert!(n > 0, "closed before the saved state");
            got.extend(b.iter().take(n));
        }
    }
    Ok(())
}

#[test]
fn files_need_this_servers_exact_host_and_cannot_be_framed() -> Res {
    let s = serve()?;
    let get = |host: &str, path: &str| -> Res<String> {
        let (_, head) = s.request(&format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n"))?;
        Ok(head)
    };
    for host in [
        format!("evil.test:{}", s.port),
        format!("localhost:{}", s.port),
        "127.0.0.1".into(),
        format!("127.0.0.1:{}", s.port.wrapping_add(1)),
    ] {
        for path in ["/", "/licenses.txt", "/user.css", "/none"] {
            let head = get(&host, path)?;
            assert!(head.starts_with("HTTP/1.1 403"), "{host}{path}: {head}");
        }
    }
    let (_, head) = s.request("GET / HTTP/1.1\r\n\r\n")?;
    assert!(head.starts_with("HTTP/1.1 403"), "no Host: {head}");
    for path in ["/", "/licenses.txt", "/none"] {
        let head = get(&s.at, path)?;
        assert!(!head.starts_with("HTTP/1.1 403"), "{path}: {head}");
        assert!(head.contains("frame-ancestors 'none'"), "{path}: {head}");
        assert!(!head.contains(&s.token), "{path}");
    }
    Ok(())
}

/// The installed Edge or Chrome, headless, on a profile of its own; driven over CDP.
struct Browser {
    child: Child,
    profile: PathBuf,
    ws: tungstenite::WebSocket<TcpStream>,
    next: u64,
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
        std::fs::remove_dir_all(&self.profile).ok();
    }
}

impl Browser {
    /// `None` when no browser is installed (the test then says so and passes).
    fn open() -> Res<Option<Self>> {
        let Ok(exe) = log10_browser::cell::pick(log10_browser::cell::installed(), None) else {
            return Ok(None);
        };
        let profile = std::env::temp_dir().join(format!("log10-gui-cdp-{}", std::process::id()));
        std::fs::remove_dir_all(&profile).ok();
        std::fs::create_dir_all(&profile)?;
        let child = Command::new(exe)
            .args([
                "--headless=new",
                "--disable-gpu",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-extensions",
                "--remote-debugging-port=0",
            ])
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let end = Instant::now() + Duration::from_secs(20);
        let (port, path) = loop {
            if let Ok(t) = std::fs::read_to_string(profile.join("DevToolsActivePort")) {
                let mut l = t.lines();
                if let (Some(p), Some(path)) =
                    (l.next().and_then(|p| p.parse::<u16>().ok()), l.next())
                {
                    break (p, path.to_owned());
                }
            }
            if Instant::now() > end {
                return Err("the browser opened no DevTools endpoint".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let tcp = TcpStream::connect(("127.0.0.1", port))?;
        tcp.set_read_timeout(Some(Duration::from_secs(30)))?;
        let (ws, _) = tungstenite::client(format!("ws://127.0.0.1:{port}{path}"), tcp)
            .map_err(|e| e.to_string())?;
        Ok(Some(Self {
            child,
            profile,
            ws,
            next: 0,
        }))
    }

    /// One CDP command (on a page's `session`), its `result`.
    fn call(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: serde_json::Value,
    ) -> Res<serde_json::Value> {
        self.next += 1;
        let id = self.next;
        let mut m = serde_json::json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            m["sessionId"] = s.into();
        }
        self.ws.send(tungstenite::Message::text(m.to_string()))?;
        loop {
            if let tungstenite::Message::Text(t) = self.ws.read()? {
                let v: serde_json::Value = serde_json::from_str(t.as_str())?;
                if v["id"] == id {
                    if let Some(e) = v.get("error") {
                        return Err(format!("{method}: {e}").into());
                    }
                    return Ok(v["result"].clone());
                }
            }
        }
    }
}

/// What a page script on the shell's own origin can do with the token in its URL (a hijacked
/// page): every message below is one the page could send, and none may install, approve, add a
/// rule or a key, or read outside the workspaces (extensions.md §3.2, §6.7; P7).
const HIJACK: &str = r#"(async () => {
  const outside = OUTSIDE;
  const got = [];
  const ws = new WebSocket(`ws://${location.host}/ws`);
  ws.onmessage = e => { got.push(...JSON.parse(e.data)); ws.send('{"t":"ack"}'); };
  await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = no; });
  ws.send(window.__token);
  const send = m => ws.send(JSON.stringify(m));
  const wait = ms => new Promise(r => setTimeout(r, ms));
  send({t: "ready"});
  await wait(800);
  const home = (got.find(m => m.t === "workspace") || {}).path;
  send({t: "propose", file: {home: "settings.json"}, text: '{"rules":[{"tool":"*","value":"allow"}]}'});
  send({t: "propose", file: {home: "keys/openai"}, text: "sk-test"});
  send({t: "command", id: 7, cmd: {set_secret: {provider: "openai", value: "sk-test"}}});
  send({t: "ext", op: {op: "approve", id: "acme", hash: "b3:00"}});
  send({t: "ext", op: {op: "add", source: "github:someone/acme"}});
  send({t: "ext", op: {op: "update", id: "acme"}});
  send({t: "read", file: {place: {workspace: outside, path: "secret.txt"}}});
  send({t: "read", file: {place: {workspace: home, path: "inside.txt"}}});
  await wait(1500);
  ws.close();
  return JSON.stringify(got);
})()"#;

#[test]
fn a_page_script_in_a_real_browser_cannot_raise_trust_or_read_outside() -> Res {
    let Some(mut b) = Browser::open()? else {
        writeln!(std::io::stderr(), "no Edge or Chrome installed: not run")?;
        return Ok(());
    };
    let s = serve()?;
    std::fs::write(s.home.join("inside.txt"), "inside")?;
    let outside = std::env::temp_dir().join(format!("log10-gui-outside-{}", std::process::id()));
    std::fs::create_dir_all(&outside)?;
    std::fs::write(outside.join("secret.txt"), "secret")?;
    let target = b.call(
        None,
        "Target.createTarget",
        serde_json::json!({"url": "about:blank"}),
    )?;
    let session = b.call(
        None,
        "Target.attachToTarget",
        serde_json::json!({"targetId": target["targetId"], "flatten": true}),
    )?["sessionId"]
        .as_str()
        .ok_or("no session")?
        .to_owned();
    // The page's boot script takes the token out of the URL; a script that runs first (as an
    // injected one would) keeps it.
    b.call(Some(&session), "Page.enable", serde_json::json!({}))?;
    b.call(
        Some(&session),
        "Page.addScriptToEvaluateOnNewDocument",
        serde_json::json!({"source": "window.__token = location.hash.slice(1);"}),
    )?;
    b.call(
        Some(&session),
        "Page.navigate",
        serde_json::json!({"url": format!("http://{}/#{}", s.at, s.token)}),
    )?;
    std::thread::sleep(Duration::from_millis(300));
    let end = Instant::now() + Duration::from_secs(20);
    while b.call(
        Some(&session),
        "Runtime.evaluate",
        serde_json::json!({"expression": "document.readyState", "returnByValue": true}),
    )?["result"]["value"]
        != "complete"
    {
        assert!(Instant::now() < end, "the page did not load");
        std::thread::sleep(Duration::from_millis(100));
    }
    let script = HIJACK.replace("OUTSIDE", &serde_json::to_string(&outside)?);
    let r = b.call(
        Some(&session),
        "Runtime.evaluate",
        serde_json::json!({"expression": script, "awaitPromise": true, "returnByValue": true}),
    )?;
    let got: Vec<serde_json::Value> =
        serde_json::from_str(r["result"]["value"].as_str().ok_or("no answer")?)?;
    std::fs::remove_dir_all(&outside).ok();
    let refused = got.iter().filter(|m| m["t"] == "refused").count();
    assert!(refused >= 6, "every trust-raising message refused: {got:?}");
    assert!(
        !got.iter().any(|m| m["t"] == "written"),
        "nothing written: {got:?}"
    );
    assert!(!s.home.join("settings.json").exists(), "no rule added");
    assert!(
        !s.home.join("extensions.json").exists(),
        "nothing installed"
    );
    let file = |name: &str| {
        got.iter()
            .find(|m| m["t"] == "file" && m["file"]["place"]["path"] == name)
            .cloned()
            .unwrap_or_default()
    };
    let out = file("secret.txt");
    assert!(
        out["text"].is_null() && out["error"].is_string(),
        "outside the workspaces: {out}"
    );
    assert_eq!(file("inside.txt")["text"], "inside", "{got:?}");
    Ok(())
}
