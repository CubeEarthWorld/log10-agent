//! Artifacts (extensions.md §6.6): files the model writes under `<workspace>/.log10/artifacts/`
//! with the ordinary `write` and `edit`. The page shows Markdown and text itself; HTML, React
//! (JSX/TSX), SVG, Mermaid, TeX and code run in a frame on an origin of their own
//! (`log10-artifact://`), enclosed by the response headers, in the desktop shell only and only
//! with the two browser arguments that stop WebRTC and every request around the proxy. Anywhere
//! else (the browser-served shell, another OS), or when a library cannot be had, the page shows
//! the source and why.
//!
//! Libraries are not built in. On first use each file is fetched from jsDelivr (the npm file as
//! published, at a pinned version), checked against its pinned SHA-256 and only then kept in
//! `home/cache/artifact-runtime/`; a file that does not match is refused and not kept. What the
//! frame gets is what was checked. Their licences are in `licenses/third-party.txt`.
use crate::report;
use http::{Request, Response};
use log10_ui::msg::{FILE_LIMIT, ToPage};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The scheme of the artifact frames; WebView2 serves it as `http://log10-artifact.localhost`.
pub(crate) const SCHEME: &str = "log10-artifact";
const ORIGIN: &str = "http://log10-artifact.localhost";
/// The only page that may frame an artifact (the shell, `log10://localhost` in WebView2).
const SHELL: &str = "http://log10.localhost";
/// Both are needed (P0d): the policy keeps WebRTC to what the proxy carries, and the proxy on
/// port 0, where nothing can listen, carries nothing. The shell itself needs no network.
pub(crate) const BROWSER_ARGS: &str = "--webrtc-ip-handling-policy=disable_non_proxied_udp \
     --proxy-server=http://127.0.0.1:0 --proxy-bypass-list=<-loopback>";
/// WebView2 appends this variable to the arguments above; a switch in it could undo them.
const EXTRA_ARGS: &str = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS";
/// Frames opened since the start; the oldest are forgotten first.
const OPEN_LIMIT: usize = 64;
/// The largest library file (Mermaid is about 5.8 MB).
const LIB_LIMIT: u64 = log10_host::fetch::LIB_LIMIT as u64;
/// Ids of the shell's `Command::Library` requests, apart from the page's and the gate's.
const LIB_IDS: u64 = 3 << 61;

/// A library file: its name under `/rt/`, its npm path at a pinned version, its SHA-256.
pub(crate) struct Lib {
    file: &'static str,
    npm: &'static str,
    sha256: &'static str,
}

const fn lib(file: &'static str, npm: &'static str, sha256: &'static str) -> Lib {
    Lib { file, npm, sha256 }
}

/// Every licence is in `licenses/third-party.txt`.
const LIBS: &[Lib] = &[
    lib(
        "preact.mjs",
        "preact@11.2.0/dist/preact.mjs",
        "bdcbd9abdf2c77c5c45326eab42191e949222d479d0d5f69467387a77040cb55",
    ),
    lib(
        "hooks.mjs",
        "preact@11.2.0/hooks/dist/hooks.mjs",
        "e862ab2973aa6455eaa0f77c5d832d2157d6be59a17c8ba546550a575b58c6b4",
    ),
    lib(
        "compat.mjs",
        "preact@11.2.0/compat/dist/compat.mjs",
        "20ae7e71a7a1d20d511aa3a66494aa6b89596d0f733054da22ad692ac6406f67",
    ),
    lib(
        "jsx-runtime.mjs",
        "preact@11.2.0/jsx-runtime/dist/jsxRuntime.mjs",
        "4761ad0e33728d1488ad98a194fe8c6a93cf940fec80e49995c82dc013d081cd",
    ),
    lib(
        "babel.min.js",
        "@babel/standalone@8.1.4/babel.min.js",
        "17efe9121f1f0d65965c9e043d5a43e1179bfc4880ac2bc0e447a1ceabad9ac1",
    ),
    lib(
        "tailwind.js",
        "@tailwindcss/browser@4.3.5/dist/index.global.js",
        "2d0753619d37bb4452761b874ffc6ae6429e9e051eb26f44c5ac83c7362fc7b1",
    ),
    lib(
        "recharts.js",
        "recharts@3.11.3/umd/Recharts.js",
        "5158a5719157c23bef839605b78c14c95964d90cac096fa32ee7fc8a40825502",
    ),
    lib(
        "lucide.min.js",
        "lucide@1.85.0/dist/umd/lucide.min.js",
        "a271dc76e7e045ea9746a5e5a8be01b104b6e3edb6225ac8774a4fcc9b5ff3ff",
    ),
    // The tiny build: mermaid@12.4.1's own file bundles elkjs (EPL-2.0 OR GPL-3.0); this one
    // bundles no ELK (no mindmap or architecture diagrams either).
    lib(
        "mermaid.tiny.js",
        "@mermaid-js/tiny@12.4.1/dist/mermaid.tiny.js",
        "b600fd4cc8927eb4f8f0b2883bfcd864d3575a983d07a44e243c949bdd3ea27f",
    ),
    lib(
        "katex.mjs",
        "katex@0.19.1/dist/katex.mjs",
        "5f0c3749f8b28ce1a63b68de34d3950bb4aa1a9e0130865e4b09ecc9a250c8b7",
    ),
    lib(
        "highlight.min.js",
        "@highlightjs/cdn-assets@11.12.0/es/highlight.min.js",
        "1ed8fc5256b738b8875b74e4d3f0754f60d6411fb034d618dfbc4e6e6c9999d7",
    ),
    lib(
        "highlight.css",
        "@highlightjs/cdn-assets@11.12.0/styles/github.min.css",
        "3a9a5def8b9c311e5ae43abde85c63133185eed4f0d9f67fea4b00a8308cf066",
    ),
];

/// log10's own file in the frame, built in.
const BOOT: &str = include_str!("../artifact/boot.mjs");

/// The names an artifact imports as modules (the skill `artifact` lists them). `recharts` and
/// `lucide-react` are UMD files that boot.mjs loads itself.
const IMPORT_MAP: &str = r#"{"imports":{"react":"/rt/compat.mjs","react-dom":"/rt/compat.mjs","react-dom/client":"/rt/compat.mjs","react/jsx-runtime":"/rt/jsx-runtime.mjs","preact":"/rt/preact.mjs","preact/hooks":"/rt/hooks.mjs","preact/compat":"/rt/compat.mjs","preact/jsx-runtime":"/rt/jsx-runtime.mjs","katex":"/rt/katex.mjs"}}"#;
const PREACT: &[&str] = &["preact.mjs", "hooks.mjs", "compat.mjs", "jsx-runtime.mjs"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Html,
    Jsx,
    Svg,
    Mermaid,
    Tex,
    Markdown,
    Text,
    Code,
}

impl Kind {
    pub(crate) fn of(path: &str) -> Self {
        let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        match ext.as_deref() {
            Some("html" | "htm") => Self::Html,
            Some("jsx" | "tsx") => Self::Jsx,
            Some("svg") => Self::Svg,
            Some("mmd" | "mermaid") => Self::Mermaid,
            Some("tex") => Self::Tex,
            Some("md" | "markdown") => Self::Markdown,
            Some("txt") => Self::Text,
            _ => Self::Code,
        }
    }

    /// The page draws Markdown and text itself; the others run in the frame.
    fn framed(self) -> bool {
        !matches!(self, Self::Markdown | Self::Text)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Jsx => "jsx",
            Self::Svg => "svg",
            Self::Mermaid => "mermaid",
            Self::Tex => "tex",
            Self::Markdown => "markdown",
            Self::Text => "text",
            Self::Code => "code",
        }
    }
}

/// The library files a document of `kind` with `src` loads.
fn needed(kind: Kind, src: &str) -> Vec<&'static str> {
    let uses = |name: &str| src.contains(&format!("'{name}")) || src.contains(&format!("\"{name}"));
    let mut files: Vec<&'static str> = Vec::new();
    match kind {
        Kind::Jsx => {
            files.extend(PREACT);
            files.push("babel.min.js");
            if src.contains("className") {
                files.push("tailwind.js");
            }
            if uses("recharts") {
                files.push("recharts.js");
            }
            if uses("lucide-react") {
                files.push("lucide.min.js");
            }
        }
        Kind::Html if uses("react") || uses("preact") => files.extend(PREACT),
        Kind::Mermaid => files.push("mermaid.tiny.js"),
        Kind::Tex => files.push("katex.mjs"),
        Kind::Code => files.extend(["highlight.min.js", "highlight.css"]),
        _ => {}
    }
    if matches!(kind, Kind::Jsx | Kind::Html) && uses("katex") {
        files.push("katex.mjs");
    }
    files
}

/// Asks the Host to place a library (its npm path, its SHA-256) in
/// `home/cache/artifact-runtime/<sha256>` (`Command::Library`: the Host downloads it through its
/// egress); a stand-in in the tests.
pub(crate) type Fetch = dyn Fn(&str, &str) -> Result<(), String> + Send + Sync;
/// The shell's requests to the Host that a thread waits on, by command id.
type Waits =
    Arc<Mutex<std::collections::HashMap<u64, std::sync::mpsc::Sender<Result<(), String>>>>>;
/// Where a late answer goes (the shell's queue to the page).
pub(crate) type Sink = Arc<dyn Fn(ToPage) + Send + Sync>;
/// A library file and the bytes that matched its hash.
type Checked = (&'static str, Arc<Vec<u8>>);

/// What this shell may run, and the frames it has opened.
#[derive(Clone)]
pub(crate) struct Artifacts {
    /// `Err`: why artifacts are shown as source here.
    run: Result<(), String>,
    open: Arc<Mutex<VecDeque<(String, PathBuf)>>>,
    /// Libraries whose bytes matched their hash, served from memory from then on.
    checked: Arc<Mutex<Vec<Checked>>>,
    home: PathBuf,
    libs: &'static [Lib],
    fetch: Arc<Fetch>,
    waits: Waits,
}

impl Artifacts {
    /// The browser-served shell cannot choose the browser's arguments.
    pub(crate) fn source_only(home: PathBuf) -> Self {
        let why = "ブラウザで開いた画面では、アーティファクトを動かさず、ソースだけを見せます";
        Self::new(home, Err(why.into()))
    }

    /// The desktop shell, which passes [`BROWSER_ARGS`] to WebView2; `host` is its link to the
    /// Host, which fetches the libraries.
    pub(crate) fn desktop(home: PathBuf, host: tokio::sync::mpsc::UnboundedSender<String>) -> Self {
        let extra = std::env::var(EXTRA_ARGS).unwrap_or_default();
        let run = if !cfg!(windows) {
            Err(
                "この OS の殻では、アーティファクトはまだ試していないので、ソースだけを見せます"
                    .into(),
            )
        } else if !extra_args_ok(&extra) {
            Err(format!(
                "{EXTRA_ARGS} が囲いの引数を変えうるので、ソースだけを見せます"
            ))
        } else {
            Ok(())
        };
        let waits = Waits::default();
        let w = Arc::clone(&waits);
        let next = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let fetch = move |npm: &str, sha256: &str| {
            let id = LIB_IDS + next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (tx, rx) = std::sync::mpsc::channel();
            w.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
            let cmd = log10_proto::Command::Library {
                npm: npm.to_owned(),
                sha256: sha256.to_owned(),
            };
            let sent = serde_json::to_string(&log10_proto::Envelope { id, cmd })
                .map_err(|e| e.to_string())
                .and_then(|s| {
                    host.send(s)
                        .map_err(|_| "Host に接続していません".to_owned())
                });
            let r = sent.and_then(|()| {
                rx.recv_timeout(std::time::Duration::from_secs(120))
                    .unwrap_or_else(|_| Err("Host から返事がありません".into()))
            });
            w.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            r
        };
        Self {
            fetch: Arc::new(fetch),
            waits,
            ..Self::new(home, run)
        }
    }

    fn new(home: PathBuf, run: Result<(), String>) -> Self {
        Self {
            run,
            open: Arc::default(),
            checked: Arc::default(),
            home,
            libs: LIBS,
            fetch: Arc::new(|_, _| Err("この画面はライブラリを取りに行きません".into())),
            waits: Waits::default(),
        }
    }

    /// The Host's reply to one of this shell's `Command::Library` requests: handed to the thread
    /// that waits on it. False when `id` is not one of them.
    pub(crate) fn answer(&self, id: u64, result: &Result<(), String>) -> bool {
        let waiting = self
            .waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        waiting.map(|tx| tx.send(result.clone()).ok()).is_some()
    }

    /// The page's request to show an artifact. When a library still has to be checked or
    /// fetched, the answer is the source and a note now, and the frame later through `sink`.
    pub(crate) fn open(&self, workspace: &str, path: &str, sink: Option<Sink>) -> ToPage {
        let reply = Reply { workspace, path };
        let text = match resolve(workspace, path).and_then(|f| read_text(&f)) {
            Ok(t) => t,
            Err(e) => return reply.error(e),
        };
        let kind = Kind::of(path);
        if !kind.framed() {
            return reply.source(text, None);
        }
        if let Err(why) = &self.run {
            return reply.source(text, Some(why.clone()));
        }
        let ready = needed(kind, &text).iter().all(|f| self.in_memory(f));
        match sink {
            Some(sink) if !ready => {
                let (me, ws, p) = (self.clone(), workspace.to_owned(), path.to_owned());
                let started = std::thread::Builder::new()
                    .name("log10-artifact-libs".into())
                    .spawn(move || sink(me.finish(&ws, &p)));
                match started {
                    Ok(_) => reply.source(text, Some("ライブラリを用意しています…".into())),
                    Err(e) => reply.source(text, Some(e.to_string())),
                }
            }
            _ => self.finish(workspace, path),
        }
    }

    /// The whole answer: every library the document loads checked (fetched if need be), then
    /// a frame; or the source and why not.
    fn finish(&self, workspace: &str, path: &str) -> ToPage {
        let reply = Reply { workspace, path };
        let resolved = resolve(workspace, path);
        let (file, text) = match resolved.and_then(|f| read_text(&f).map(|t| (f, t))) {
            Ok(x) => x,
            Err(e) => return reply.error(e),
        };
        let libs = needed(Kind::of(path), &text)
            .into_iter()
            .try_for_each(|f| self.ensure(f).map(drop));
        if let Err(why) = libs {
            let note = format!("ライブラリを用意できないので、ソースを見せます（{why}）");
            return reply.source(text, Some(note));
        }
        let id = match token() {
            Ok(id) => id,
            Err(e) => return reply.source(text, Some(e)),
        };
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if open.len() >= OPEN_LIMIT {
            open.pop_front();
        }
        open.push_back((id.clone(), file));
        reply.make(Some(text), Some(format!("{ORIGIN}/a/{id}/")), None, None)
    }

    fn in_memory(&self, file: &str) -> bool {
        let checked = self.checked.lock().unwrap_or_else(|e| e.into_inner());
        checked.iter().any(|(f, _)| *f == file)
    }

    /// The checked bytes of a library: from memory, from the cache, or fetched. Bytes that do
    /// not match the pinned hash are refused and never kept.
    fn ensure(&self, file: &str) -> Result<Arc<Vec<u8>>, String> {
        let lib = self
            .libs
            .iter()
            .find(|l| l.file == file)
            .ok_or_else(|| format!("{file} は使えるライブラリの表にありません"))?;
        if let Some((_, b)) = self
            .checked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(f, _)| *f == lib.file)
        {
            return Ok(Arc::clone(b));
        }
        // The Host keeps a library under its hash, and only bytes of that hash.
        let path = self.home.join("cache/artifact-runtime").join(lib.sha256);
        let cached = || {
            std::fs::metadata(&path)
                .ok()
                .filter(|m| m.len() <= LIB_LIMIT)
                .and_then(|_| std::fs::read(&path).ok())
                .filter(|b| log10_host::fetch::sha256(b).as_deref() == Some(lib.sha256))
        };
        let bytes = match cached() {
            Some(b) => b,
            None => {
                (self.fetch)(lib.npm, lib.sha256).map_err(|e| {
                    report(&format!("artifact runtime: {}: {e}", lib.npm));
                    format!("{}: {e}", lib.npm)
                })?;
                cached().ok_or_else(|| format!("{} が固定したハッシュと合いません", lib.npm))?
            }
        };
        let bytes = Arc::new(bytes);
        let mut checked = self.checked.lock().unwrap_or_else(|e| e.into_inner());
        checked.push((lib.file, Arc::clone(&bytes)));
        Ok(bytes)
    }

    /// Answers the frame's requests (`log10-artifact://`).
    pub(crate) fn serve(&self, req: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
        let path = req.uri().path();
        let (status, kind, body) = if self.run.is_err() || req.method() != "GET" {
            (403, None, Vec::new())
        } else if let Some(file) = path.strip_prefix("/rt/") {
            match self.library(file) {
                Some(b) => (200, None, b),
                None => (404, None, Vec::new()),
            }
        } else {
            match self.document(path) {
                Some((kind, b)) => (200, Some(kind), b),
                None => (404, None, Vec::new()),
            }
        };
        let nonce = token().unwrap_or_default();
        let (body, csp) = match kind {
            Some(k) => (wrap(k, &body, &nonce), csp(k, &nonce)),
            None => (body, csp(Kind::Text, "")),
        };
        let mime = match kind {
            Some(Kind::Svg) => "image/svg+xml",
            Some(_) => "text/html; charset=utf-8",
            None if path.ends_with(".css") => "text/css; charset=utf-8",
            None if path.starts_with("/rt/") => "text/javascript; charset=utf-8",
            None => "text/plain; charset=utf-8",
        };
        let mut res = Response::builder()
            .status(status)
            .header("Content-Type", mime)
            .header("Content-Security-Policy", csp)
            .header("X-Content-Type-Options", "nosniff")
            .header("Cache-Control", "no-store")
            .header("Referrer-Policy", "no-referrer")
            .header("Permissions-Policy", PERMISSIONS)
            .header("X-DNS-Prefetch-Control", "off");
        // The frame's origin is opaque: module scripts are CORS requests with `Origin: null`.
        if path.starts_with("/rt/") {
            res = res.header("Access-Control-Allow-Origin", "*");
        }
        let body: Cow<'static, [u8]> = Cow::Owned(body);
        res.body(body.clone())
            .unwrap_or_else(|_| Response::new(body))
    }

    fn document(&self, path: &str) -> Option<(Kind, Vec<u8>)> {
        let id = path.strip_prefix("/a/")?.strip_suffix('/')?;
        let file = {
            let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
            open.iter().find(|(i, _)| i == id)?.1.clone()
        };
        let text = read_text(&file).ok()?;
        Some((Kind::of(&file.to_string_lossy()), text.into_bytes()))
    }

    /// Only bytes already checked are served: the frame never waits on the network.
    fn library(&self, file: &str) -> Option<Vec<u8>> {
        if file == "boot.mjs" {
            return Some(BOOT.as_bytes().to_vec());
        }
        let checked = self.checked.lock().unwrap_or_else(|e| e.into_inner());
        let found = checked.iter().find(|(f, _)| *f == file);
        found.map(|(_, b)| b.to_vec())
    }
}

/// The parts of one answer about an artifact.
struct Reply<'a> {
    workspace: &'a str,
    path: &'a str,
}

impl Reply<'_> {
    fn make(
        &self,
        text: Option<String>,
        url: Option<String>,
        note: Option<String>,
        error: Option<String>,
    ) -> ToPage {
        ToPage::Artifact {
            workspace: self.workspace.to_owned(),
            path: self.path.to_owned(),
            kind: Kind::of(self.path).name().to_owned(),
            text,
            url,
            note,
            error,
        }
    }

    fn source(&self, text: String, note: Option<String>) -> ToPage {
        self.make(Some(text), None, note, None)
    }

    fn error(&self, e: String) -> ToPage {
        self.make(None, None, None, Some(e))
    }
}

const PERMISSIONS: &str = "camera=(), microphone=(), geolocation=(), display-capture=(), \
     clipboard-read=(), clipboard-write=(), payment=(), usb=(), serial=(), hid=(), bluetooth=(), \
     midi=(), identity-credentials-get=(), publickey-credentials-get=()";

/// Empty, or only a DevTools port (how the tests attach): any other switch could replace one of
/// [`BROWSER_ARGS`] or add a way out.
fn extra_args_ok(extra: &str) -> bool {
    extra.split_whitespace().all(|a| {
        a.strip_prefix("--remote-debugging-port=")
            .is_some_and(|p| p.parse::<u16>().is_ok())
    })
}

/// The enclosure of every response (P0d): no network, no navigation, no storage, framed by the
/// shell only. Inline scripts are allowed in HTML and SVG, which the model writes with them; the
/// generated documents run on a nonce. Styles need `'unsafe-inline'` (Tailwind's `<style>`).
fn csp(kind: Kind, nonce: &str) -> String {
    let scripts = match kind {
        Kind::Html | Kind::Svg => "'unsafe-inline'".to_owned(),
        _ if nonce.is_empty() => "'none'".to_owned(),
        _ => format!("'nonce-{nonce}'"),
    };
    format!(
        "sandbox allow-scripts; default-src 'none'; script-src {ORIGIN}/rt/ {scripts}; \
         style-src {ORIGIN}/rt/ 'unsafe-inline'; img-src data: blob:; font-src {ORIGIN}/rt/ data:; \
         connect-src 'none'; frame-src 'none'; worker-src 'none'; form-action 'none'; \
         base-uri 'none'; frame-ancestors {SHELL}"
    )
}

/// The document the frame loads: HTML gets the import map, the other kinds a small page that
/// draws the source with its library.
fn wrap(kind: Kind, src: &[u8], nonce: &str) -> Vec<u8> {
    let text = String::from_utf8_lossy(src);
    // As JSON inside a script element, with every `<` escaped so no `</script>` can end it.
    let data = serde_json::to_string(&text)
        .unwrap_or_default()
        .replace('<', "\\u003c");
    let head = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <script type=\"importmap\" nonce=\"{nonce}\">{IMPORT_MAP}</script>"
    );
    let source = format!("<script type=\"application/json\" id=\"src\">{data}</script>");
    let read = "const src=JSON.parse(document.getElementById('src').textContent);";
    let page = match kind {
        Kind::Html => return with_import_map(&text, &head).into_bytes(),
        Kind::Jsx => {
            let tailwind = needed(kind, &text).contains(&"tailwind.js");
            let tailwind = if tailwind {
                format!("<script src=\"/rt/tailwind.js\" crossorigin nonce=\"{nonce}\"></script>")
            } else {
                String::new()
            };
            format!(
                "{head}{tailwind}</head><body><div id=\"root\"></div>{source}\
                 <script type=\"module\" src=\"/rt/boot.mjs\" nonce=\"{nonce}\"></script></body></html>"
            )
        }
        Kind::Mermaid => format!(
            "{head}<script src=\"/rt/mermaid.tiny.js\" nonce=\"{nonce}\"></script></head>\
             <body><div id=\"root\"></div>{source}<script type=\"module\" nonce=\"{nonce}\">{read}\
             try{{mermaid.initialize({{startOnLoad:false,securityLevel:'strict'}});\
             const{{svg}}=await mermaid.render('a',src);root.innerHTML=svg}}\
             catch(e){{root.textContent=String(e)}}</script></body></html>"
        ),
        Kind::Tex => format!(
            "{head}</head><body><div id=\"root\"></div>{source}\
             <script type=\"module\" nonce=\"{nonce}\">{read}\
             try{{const k=(await import('katex')).default;\
             k.render(src,root,{{output:'mathml',displayMode:true,throwOnError:false}})}}\
             catch(e){{root.textContent=String(e)}}</script></body></html>"
        ),
        Kind::Code => format!(
            "{head}<link rel=\"stylesheet\" href=\"/rt/highlight.css\"></head><body>\
             <pre><code id=\"root\"></code></pre>{source}<script type=\"module\" nonce=\"{nonce}\">\
             {read}root.textContent=src;\
             try{{const h=(await import('/rt/highlight.min.js')).default;h.highlightElement(root)}}\
             catch(e){{}}</script></body></html>"
        ),
        _ => return src.to_vec(),
    };
    page.into_bytes()
}

/// The import map goes first in `<head>`, before any module script of the page.
fn with_import_map(html: &str, head: &str) -> String {
    let map = head.split_once("<script").map_or("", |(_, rest)| rest);
    let tag = format!("<script{map}");
    let lower = html.to_ascii_lowercase();
    match lower
        .find("<head")
        .and_then(|i| html.get(i..)?.find('>').map(|j| i + j + 1))
    {
        Some(at) => format!(
            "{}{tag}{}",
            html.get(..at).unwrap_or_default(),
            html.get(at..).unwrap_or_default()
        ),
        None => format!("<!doctype html><html><head><meta charset=\"utf-8\">{tag}</head>{html}"),
    }
}

/// The file of `path` (relative to the workspace or absolute), if it lies in the workspace's
/// `.log10/artifacts/` after every link is followed.
fn resolve(workspace: &str, path: &str) -> Result<PathBuf, String> {
    let refused = || "アーティファクトの場所（.log10/artifacts/）の外は開けません".to_owned();
    let ws = Path::new(workspace);
    if !ws.is_absolute() {
        return Err(refused());
    }
    let root = ws.join(".log10").join("artifacts");
    let root = std::fs::canonicalize(&root).map_err(|_| refused())?;
    let file = std::fs::canonicalize(ws.join(path)).map_err(|e| e.to_string())?;
    if file.starts_with(&root) && file.is_file() {
        Ok(file)
    } else {
        Err(refused())
    }
}

fn read_text(file: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(file).map_err(|e| e.to_string())?;
    if meta.len() > FILE_LIMIT as u64 {
        return Err("大きすぎるので開けません".into());
    }
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|_| "文字のファイルではありません".into())
}

/// 128 random bits as hex: a frame's path and a document's nonce.
fn token() -> Result<String, String> {
    let mut b = [0u8; 16];
    rustls_rustcrypto::provider()
        .secure_random
        .fill(&mut b)
        .map_err(|_| "乱数が得られません".to_owned())?;
    Ok(hex(&b))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("log10-art-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(d.join(".log10/artifacts")).unwrap();
        d
    }

    fn get(a: &Artifacts, url: &str) -> Response<Cow<'static, [u8]>> {
        a.serve(&Request::builder().uri(url).body(Vec::new()).unwrap())
    }

    fn header<'a>(r: &'a Response<Cow<'static, [u8]>>, k: &str) -> &'a str {
        r.headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    }

    /// A table of one library, `mermaid.tiny.js`, whose pinned content is `abc`.
    const ABC: &[Lib] = &[lib(
        "mermaid.tiny.js",
        "mermaid@0.0.0/x.js",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    )];

    /// A runnable shell on `ABC` whose Host gets `body` from the network (and keeps it only
    /// with the pinned hash, as `Command::Library` does); and how often it was asked.
    fn with_net(
        home: PathBuf,
        body: Result<&'static [u8], &'static str>,
    ) -> (Artifacts, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        let cache = home.join("cache/artifact-runtime");
        let fetch = move |npm: &str, sha: &str| {
            assert_eq!(npm, "mermaid@0.0.0/x.js");
            c.fetch_add(1, Ordering::SeqCst);
            let b = body.map_err(str::to_owned)?;
            if log10_host::fetch::sha256(b).as_deref() != Some(sha) {
                return Err(format!("{npm} is not the pinned file"));
            }
            std::fs::create_dir_all(&cache).unwrap();
            std::fs::write(cache.join(sha), b).map_err(|e| e.to_string())
        };
        let a = Artifacts {
            libs: ABC,
            fetch: Arc::new(fetch),
            ..Artifacts::new(home, Ok(()))
        };
        (a, calls)
    }

    #[test]
    fn sha256_matches_the_standard_vector() {
        assert_eq!(
            log10_host::fetch::sha256(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// The Host's reply reaches the thread that waits on it; another id is not one of ours.
    #[test]
    fn a_library_request_waits_for_the_hosts_reply() {
        let ws = temp("reply");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let a = Artifacts::desktop(ws.join("home"), tx);
        let b = a.clone();
        let t = std::thread::spawn(move || (b.fetch)("x@1/x.js", "ab"));
        let sent = rx.blocking_recv().unwrap();
        let env: log10_proto::Envelope = serde_json::from_str(&sent).unwrap();
        assert!(matches!(&env.cmd, log10_proto::Command::Library { npm, .. } if npm == "x@1/x.js"));
        assert!(!a.answer(1, &Ok(())));
        assert!(a.answer(env.id, &Err("x@1/x.js is not the pinned file".into())));
        assert!(
            t.join()
                .unwrap()
                .unwrap_err()
                .contains("not the pinned file")
        );
        std::fs::remove_dir_all(&ws).ok();
    }

    #[test]
    fn kinds_follow_the_extension_and_ask_only_for_what_they_use() {
        assert_eq!(Kind::of("a/b.TSX"), Kind::Jsx);
        assert_eq!(Kind::of("x.rs"), Kind::Code);
        assert!(Kind::Code.framed() && !Kind::Markdown.framed());
        let plain = needed(Kind::Jsx, "export default () => <p/>");
        assert!(plain.contains(&"babel.min.js") && !plain.contains(&"recharts.js"));
        let rich = needed(
            Kind::Jsx,
            "import {A} from 'recharts';import {B} from \"lucide-react\";<p className=\"p-4\"/>",
        );
        for f in ["recharts.js", "lucide.min.js", "tailwind.js"] {
            assert!(rich.contains(&f), "{f}");
        }
        assert!(needed(Kind::Svg, "<svg/>").is_empty());
        assert_eq!(needed(Kind::Mermaid, "graph TD"), ["mermaid.tiny.js"]);
        // Every file a document can ask for is in the table.
        let all = [rich, needed(Kind::Code, ""), needed(Kind::Tex, "")].concat();
        for f in all {
            assert!(LIBS.iter().any(|l| l.file == f), "{f}");
        }
    }

    #[test]
    fn only_files_inside_the_artifacts_folder_open() {
        let ws = temp("resolve");
        std::fs::write(ws.join(".log10/artifacts/a.html"), "<p>x").unwrap();
        std::fs::write(ws.join("secret.txt"), "s").unwrap();
        let w = ws.to_string_lossy();
        assert!(resolve(&w, ".log10/artifacts/a.html").is_ok());
        assert!(resolve(&w, &ws.join(".log10/artifacts/a.html").to_string_lossy()).is_ok());
        assert!(resolve(&w, ".log10/artifacts/../../secret.txt").is_err());
        assert!(resolve(&w, "secret.txt").is_err());
        assert!(resolve(&w, &ws.join("secret.txt").to_string_lossy()).is_err());
        assert!(resolve(&w, ".log10/artifacts").is_err(), "a folder");
        assert!(resolve("relative", ".log10/artifacts/a.html").is_err());
        std::fs::remove_dir_all(&ws).ok();
    }

    #[test]
    fn extra_browser_arguments_stop_artifacts_unless_only_a_devtools_port() {
        assert!(extra_args_ok(""));
        assert!(extra_args_ok(" --remote-debugging-port=9222 "));
        assert!(!extra_args_ok("--proxy-server=direct://"));
        assert!(!extra_args_ok(
            "--remote-debugging-port=9222 --webrtc-ip-handling-policy=default"
        ));
        assert!(!extra_args_ok("--remote-debugging-port=x"));
    }

    #[test]
    fn a_framed_artifact_gets_a_secret_url_and_the_enclosure() {
        let ws = temp("serve");
        let html = "<html><head><title>t</title></head><body>x";
        std::fs::write(ws.join(".log10/artifacts/a.html"), html).unwrap();
        std::fs::write(ws.join(".log10/artifacts/n.md"), "# n").unwrap();
        let a = Artifacts::new(ws.join("home"), Ok(()));
        let w = ws.to_string_lossy();
        let ToPage::Artifact {
            url: Some(url),
            text: Some(t),
            ..
        } = a.open(&w, ".log10/artifacts/a.html", None)
        else {
            panic!("no url");
        };
        assert!(t.contains("<title>t</title>"));
        let path = url.strip_prefix(ORIGIN).unwrap();
        assert_eq!(path.len(), "/a/".len() + 32 + 1);
        let r = get(&a, &format!("{SCHEME}://localhost{path}"));
        assert_eq!(r.status(), 200);
        let csp = header(&r, "Content-Security-Policy");
        for d in [
            "sandbox allow-scripts;",
            "default-src 'none'",
            "connect-src 'none'",
            "frame-src 'none'",
            "form-action 'none'",
            "frame-ancestors http://log10.localhost",
        ] {
            assert!(csp.contains(d), "{d}: {csp}");
        }
        let body = String::from_utf8_lossy(r.body());
        assert!(
            body.starts_with("<html><head><script type=\"importmap\""),
            "{body}"
        );
        // A guessed id is not served; Markdown is drawn by the page.
        let guess = format!("{SCHEME}://localhost/a/{}/", "0".repeat(32));
        assert_eq!(get(&a, &guess).status(), 404);
        let ToPage::Artifact { url, text, .. } = a.open(&w, ".log10/artifacts/n.md", None) else {
            panic!()
        };
        assert_eq!((url, text.as_deref()), (None, Some("# n")));
        std::fs::remove_dir_all(&ws).ok();
    }

    #[test]
    fn source_only_shells_serve_nothing_and_say_why() {
        let ws = temp("source");
        let jsx = "export default () => <p/>";
        std::fs::write(ws.join(".log10/artifacts/a.jsx"), jsx).unwrap();
        let a = Artifacts::source_only(ws.join("home"));
        let w = ws.to_string_lossy();
        let ToPage::Artifact {
            url, text, note, ..
        } = a.open(&w, ".log10/artifacts/a.jsx", None)
        else {
            panic!()
        };
        assert!(url.is_none() && text.is_some() && note.is_some());
        assert_eq!(
            get(&a, &format!("{SCHEME}://localhost/rt/boot.mjs")).status(),
            403
        );
        std::fs::remove_dir_all(&ws).ok();
    }

    #[test]
    fn a_fetched_library_with_another_hash_is_refused_and_not_kept() {
        let ws = temp("mismatch");
        let (a, calls) = with_net(ws.join("home"), Ok(b"abd"));
        assert!(a.ensure("mermaid.tiny.js").is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            !ws.join("home/cache/artifact-runtime")
                .join(ABC[0].sha256)
                .exists()
        );
        let lib = format!("{SCHEME}://localhost/rt/mermaid.tiny.js");
        assert_eq!(get(&a, &lib).status(), 404);
        // A cached file that does not match is not served either: it is fetched again.
        std::fs::create_dir_all(ws.join("home/cache/artifact-runtime")).unwrap();
        std::fs::write(
            ws.join("home/cache/artifact-runtime").join(ABC[0].sha256),
            "abd",
        )
        .unwrap();
        assert!(a.ensure("mermaid.tiny.js").is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        std::fs::remove_dir_all(&ws).ok();
    }

    #[test]
    fn a_fetched_library_that_matches_is_kept_and_then_needs_no_network() {
        let ws = temp("hit");
        let (a, calls) = with_net(ws.join("home"), Ok(b"abc"));
        assert_eq!(a.ensure("mermaid.tiny.js").unwrap().as_slice(), b"abc");
        let cached = ws.join("home/cache/artifact-runtime").join(ABC[0].sha256);
        assert_eq!(std::fs::read(&cached).unwrap(), b"abc");
        // A new shell (another start) reads the cache: no network.
        let (b, calls_b) = with_net(ws.join("home"), Err("offline"));
        assert_eq!(b.ensure("mermaid.tiny.js").unwrap().as_slice(), b"abc");
        assert_eq!(calls_b.load(Ordering::SeqCst), 0);
        let lib = get(&b, &format!("{SCHEME}://localhost/rt/mermaid.tiny.js"));
        assert_eq!(lib.status(), 200);
        assert_eq!(lib.body().as_ref(), b"abc");
        assert_eq!(header(&lib, "Access-Control-Allow-Origin"), "*");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        std::fs::remove_dir_all(&ws).ok();
    }

    #[test]
    fn offline_with_an_empty_cache_shows_the_source_and_why() {
        let ws = temp("offline");
        std::fs::write(ws.join(".log10/artifacts/d.mmd"), "graph TD; A-->B;").unwrap();
        let (a, calls) = with_net(ws.join("home"), Err("接続できません"));
        let w = ws.to_string_lossy();
        // The first answer comes at once; the one after the fetch says why there is no frame.
        let late = Arc::new(Mutex::new(None));
        let l = Arc::clone(&late);
        let sink: Sink = Arc::new(move |m| *l.lock().unwrap() = Some(m));
        let first = a.open(&w, ".log10/artifacts/d.mmd", Some(sink));
        assert!(matches!(
            first,
            ToPage::Artifact {
                url: None,
                note: Some(_),
                ..
            }
        ));
        let mut last = None;
        for _ in 0..200 {
            last = late.lock().unwrap().take();
            if last.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let Some(ToPage::Artifact {
            url,
            text,
            note: Some(note),
            ..
        }) = last
        else {
            panic!("no late answer");
        };
        assert!(url.is_none() && text.as_deref() == Some("graph TD; A-->B;"));
        assert!(note.contains("接続できません"), "{note}");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        std::fs::remove_dir_all(&ws).ok();
    }

    #[test]
    fn every_library_is_pinned() {
        for l in LIBS {
            assert_eq!(l.sha256.len(), 64, "{}", l.file);
            assert!(
                l.npm.contains('@') && !l.npm.contains("@latest"),
                "{}",
                l.npm
            );
        }
    }

    #[test]
    fn every_library_ships_its_licence() {
        let shipped = String::from_utf8_lossy(crate::assets::get("licenses.txt").unwrap());
        for l in LIBS {
            let (pkg, rest) = l.npm.rsplit_once('@').unwrap();
            let version = rest.split('/').next().unwrap();
            let section = format!("@@crate {pkg}\t{version}\t");
            assert!(shipped.contains(&section), "{section}");
        }
    }

    #[test]
    fn a_source_cannot_close_its_script_element() {
        let page = wrap(Kind::Jsx, b"</script><script>alert(1)</script>", "n");
        let page = String::from_utf8(page).unwrap();
        assert!(!page.contains("</script><script>alert"));
        assert!(page.contains("\\u003c/script>"));
        let page = String::from_utf8(wrap(Kind::Html, b"<p>no head</p>", "n")).unwrap();
        assert!(page.starts_with(
            "<!doctype html><html><head><meta charset=\"utf-8\"><script type=\"importmap\""
        ));
    }
}
