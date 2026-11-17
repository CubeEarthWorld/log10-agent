//! `web` (design §3.6): `web_fetch` and `web_search`. They reach the net only through the Host's
//! egress ([`Fetch`], backed by `log10_host::fetch::HttpFetch`): the URL's host is the touch
//! (`net:<host>` Read: outside contact is disclosure, §3.3), so an unlisted host asks or is
//! refused as the mode says, and the grant is redeemed for exactly that call. Results carry
//! `external`. A redirect is reported, not followed: its host is another disclosure.
//!
//! Search has no default provider and no default key. `web.toml` in the home names one:
//!
//! ```toml
//! [search]
//! url = "https://api.example.com/search?q={query}"   # {query} is URL-encoded
//! key_env = "EXAMPLE_API_KEY"                          # the variable that holds the key
//! key_header = "X-Api-Key"                             # where the key goes
//! ```

use futures_util::future::LocalBoxFuture;
use log10_host::fetch::{Fetched, HttpFetch};
use log10_host::tool::{Cx, Extension, Home, Output, Tool};
use log10_kernel::grant::Grant;
use log10_kernel::key::Subject;
use log10_proto::{Callers, Class, EXTERNAL, Exposure, Json, Labels, Target, ToolSpec, Touch};
use serde::Deserialize;
use serde_json::{Value, json};
use std::rc::Rc;

/// The most of a page that is read at all; the Host's one shaping function then cuts what the
/// model sees and keeps the rest in the cell.
const READ_MAX: usize = 2 << 20;

/// The Host's GET, as a port (tests give a fake).
pub trait Fetch {
    fn get<'a>(
        &'a self,
        grant: Grant,
        subject: &'a Subject,
        url: &'a str,
        headers: &'a [(String, String)],
        max: usize,
    ) -> LocalBoxFuture<'a, Result<Fetched, String>>;
}

impl Fetch for HttpFetch {
    fn get<'a>(
        &'a self,
        grant: Grant,
        subject: &'a Subject,
        url: &'a str,
        headers: &'a [(String, String)],
        max: usize,
    ) -> LocalBoxFuture<'a, Result<Fetched, String>> {
        Box::pin(HttpFetch::get(self, grant, subject, url, headers, max))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    url: String,
    #[serde(default)]
    key_env: Option<String>,
    #[serde(default = "key_header")]
    key_header: String,
}

fn key_header() -> String {
    "Authorization".into()
}

#[derive(Deserialize)]
struct File {
    search: Option<Search>,
}

pub struct Web {
    tools: Vec<Rc<dyn Tool>>,
}

enum Kind {
    Fetch,
    Search,
}

struct WebTool {
    spec: ToolSpec,
    kind: Kind,
    home: Rc<dyn Home>,
    fetch: Rc<dyn Fetch>,
}

pub fn extension(home: Rc<dyn Home>, fetch: Rc<dyn Fetch>) -> Rc<dyn Extension> {
    let mk = |name: &str, summary: &str, arg: &str, kind| {
        Rc::new(WebTool {
            spec: ToolSpec {
                name: name.to_owned(),
                summary: summary.to_owned(),
                schema: Json(
                    json!({"type": "object", "properties": {arg: {"type": "string"}}, "required": [arg]})
                        .to_string(),
                ),
                callers: Callers::Both,
                retryable: true,
                paths: Vec::new(),
            },
            kind,
            home: Rc::clone(&home),
            fetch: Rc::clone(&fetch),
        }) as Rc<dyn Tool>
    };
    let mut tools = vec![mk(
        "web_fetch",
        "Fetch an https page as text: {url}",
        "url",
        Kind::Fetch,
    )];
    // No provider, no tool: a search that can only fail is not offered (S7).
    if provider(home.as_ref()).is_ok() {
        tools.push(mk(
            "web_search",
            "Search the web: {query}",
            "query",
            Kind::Search,
        ));
    }
    Rc::new(Web { tools })
}

impl Extension for Web {
    fn id(&self) -> &str {
        "web"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        self.tools.clone()
    }

    fn groups(&self) -> Vec<(String, String)> {
        vec![("web".into(), "Read web pages and search the web".into())]
    }
}

fn net(host: &str) -> Touch {
    Touch {
        target: Target(format!("net:{host}")),
        class: Class::Read,
    }
}

fn host_of(url: &str) -> Option<String> {
    url::Url::parse(url).ok()?.host_str().map(str::to_owned)
}

fn provider(home: &dyn Home) -> Result<Search, String> {
    let text = home.read("web.toml").ok_or(
        "no search provider is configured: add a [search] section to web.toml in the log10 home",
    )?;
    let f: File =
        toml::from_str(&text).map_err(|e| format!("web.toml: invalid ({})", e.message()))?;
    let s = f.search.ok_or(
        "no search provider is configured: add a [search] section to web.toml in the log10 home",
    )?;
    if !s.url.contains("{query}") {
        return Err("web.toml: the search url needs {query}".into());
    }
    Ok(s)
}

impl WebTool {
    /// The URL to fetch and the headers to send for these arguments.
    fn request(&self, args: &Value) -> Result<(String, Vec<(String, String)>), String> {
        match self.kind {
            Kind::Fetch => {
                let u = args
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or("url is required")?;
                Ok((u.to_owned(), Vec::new()))
            }
            Kind::Search => {
                let q = args
                    .get("query")
                    .and_then(Value::as_str)
                    .ok_or("query is required")?;
                let p = provider(self.home.as_ref())?;
                let enc: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
                let mut headers = Vec::new();
                if let Some(var) = &p.key_env {
                    let key = std::env::var(var)
                        .map_err(|_| format!("the environment variable {var} is not set"))?;
                    headers.push((p.key_header.clone(), key));
                }
                Ok((p.url.replace("{query}", &enc), headers))
            }
        }
    }
}

impl Tool for WebTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn touches(&self, args: &Value) -> Vec<Touch> {
        self.request(args)
            .ok()
            .and_then(|(u, _)| host_of(&u))
            .map(|h| net(&h))
            .into_iter()
            .collect()
    }

    fn run<'a>(
        &'a self,
        args: Value,
        mut grants: Vec<Grant>,
        cx: Cx<'a>,
    ) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            let external = Labels::of(&[EXTERNAL]);
            let fail = |m: String| Output {
                labels: external.clone(),
                ..Output::error(format!("error: {m}"))
            };
            let (url, headers) = match self.request(&args) {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            let (Some(host), Some(grant), 1) = (host_of(&url), grants.pop(), grants.len() + 1)
            else {
                return fail("the url has no host".into());
            };
            let subject = Subject::new(
                &self.spec.name,
                &net(&host),
                &Json(args.to_string()),
                &[],
                cx.cell.root(),
            );
            match self
                .fetch
                .get(grant, &subject, &url, &headers, READ_MAX)
                .await
            {
                Err(e) => fail(e),
                Ok(r) => Output {
                    labels: external.clone(),
                    ..report(&r)
                },
            }
        })
    }

    fn exposure(&self) -> Exposure {
        Exposure::Deferred
    }
}

/// What the model reads of an answer.
fn report(r: &Fetched) -> Output {
    if let Some(to) = &r.location
        && (300..400).contains(&r.status)
    {
        return Output::ok(format!(
            "redirect ({}) to {to}: call web_fetch with that url if you want it (another host is another request)",
            r.status
        ));
    }
    let ty = r.content_type.to_ascii_lowercase();
    let textual = ty.is_empty()
        || ["text/", "json", "xml", "javascript"]
            .iter()
            .any(|t| ty.contains(t));
    let body = if !textual {
        format!("[{} bytes of {} not shown]", r.body.len(), r.content_type)
    } else {
        let t = String::from_utf8_lossy(&r.body);
        let t = if ty.contains("html") {
            html_text(&t)
        } else {
            t.into_owned()
        };
        if r.truncated {
            format!("{t}\n[the page was cut at {} bytes]", r.body.len())
        } else {
            t
        }
    };
    if (200..300).contains(&r.status) {
        Output::ok(body)
    } else {
        Output::error(format!("error: HTTP {}\n{body}", r.status))
    }
}

/// The `href` of an `<a ...>` tag, unless it goes nowhere (`#…`, `javascript:`).
fn href(tag: &str) -> Option<String> {
    let at = tag.to_ascii_lowercase().find("href=")? + 5;
    let rest = tag.get(at..)?;
    let v = match rest.chars().next()? {
        q @ ('"' | '\'') => rest.get(1..)?.split(q).next()?,
        _ => rest.split(|c: char| c.is_whitespace() || c == '>').next()?,
    };
    let keep =
        !v.is_empty() && !v.starts_with('#') && !v.to_ascii_lowercase().starts_with("javascript:");
    keep.then(|| v.to_owned())
}

/// Text of an HTML page: no scripts, styles or tags, common entities decoded, blank runs folded.
/// A link keeps its target after its text, ` (url)`, so the model can follow it (S7).
fn html_text(h: &str) -> String {
    let mut out = String::with_capacity(h.len() / 2);
    let lower = h.to_ascii_lowercase();
    let (mut i, bytes) = (0, h.as_bytes());
    let mut link: Option<String> = None;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'<') {
            let rest = lower.get(i..).unwrap_or_default();
            let skip = ["script", "style"]
                .iter()
                .find(|t| rest.starts_with(&format!("<{t}")));
            let end = match skip {
                Some(t) => rest
                    .find(&format!("</{t}"))
                    .and_then(|j| rest.get(j..)?.find('>').map(|k| j + k)),
                None => rest.find('>'),
            };
            match end {
                Some(e) => {
                    let tag = h.get(i..=i + e).unwrap_or_default();
                    if rest.starts_with("<a ") {
                        link = href(tag);
                    } else if rest.starts_with("</a")
                        && let Some(u) = link.take()
                    {
                        out.push_str(&format!(" ({u})"));
                    }
                    i += e + 1;
                    out.push(' ');
                }
                None => break,
            }
        } else {
            let c = h.get(i..).and_then(|s| s.chars().next()).unwrap_or(' ');
            out.push(c);
            i += c.len_utf8();
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let lines: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{FakeCell, FakeHome};
    use log10_proto::{Mode, SessionId};
    use std::cell::RefCell;

    struct Fake {
        seen: RefCell<Vec<String>>,
        reply: Fetched,
    }

    impl Fetch for Fake {
        fn get<'a>(
            &'a self,
            _: Grant,
            s: &'a Subject,
            url: &'a str,
            _headers: &'a [(String, String)],
            _: usize,
        ) -> LocalBoxFuture<'a, Result<Fetched, String>> {
            self.seen
                .borrow_mut()
                .push(format!("{} {}", s.tool(), s.touch().target.0));
            let _ = url;
            Box::pin(async move { Ok(self.reply.clone()) })
        }
    }

    fn page(status: u16, ty: &str, body: &str) -> Fetched {
        Fetched {
            status,
            content_type: ty.into(),
            location: None,
            body: body.as_bytes().to_vec(),
            truncated: false,
            headers: vec![],
        }
    }

    fn tools(files: &[(&str, &str)], reply: Fetched) -> (Vec<Rc<dyn Tool>>, Rc<Fake>) {
        let fake = Rc::new(Fake {
            seen: RefCell::default(),
            reply,
        });
        let e = extension(
            Rc::new(FakeHome::new(files)),
            Rc::clone(&fake) as Rc<dyn Fetch>,
        );
        (e.tools(), fake)
    }

    fn named(t: &[Rc<dyn Tool>], n: &str) -> Rc<dyn Tool> {
        Rc::clone(t.iter().find(|t| t.spec().name == n).unwrap())
    }

    async fn run(t: &Rc<dyn Tool>, args: Value) -> Output {
        use log10_kernel::decide::Rules;
        let touches = t.touches(&args);
        let mut grants = Vec::new();
        for touch in &touches {
            let s = Subject::new(&t.spec().name, touch, &Json(args.to_string()), &[], "/w");
            let g = log10_kernel::grant::authorize(
                &s,
                &Rules::default(),
                &Labels::default(),
                &mandate(),
            )
            .ok()
            .unwrap();
            grants.push(g);
        }
        let (id, cell) = (SessionId("s".into()), FakeCell::new("/w", &[]));
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        t.run(
            args,
            grants,
            Cx {
                session: &id,
                cell: &cell,
                cancel,
            },
        )
        .await
    }

    fn mandate() -> log10_proto::Mandate {
        use log10_proto::{Budget, View, Workspace};
        log10_proto::Mandate {
            view: View {
                workspace: Workspace::Rw,
                hidden: Default::default(),
                readonly: Default::default(),
                labelled: Default::default(),
            },
            mode: Mode::Full,
            rules: vec![],
            budget: Budget {
                tokens: u64::MAX,
                cost_micros: u64::MAX,
                deadline_ms: None,
                agents: u32::MAX,
                concurrency: u32::MAX,
                writers: u32::MAX,
                questions: u32::MAX,
            },
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn fetch_touches_the_urls_host_and_its_result_is_external_text() {
        let (t, fake) = tools(
            &[],
            page(
                200,
                "text/html; charset=utf-8",
                "<html><style>p{}</style><body><script>x()</script><p>Hello &amp; welcome</p></body></html>",
            ),
        );
        let f = named(&t, "web_fetch");
        let args = json!({"url": "https://Docs.Example.org:8443/a?b=1"});
        let touch = f.touches(&args);
        assert_eq!(touch, [net("docs.example.org")]);
        let o = run(&f, args).await;
        assert_eq!(o.model, "Hello & welcome");
        assert!(Labels::of(&[EXTERNAL]).is_subset(&o.labels));
        assert_eq!(fake.seen.borrow()[0], "web_fetch net:docs.example.org");
        // No usable url, no touch and no request.
        assert!(f.touches(&json!({"url": "not a url"})).is_empty());
        assert_eq!(fake.seen.borrow().len(), 1);
        assert!(
            run(&f, json!({"url": "not a url"}))
                .await
                .model
                .starts_with("error")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_redirect_error_and_a_binary_are_told_plainly() {
        let mut r = page(301, "", "");
        r.location = Some("https://other.example/x".into());
        let (t, _) = tools(&[], r);
        let o = run(
            &named(&t, "web_fetch"),
            json!({"url": "https://a.example/"}),
        )
        .await;
        assert!(
            o.model
                .contains("redirect (301) to https://other.example/x")
        );
        let (t, _) = tools(&[], page(404, "text/plain", "nope"));
        let o = run(
            &named(&t, "web_fetch"),
            json!({"url": "https://a.example/"}),
        )
        .await;
        assert_eq!(
            (o.status, o.model.as_str()),
            (log10_proto::Outcome::Error, "error: HTTP 404\nnope")
        );
        let (t, _) = tools(&[], page(200, "image/png", "\u{1}\u{2}"));
        let o = run(
            &named(&t, "web_fetch"),
            json!({"url": "https://a.example/"}),
        )
        .await;
        assert!(o.model.starts_with("[2 bytes of image/png"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn search_has_no_default_provider_and_uses_the_configured_one() {
        // S7: without a provider there is no search tool to call.
        let (t, _) = tools(&[], page(200, "application/json", "{}"));
        assert!(t.iter().all(|t| t.spec().name != "web_search"));
        let (t, _) = tools(
            &[("web.toml", "[search]\nurl = \"https://x/\"\n")],
            page(200, "", ""),
        );
        assert!(
            t.iter().all(|t| t.spec().name != "web_search"),
            "no {{query}}"
        );
        let cfg = "[search]\nurl = \"https://api.search.example/q?q={query}\"\n";
        let (t, fake) = tools(
            &[("web.toml", cfg)],
            page(200, "application/json", "{\"r\":1}"),
        );
        let s = named(&t, "web_search");
        assert_eq!(
            s.touches(&json!({"query": "a b&c"})),
            [net("api.search.example")]
        );
        let o = run(&s, json!({"query": "a b&c"})).await;
        assert_eq!(o.model, "{\"r\":1}");
        assert!(Labels::of(&[EXTERNAL]).is_subset(&o.labels));
        // A key that is named but not set is an error, not a keyless request.
        let cfg = "[search]\nurl = \"https://api.search.example/q?q={query}\"\nkey_env = \"LOG10_TEST_NO_SUCH_KEY\"\n";
        let (t, fake2) = tools(&[("web.toml", cfg)], page(200, "application/json", "{}"));
        let o = run(&named(&t, "web_search"), json!({"query": "x"})).await;
        assert!(o.model.contains("LOG10_TEST_NO_SUCH_KEY") && fake2.seen.borrow().is_empty());
        drop(fake);
    }

    /// S7: a link's URL stays next to its text; a link to nowhere adds nothing.
    #[test]
    fn links_keep_their_url() {
        let t = html_text(
            "<p>See <a class=x href=\"https://a.example/doc?x=1&amp;y=2\">the docs</a> and <a href='#top'>top</a>.</p>",
        );
        assert!(
            t.contains("the docs (https://a.example/doc?x=1&y=2)"),
            "{t}"
        );
        assert!(t.contains("top") && !t.contains("#top"), "{t}");
    }
}
