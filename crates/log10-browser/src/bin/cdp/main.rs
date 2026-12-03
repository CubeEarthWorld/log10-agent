//! `log10-browser-cdp`: the CDP engine of the `browser` extension (design §3.12). It runs inside
//! an engine cell of its own, borrows the installed Chrome or Edge executable only (a fresh
//! profile in the cell, never the user's), and points it at the Host's egress through
//! [`proxy`]. It speaks the engine port's JSONL on stdio (see `log10_browser::port`).
//!
//! Policy the engine applies in the browser: only `http` and `https` load (other schemes,
//! internal pages and DevTools fail); a main-frame document of another origin than the page's,
//! a form post, a non-GET request while an agent action settles, and a download are asked of
//! the Host's gate (`ask`), and only while a call runs: with no call, they fail.

mod cdp;
mod proxy;

use cdp::Cdp;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const READ_JS: &str = include_str!("read.js");
/// How long one browser command may take.
const COMMAND: Duration = Duration::from_secs(30);
/// How long a navigation may take before the call answers anyway.
const LOAD: Duration = Duration::from_secs(20);
/// After a click or a key, non-GET requests count as the agent's submit for this long.
const ACTING: Duration = Duration::from_secs(2);
const WIDTH: u32 = 1280;
const HEIGHT: u32 = 900;

struct Tab {
    target: String,
    session: String,
    url: String,
    title: String,
    /// The origin the main frame shows (`None` on `about:blank`).
    origin: Option<String>,
    /// The origin the agent's `open` or an allowed ask approved for the next document.
    approved: Option<String>,
    /// The isolated world of the last `read`; gone when the page navigates.
    world: Option<i64>,
    loading: bool,
}

struct Engine {
    cdp: Cdp,
    tabs: Vec<Tab>,
    current: usize,
    host: Receiver<String>,
    stash: VecDeque<String>,
    /// The Host's call being served; asks are possible only then.
    call: Option<u64>,
    asks: u64,
    acting_until: Option<Instant>,
    notes: Vec<String>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            writeln!(std::io::stderr(), "log10-browser-cdp: {e}").ok();
            ExitCode::FAILURE
        }
    }
}

fn arg(name: &str) -> Option<String> {
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == name {
            return it.next();
        }
    }
    None
}

fn say(v: &Value) -> Result<(), String> {
    let mut o = std::io::stdout().lock();
    writeln!(o, "{v}")
        .and_then(|()| o.flush())
        .map_err(|e| e.to_string())
}

/// Waits for the browser's `DevToolsActivePort` file: (port, browser endpoint path).
fn devtools(profile: &Path, browser: &mut std::process::Child) -> Result<(u16, String), String> {
    let f = profile.join("DevToolsActivePort");
    let end = Instant::now() + LOAD;
    while Instant::now() < end {
        if let Ok(t) = std::fs::read_to_string(&f) {
            let mut l = t.lines();
            if let (Some(p), Some(path)) = (l.next().and_then(|p| p.parse().ok()), l.next()) {
                return Ok((p, path.to_owned()));
            }
        }
        if let Ok(Some(s)) = browser.try_wait() {
            return Err(format!("the browser exited at start ({s})"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("the browser did not open its DevTools endpoint".into())
}

/// The browser's arguments: a fresh profile, and all its traffic through the proxy on `port`.
fn browser_args(profile: &Path, port: u16) -> Vec<String> {
    [
        "--headless=new",
        // The engine's cell is the sandbox: Chrome's own cannot nest inside an AppContainer.
        "--no-sandbox",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-extensions",
        "--disable-sync",
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-features=BackForwardCache,Translate,MediaRouter",
        "--remote-debugging-port=0",
        &format!("--user-data-dir={}", profile.display()),
        &format!("--proxy-server=http://127.0.0.1:{port}"),
        // Loopback goes through the proxy too, so the egress refuses it.
        "--proxy-bypass-list=<-loopback>",
        // WebRTC's UDP ignores the proxy; with this, only what the proxy carries may be used.
        "--webrtc-ip-handling-policy=disable_non_proxied_udp",
        &format!("--window-size={WIDTH},{HEIGHT}"),
        "about:blank",
    ]
    .map(str::to_owned)
    .into()
}

fn run() -> Result<(), String> {
    let exe = arg("--browser").ok_or("--browser EXE is required")?;
    let profile = PathBuf::from(arg("--profile").ok_or("--profile DIR is required")?);
    let pipe = std::env::var("LOG10_PROXY_PIPE")
        .map_err(|_| "no egress pipe: the engine runs only inside its cell")?;
    #[cfg(windows)]
    let port = proxy::start(pipe).map_err(|e| format!("proxy: {e}"))?;
    #[cfg(not(windows))]
    let port: u16 = return Err(format!("no engine cell on this platform yet ({pipe})"));
    std::fs::create_dir_all(&profile).map_err(|e| format!("profile: {e}"))?;
    std::fs::remove_file(profile.join("DevToolsActivePort")).ok();
    let mut browser = std::process::Command::new(&exe)
        .args(browser_args(&profile, port))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start {exe}: {e}"))?;
    let r = serve(&profile, &mut browser);
    browser.kill().ok();
    browser.wait().ok();
    r
}

fn serve(profile: &Path, browser: &mut std::process::Child) -> Result<(), String> {
    let (port, path) = devtools(profile, browser)?;
    let cdp = Cdp::connect(port, &path)?;
    let (tx, host) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(l) = line else { break };
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    let mut e = Engine {
        cdp,
        tabs: Vec::new(),
        current: 0,
        host,
        stash: VecDeque::new(),
        call: None,
        asks: 0,
        acting_until: None,
        notes: Vec::new(),
    };
    let version = e.call(None, "Browser.getVersion", json!({}))?;
    e.call(None, "Target.setDiscoverTargets", json!({"discover": true}))?;
    e.call(
        None,
        "Target.setAutoAttach",
        json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
    )?;
    let downloads = profile.with_file_name("downloads");
    e.call(
        None,
        "Browser.setDownloadBehavior",
        json!({"behavior": "allowAndName", "downloadPath": downloads, "eventsEnabled": true}),
    )?;
    e.pump_for(Duration::from_millis(300))?;
    if e.tabs.is_empty() {
        e.call(None, "Target.createTarget", json!({"url": "about:blank"}))?;
        let end = Instant::now() + Duration::from_secs(5);
        while e.tabs.is_empty() && Instant::now() < end {
            e.pump(Duration::from_millis(50))?;
        }
    }
    say(&json!({"ready": true, "browser": version.get("product")}))?;
    loop {
        let line = match e.stash.pop_front() {
            Some(l) => l,
            None => match e.host.recv_timeout(Duration::from_millis(20)) {
                Ok(l) => l,
                Err(RecvTimeoutError::Timeout) => {
                    e.pump(Duration::from_millis(5))?;
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            },
        };
        e.request(&line)?;
    }
}

fn origin_of(url: &str) -> Option<(String, String)> {
    let u = url::Url::parse(url).ok()?;
    Some((u.scheme().to_owned(), u.origin().ascii_serialization()))
}

fn web(scheme: &str) -> bool {
    scheme == "http" || scheme == "https"
}

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

impl Engine {
    fn tab(&self) -> Result<&Tab, String> {
        self.tabs
            .get(self.current)
            .ok_or_else(|| "no tab is open".into())
    }

    fn tab_mut(&mut self) -> Result<&mut Tab, String> {
        self.tabs
            .get_mut(self.current)
            .ok_or_else(|| "no tab is open".into())
    }

    fn by_session(&mut self, session: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.session == session)
    }

    /// A command and its answer; events meanwhile are handled in order.
    fn call(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let id = self.cdp.send(session, method, params)?;
        let end = Instant::now() + COMMAND;
        while Instant::now() < end {
            let Some(m) = self.cdp.read(Duration::from_millis(200))? else {
                continue;
            };
            if m.get("id").and_then(Value::as_u64) == Some(id) {
                return match m.get("error") {
                    Some(e) => Err(format!("{method}: {}", s(e, "message"))),
                    None => Ok(m.get("result").cloned().unwrap_or(Value::Null)),
                };
            }
            if m.get("method").is_some() {
                self.event(&m)?;
            }
        }
        Err(format!("{method}: the browser did not answer in time"))
    }

    fn send(&mut self, session: &str, method: &str, params: Value) -> Result<(), String> {
        self.cdp.send(Some(session), method, params).map(drop)
    }

    fn pump(&mut self, wait: Duration) -> Result<(), String> {
        if let Some(m) = self.cdp.read(wait)?
            && m.get("method").is_some()
        {
            self.event(&m)?;
        }
        Ok(())
    }

    fn pump_for(&mut self, d: Duration) -> Result<(), String> {
        let end = Instant::now() + d;
        while Instant::now() < end {
            self.pump(Duration::from_millis(20))?;
        }
        Ok(())
    }

    /// Asks the Host's gate about `web:<origin>`; false when refused or no call is running.
    fn ask(&mut self, class: &str, origin: &str, why: &str, url: &str) -> Result<bool, String> {
        let Some(id) = self.call else {
            self.notes.push(format!(
                "blocked a {why} to {origin}: the page did it with no call running"
            ));
            return Ok(false);
        };
        self.asks += 1;
        let q = self.asks;
        say(
            &json!({"ask": q, "id": id, "target": format!("web:{origin}"), "class": class, "why": why, "url": url}),
        )?;
        loop {
            let Ok(line) = self.host.recv() else {
                return Ok(false);
            };
            let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            if v.get("answer").and_then(Value::as_u64) == Some(q) {
                let allow = v.get("allow").and_then(Value::as_bool) == Some(true);
                if !allow {
                    self.notes
                        .push(format!("refused: {why} to {url} ({})", s(&v, "why")));
                }
                return Ok(allow);
            }
            self.stash.push_back(line);
        }
    }

    fn acting(&self) -> bool {
        self.acting_until.is_some_and(|t| Instant::now() < t)
    }

    fn event(&mut self, m: &Value) -> Result<(), String> {
        let p = m.get("params").cloned().unwrap_or(Value::Null);
        let session = s(m, "sessionId");
        match m.get("method").and_then(Value::as_str).unwrap_or_default() {
            "Target.attachedToTarget" => self.attached(&p),
            "Target.detachedFromTarget" => {
                let gone = s(&p, "sessionId");
                self.tabs.retain(|t| t.session != gone);
                if self.current >= self.tabs.len() {
                    self.current = self.tabs.len().saturating_sub(1);
                }
                Ok(())
            }
            "Target.targetInfoChanged" => {
                let info = p.get("targetInfo").cloned().unwrap_or(Value::Null);
                let id = s(&info, "targetId");
                if let Some(t) = self.tabs.iter_mut().find(|t| t.target == id) {
                    t.title = s(&info, "title");
                }
                Ok(())
            }
            "Fetch.requestPaused" => self.paused(&session, &p),
            "Page.frameStartedLoading" | "Page.frameStoppedLoading" => {
                let started =
                    m.get("method").and_then(Value::as_str) == Some("Page.frameStartedLoading");
                let frame = s(&p, "frameId");
                if let Some(t) = self.by_session(&session)
                    && t.target == frame
                {
                    t.loading = started;
                }
                Ok(())
            }
            "Page.frameNavigated" => self.navigated(&session, &p),
            "Page.fileChooserOpened" => {
                self.notes.push(
                    "the page asked for a file to upload: uploads are refused (the engine's cell cannot see your files)"
                        .into(),
                );
                Ok(())
            }
            "Page.javascriptDialogOpening" => {
                self.notes
                    .push(format!("dismissed a page dialog: {}", s(&p, "message")));
                self.send(
                    &session,
                    "Page.handleJavaScriptDialog",
                    json!({"accept": false}),
                )
            }
            "Browser.downloadWillBegin" => {
                let url = s(&p, "url");
                let ok = match origin_of(&url) {
                    Some((sc, o)) if web(&sc) => self.ask("commit", &o, "download", &url)?,
                    _ => false,
                };
                if ok {
                    self.notes.push(format!(
                        "downloaded {} into the engine's cell (not into your workspace)",
                        s(&p, "suggestedFilename")
                    ));
                    Ok(())
                } else {
                    self.cdp
                        .send(
                            None,
                            "Browser.cancelDownload",
                            json!({"guid": s(&p, "guid")}),
                        )
                        .map(drop)
                }
            }
            _ => Ok(()),
        }
    }

    fn attached(&mut self, p: &Value) -> Result<(), String> {
        let info = p.get("targetInfo").cloned().unwrap_or(Value::Null);
        let session = s(p, "sessionId");
        if s(&info, "type") == "page" {
            self.send(&session, "Page.enable", json!({}))?;
            self.send(
                &session,
                "Fetch.enable",
                json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]}),
            )?;
            self.send(
                &session,
                "Page.setInterceptFileChooserDialog",
                json!({"enabled": true}),
            )?;
            let opened_by_page = !self.tabs.is_empty();
            self.tabs.push(Tab {
                target: s(&info, "targetId"),
                session: session.clone(),
                url: s(&info, "url"),
                title: s(&info, "title"),
                origin: None,
                approved: None,
                world: None,
                loading: false,
            });
            if opened_by_page {
                self.current = self.tabs.len() - 1;
                self.notes
                    .push("the page opened a new tab; it is now the current tab".into());
            }
        }
        self.send(&session, "Runtime.runIfWaitingForDebugger", json!({}))
    }

    fn paused(&mut self, session: &str, p: &Value) -> Result<(), String> {
        let rid = s(p, "requestId");
        let req = p.get("request").cloned().unwrap_or(Value::Null);
        let (url, method) = (s(&req, "url"), s(&req, "method"));
        let safe = matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS");
        let ok = match origin_of(&url) {
            Some((scheme, o)) if web(&scheme) => {
                let main = self
                    .by_session(session)
                    .map(|t| (t.target.clone(), t.origin.clone(), t.approved.clone()));
                let document = s(p, "resourceType") == "Document";
                match main {
                    Some((target, origin, approved)) if document && s(p, "frameId") == target => {
                        if !safe {
                            self.ask("commit", &o, "submit", &url)?
                        } else if origin.as_deref() == Some(&o) || approved.as_deref() == Some(&o) {
                            true
                        } else {
                            let ok = self.ask("read", &o, "navigation", &url)?;
                            if ok && let Some(t) = self.by_session(session) {
                                t.approved = Some(o);
                            }
                            ok
                        }
                    }
                    _ if !safe && self.acting() => self.ask("commit", &o, "submit", &url)?,
                    _ => true,
                }
            }
            _ => {
                self.notes
                    .push(format!("blocked {url}: only http and https load"));
                false
            }
        };
        if ok {
            self.send(session, "Fetch.continueRequest", json!({"requestId": rid}))
        } else {
            self.send(
                session,
                "Fetch.failRequest",
                json!({"requestId": rid, "errorReason": "BlockedByClient"}),
            )
        }
    }

    fn navigated(&mut self, session: &str, p: &Value) -> Result<(), String> {
        let frame = p.get("frame").cloned().unwrap_or(Value::Null);
        if frame.get("parentId").is_some() {
            return Ok(());
        }
        let url = s(&frame, "url");
        let Some(t) = self.by_session(session) else {
            return Ok(());
        };
        t.url = url.clone();
        t.world = None;
        let blocked = match origin_of(&url) {
            Some((sc, o)) if web(&sc) => {
                if t.origin.as_deref() == Some(&o) || t.approved.as_deref() == Some(&o) {
                    t.origin = Some(o);
                    None
                } else {
                    // A document that came without passing the request check (a cache or a
                    // service worker answered it): it is not shown.
                    Some(format!("blocked a page of {o} that was not approved"))
                }
            }
            _ if url == "about:blank" => {
                t.origin = None;
                None
            }
            _ => Some(format!("blocked {url}: only http and https pages")),
        };
        if let Some(why) = blocked {
            t.origin = None;
            self.notes.push(why);
            self.send(session, "Page.navigate", json!({"url": "about:blank"}))?;
        }
        Ok(())
    }

    /// Lets a navigation an action started finish (or not start).
    fn settle(&mut self) -> Result<(), String> {
        let start = Instant::now();
        let mut seen = false;
        loop {
            let loading = self.tab().map(|t| t.loading).unwrap_or(false);
            seen |= loading;
            let waited = start.elapsed();
            if (!loading && (seen || waited > Duration::from_millis(400))) || waited > LOAD {
                return Ok(());
            }
            self.pump(Duration::from_millis(30))?;
        }
    }

    fn request(&mut self, line: &str) -> Result<(), String> {
        let v: Value = serde_json::from_str(line).unwrap_or(Value::Null);
        if v.get("answer").is_some() {
            return Ok(()); // An answer to an ask of a call the Host gave up on.
        }
        let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
        self.call = Some(id);
        self.notes.clear();
        let mut image = None;
        let r = self.act(&v, &mut image);
        self.call = None;
        self.acting_until = None;
        let mut text = match &r {
            Ok(t) | Err(t) => t.clone(),
        };
        if !self.notes.is_empty() {
            text.push_str("\n\n");
            text.push_str(&self.notes.join("\n"));
        }
        let origin = self.tab().ok().and_then(|t| t.origin.clone());
        say(&json!({"id": id, "ok": r.is_ok(), "text": text, "origin": origin, "image": image}))
    }

    fn act(&mut self, v: &Value, image: &mut Option<String>) -> Result<String, String> {
        let n = v.get("ref").and_then(Value::as_u64);
        match s(v, "do").as_str() {
            "open" => {
                let url = s(v, "url");
                let (scheme, o) = origin_of(&url).ok_or("not a url")?;
                if !web(&scheme) {
                    return Err("only http and https pages can be opened".into());
                }
                let t = self.tab_mut()?;
                t.approved = Some(o);
                let session = t.session.clone();
                let r = self.call(Some(&session), "Page.navigate", json!({"url": url}))?;
                let failed = s(&r, "errorText");
                if !failed.is_empty() {
                    return Err(format!("could not open {url}: {failed}"));
                }
                self.settle()?;
                self.read()
            }
            "read" => self.read(),
            "click" => {
                self.click(n.ok_or("ref is required")?)?;
                self.settle()?;
                Ok(format!(
                    "clicked [{}]; now at {}",
                    n.unwrap_or_default(),
                    self.tab()?.url
                ))
            }
            "type" => {
                if let Some(n) = n {
                    self.click(n)?;
                }
                self.acting_until = Some(Instant::now() + ACTING);
                let session = self.tab()?.session.clone();
                self.call(
                    Some(&session),
                    "Input.insertText",
                    json!({"text": s(v, "text")}),
                )?;
                self.pump_for(Duration::from_millis(100))?;
                Ok("typed".into())
            }
            "key" => {
                self.key(&s(v, "key"))?;
                self.settle()?;
                Ok(format!(
                    "pressed {}; now at {}",
                    s(v, "key"),
                    self.tab()?.url
                ))
            }
            "scroll" => {
                let session = self.tab()?.session.clone();
                let dy = v
                    .get("dy")
                    .and_then(Value::as_i64)
                    .unwrap_or(600)
                    .clamp(-5000, 5000);
                self.call(
                    Some(&session),
                    "Input.dispatchMouseEvent",
                    json!({"type": "mouseWheel", "x": WIDTH / 2, "y": HEIGHT / 2, "deltaX": 0, "deltaY": dy}),
                )?;
                self.pump_for(Duration::from_millis(300))?;
                Ok(format!("scrolled by {dy}; read again to see the page"))
            }
            "shot" => {
                let session = self.tab()?.session.clone();
                let r = self.call(
                    Some(&session),
                    "Page.captureScreenshot",
                    json!({"format": "png"}),
                )?;
                *image = Some(s(&r, "data"));
                Ok(format!("screenshot of {}", self.tab()?.url))
            }
            "back" => {
                let session = self.tab()?.session.clone();
                let h = self.call(Some(&session), "Page.getNavigationHistory", json!({}))?;
                let i = h.get("currentIndex").and_then(Value::as_u64).unwrap_or(0);
                let prev = i
                    .checked_sub(1)
                    .and_then(|j| {
                        h.get("entries")?
                            .get(usize::try_from(j).ok()?)?
                            .get("id")?
                            .as_i64()
                    })
                    .ok_or("there is no page to go back to")?;
                self.call(
                    Some(&session),
                    "Page.navigateToHistoryEntry",
                    json!({"entryId": prev}),
                )?;
                self.settle()?;
                self.read()
            }
            "tabs" => {
                if let Some(i) = v.get("tab").and_then(Value::as_u64) {
                    let i = usize::try_from(i).map_err(|e| e.to_string())?;
                    let target = self.tabs.get(i).ok_or("no such tab")?.target.clone();
                    self.current = i;
                    self.call(None, "Target.activateTarget", json!({"targetId": target}))?;
                }
                let cur = self.current;
                Ok(self
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let mark = if i == cur { "*" } else { " " };
                        format!("{mark}[{i}] {} {}", t.title, t.url)
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            other => Err(format!("unknown do `{other}`")),
        }
    }

    fn world(&mut self) -> Result<i64, String> {
        let t = self.tab()?;
        if let Some(w) = t.world {
            return Ok(w);
        }
        let (session, frame) = (t.session.clone(), t.target.clone());
        let r = self.call(
            Some(&session),
            "Page.createIsolatedWorld",
            json!({"frameId": frame, "worldName": "log10"}),
        )?;
        let w = r
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or("no isolated world")?;
        self.tab_mut()?.world = Some(w);
        Ok(w)
    }

    fn eval(&mut self, world: i64, expression: &str) -> Result<Value, String> {
        let session = self.tab()?.session.clone();
        let r = self.call(
            Some(&session),
            "Runtime.evaluate",
            json!({"expression": expression, "contextId": world, "returnByValue": true}),
        )?;
        if r.get("exceptionDetails").is_some() {
            return Err("the page changed; read it again".into());
        }
        Ok(r.get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    fn read(&mut self) -> Result<String, String> {
        let w = self.world()?;
        let body = self.eval(w, READ_JS)?;
        let title = self.eval(w, "document.title").unwrap_or_default();
        Ok(format!(
            "{}\n{}\n\n{}",
            title.as_str().unwrap_or_default(),
            self.tab()?.url,
            body.as_str().unwrap_or_default()
        ))
    }

    fn click(&mut self, n: u64) -> Result<(), String> {
        let w = self
            .tab()?
            .world
            .ok_or("the page changed since the last read; read it again")?;
        let js = format!(
            "(n => {{ const el = globalThis.__l10 && globalThis.__l10[n]; if (!el || !el.isConnected) return null; \
             el.scrollIntoView({{block: 'center', inline: 'center'}}); const r = el.getBoundingClientRect(); \
             return [r.x + r.width / 2, r.y + r.height / 2]; }})({n})"
        );
        let p = self.eval(w, &js)?;
        let (Some(x), Some(y)) = (
            p.get(0).and_then(Value::as_f64),
            p.get(1).and_then(Value::as_f64),
        ) else {
            return Err(format!("no element [{n}] on this page; read it again"));
        };
        self.acting_until = Some(Instant::now() + ACTING);
        let session = self.tab()?.session.clone();
        for ty in ["mouseMoved", "mousePressed", "mouseReleased"] {
            self.call(
                Some(&session),
                "Input.dispatchMouseEvent",
                json!({"type": ty, "x": x, "y": y, "button": "left", "clickCount": 1}),
            )?;
        }
        Ok(())
    }

    fn key(&mut self, spec: &str) -> Result<(), String> {
        let (mods, key) = parse_key(spec)?;
        self.acting_until = Some(Instant::now() + ACTING);
        let session = self.tab()?.session.clone();
        let mut down = json!({"type": if key.text.is_some() { "keyDown" } else { "rawKeyDown" },
            "key": key.key, "windowsVirtualKeyCode": key.code, "modifiers": mods});
        if let (Some(t), Some(o)) = (&key.text, down.as_object_mut())
            && mods & !8 == 0
        {
            o.insert("text".into(), json!(t));
        }
        self.call(Some(&session), "Input.dispatchKeyEvent", down)?;
        self.call(
            Some(&session),
            "Input.dispatchKeyEvent",
            json!({"type": "keyUp", "key": key.key, "windowsVirtualKeyCode": key.code, "modifiers": mods}),
        )?;
        Ok(())
    }
}

struct Key {
    key: String,
    code: u32,
    text: Option<String>,
}

/// `Enter`, `Ctrl+a`, `Shift+Tab`: modifiers (Alt 1, Ctrl 2, Shift 8; never Meta) and the key.
fn parse_key(spec: &str) -> Result<(u32, Key), String> {
    let mut parts: Vec<&str> = spec.split('+').collect();
    let last = parts
        .pop()
        .filter(|k| !k.is_empty())
        .ok_or("key is required")?;
    let mut mods = 0;
    for m in parts {
        mods |= match m.to_ascii_lowercase().as_str() {
            "alt" => 1,
            "ctrl" | "control" => 2,
            "shift" => 8,
            _ => return Err(format!("modifier `{m}` is not allowed (Alt, Ctrl, Shift)")),
        };
    }
    let named = [
        ("Enter", 13, Some("\r")),
        ("Tab", 9, None),
        ("Escape", 27, None),
        ("Backspace", 8, None),
        ("Delete", 46, None),
        ("ArrowUp", 38, None),
        ("ArrowDown", 40, None),
        ("ArrowLeft", 37, None),
        ("ArrowRight", 39, None),
        ("Home", 36, None),
        ("End", 35, None),
        ("PageUp", 33, None),
        ("PageDown", 34, None),
        ("Space", 32, Some(" ")),
    ];
    if let Some((k, c, t)) = named.iter().find(|(k, _, _)| k.eq_ignore_ascii_case(last)) {
        let key = if *k == "Space" { " " } else { k };
        return Ok((
            mods,
            Key {
                key: key.into(),
                code: *c,
                text: t.map(str::to_owned),
            },
        ));
    }
    let mut chars = last.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Ok((
            mods,
            Key {
                key: c.to_string(),
                code: u32::from(c.to_ascii_uppercase()),
                text: Some(c.to_string()),
            },
        )),
        _ => Err(format!("unknown key `{last}`")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn no_traffic_of_the_browser_goes_around_the_proxy() {
        let args = browser_args(Path::new("p"), 4321);
        let values = |name: &str| -> Vec<&str> {
            args.iter().filter_map(|a| a.strip_prefix(name)).collect()
        };
        // Once each: a later copy of a switch would replace it.
        assert_eq!(values("--proxy-server="), ["http://127.0.0.1:4321"]);
        assert_eq!(values("--proxy-bypass-list="), ["<-loopback>"]);
        assert_eq!(
            values("--webrtc-ip-handling-policy="),
            ["disable_non_proxied_udp"]
        );
    }

    #[test]
    fn keys_parse_and_meta_is_refused() {
        let (m, k) = parse_key("Ctrl+Shift+Tab").unwrap();
        assert_eq!((m, k.key.as_str(), k.code), (10, "Tab", 9));
        assert_eq!(parse_key("Enter").unwrap().1.text.as_deref(), Some("\r"));
        assert_eq!(parse_key("a").unwrap().1.code, 65);
        assert!(parse_key("Meta+r").is_err());
        assert!(parse_key("Win+r").is_err());
        assert!(parse_key("F13x").is_err());
    }

    #[test]
    fn plain_http_is_tunnelled_in_origin_form() {
        let head = "GET http://a.example:8080/p?q=1 HTTP/1.1\r\nHost: a.example:8080\r\nProxy-Connection: keep-alive\r\nAccept: */*\r\n\r\n";
        let (auth, out) = proxy::origin_form(head).unwrap();
        assert_eq!(auth, "a.example:8080");
        assert_eq!(
            out,
            "GET /p?q=1 HTTP/1.1\r\nHost: a.example:8080\r\nAccept: */*\r\nConnection: close\r\n\r\n"
        );
        assert!(proxy::origin_form("GET file:///c:/x HTTP/1.1\r\n\r\n").is_none());
        assert!(proxy::origin_form("GET https://a/ HTTP/1.1\r\n\r\n").is_none());
    }
}
