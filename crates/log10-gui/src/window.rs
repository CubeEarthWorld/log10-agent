//! The window: tao + wry, the page from `log10://` under the CSP, page messages on IPC, Host
//! events from the link thread. Overload never closes the window: when the page falls behind,
//! queued deltas are dropped and the page resubscribes for snapshots (ui.md §5).
use crate::files::{self, GUI_FILE, Writes};
use crate::gate::Gate;
use crate::link::{self, Out};
use crate::state::{self, GuiState, Place};
use crate::{assets, report};
use log10_proto::{Command, Envelope};
use log10_ui::msg::{FileRef, FromPage, Link, MESSAGE_LIMIT, STATE_LIMIT, ToPage};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Instant;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use tokio::sync::mpsc::UnboundedSender;
use wry::{WebContext, WebViewBuilder, http::Response};

/// Batches sent to the page and not yet acknowledged.
const IN_FLIGHT: usize = 4;
/// Messages waiting for the page; past this the queue is dropped and the page resyncs.
const QUEUE_LIMIT: usize = 4096;
const BATCH: usize = 256;
/// Ids of the commands the shell sends itself (gated answers), apart from the page's.
const SHELL_IDS: u64 = 1 << 62;

enum Ev {
    Link(Out),
    Models(ToPage),
    Page(String),
}

fn unquote_toml(s: &str) -> String {
    let s = s.trim();
    if let Some(inner) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        inner.replace("\\\"", "\"").replace("\\\\", "\\")
    } else if let Some(inner) = s.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        inner.to_owned()
    } else {
        s.to_owned()
    }
}

fn quote_toml(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn parse_providers_toml(text: &str) -> std::collections::BTreeMap<String, crate::db::ProviderRow> {
    let mut out = std::collections::BTreeMap::new();
    let mut cur_name: Option<String> = None;
    let mut cur = crate::db::ProviderRow {
        format: "chat".into(),
        base_url: String::new(),
        api_key_env: String::new(),
        key: String::new(),
        enabled: true,
    };
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some(n) = cur_name.take() {
                out.insert(n, cur.clone());
            }
            let n = unquote_toml(name.trim());
            if !n.is_empty() {
                cur_name = Some(n);
                cur = crate::db::ProviderRow {
                    format: "chat".into(),
                    base_url: String::new(),
                    api_key_env: String::new(),
                    key: String::new(),
                    enabled: true,
                };
            }
        } else if let Some((k, v)) = line.split_once('=')
            && cur_name.is_some()
        {
            let trimmed = v.trim();
            match k.trim() {
                "format" => cur.format = unquote_toml(trimmed),
                "base_url" => cur.base_url = unquote_toml(trimmed),
                "api_key_env" => cur.api_key_env = unquote_toml(trimmed),
                "key" => cur.key = unquote_toml(trimmed),
                "enabled" => cur.enabled = trimmed != "false",
                _ => {}
            }
        }
    }
    if let Some(n) = cur_name {
        out.insert(n, cur);
    }
    out
}

fn providers_to_toml(map: &std::collections::BTreeMap<String, crate::db::ProviderRow>) -> String {
    let mut out = String::new();
    for (name, r) in map {
        out.push_str(&format!("[{name}]\n"));
        out.push_str(&format!("format = {}\n", quote_toml(&r.format)));
        out.push_str(&format!("base_url = {}\n", quote_toml(&r.base_url)));
        if !r.api_key_env.is_empty() {
            out.push_str(&format!("api_key_env = {}\n", quote_toml(&r.api_key_env)));
        }
        if !r.key.is_empty() {
            out.push_str(&format!("key = {}\n", quote_toml(&r.key)));
        }
        if !r.enabled {
            out.push_str("enabled = false\n");
        }
        out.push('\n');
    }
    out
}

fn app_page(url: &str) -> bool {
    matches!(
        url,
        "log10://localhost/index.html"
            | "http://log10.localhost/index.html"
            | "https://log10.localhost/index.html"
    )
}

struct Shell {
    queue: VecDeque<ToPage>,
    in_flight: usize,
    /// The page announced itself; before that, nothing is sent.
    ready: bool,
    link: Link,
    gate: Gate,
    nonces: u64,
    answers: u64,
    host: UnboundedSender<String>,
    models: UnboundedSender<crate::models::FetchReq>,
    async_tx: Option<tao::event_loop::EventLoopProxy<Ev>>,
    gui: GuiState,
    state_path: PathBuf,
    /// Where sessions start when the page names no existing folder.
    workspace: String,
    home: PathBuf,
    writes: Writes,
    /// A new card arrived: ask for the person's attention if the window is in the background.
    alert: bool,
}

impl Shell {
    fn to_host(&self, id: u64, cmd: Command) {
        if let Ok(s) = serde_json::to_string(&Envelope { id, cmd }) {
            // A closed link thread only happens at exit.
            self.host.send(s).ok();
        }
    }

    fn push(&mut self, m: ToPage) {
        self.queue.push_back(m);
        if self.queue.len() > QUEUE_LIMIT {
            self.queue.clear();
            self.queue.push_back(ToPage::Resync);
            self.queue.push_back(ToPage::Link {
                link: self.link.clone(),
            });
            self.queue.extend(self.gate.all());
        }
    }

    fn save(&self) {
        if let Err(e) = state::save(&self.state_path, &self.gui) {
            report(&format!("gui-state: {e}"));
        }
    }

    fn page(&mut self, json: &str, now: Instant) {
        if json.len() > MESSAGE_LIMIT {
            return;
        }
        let Ok(m) = serde_json::from_str::<FromPage>(json) else {
            report("IPC refused: invalid page message");
            return;
        };
        match m {
            FromPage::Ready => {
                self.ready = true;
                self.in_flight = 0;
                self.queue.clear();
                self.push(ToPage::State {
                    state: self.gui.page.clone(),
                });
                self.push(ToPage::Link {
                    link: self.link.clone(),
                });
                for c in self.gate.all() {
                    self.push(c);
                }
                self.push(ToPage::Workspace {
                    path: self.workspace.clone(),
                });
                self.push(ToPage::Sessions {
                    list: files::sessions(&self.home),
                });
                if let Ok(cache) = crate::db::list_model_cache(&self.home) {
                    for (provider, models) in cache {
                        self.push(ToPage::ProviderModels {
                            provider,
                            models: models.into_iter().map(crate::models::to_ui_model).collect(),
                            error: None,
                        });
                    }
                }
                self.models.send(crate::models::FetchReq::All).ok();
            }
            FromPage::Command { id, cmd } => match cmd {
                Command::Hello { .. } | Command::Answer { .. } => self.push(ToPage::Refused {
                    reason: "この操作は画面から送れません".into(),
                }),
                // The page names the session; where it runs is the shell's to say.
                Command::Start {
                    session,
                    role,
                    model,
                    mode,
                    approver,
                    workspace,
                    ..
                } => self.to_host(
                    id,
                    Command::Start {
                        session,
                        role,
                        model,
                        mode,
                        approver,
                        workspace: existing_dir(&workspace)
                            .unwrap_or_else(|| self.workspace.clone()),
                        env: Vec::new(),
                        cell: "host".into(),
                        exec: false,
                    },
                ),
                other => self.to_host(id, other),
            },
            FromPage::Answer {
                nonce,
                choice,
                scope,
            } => match self.gate.answer(&nonce, choice, scope, now) {
                Ok(cmd) => {
                    self.answers += 1;
                    self.to_host(SHELL_IDS + self.answers, cmd);
                }
                Err(reason) => self.push(ToPage::Refused { reason }),
            },
            FromPage::Save { state } => {
                if state.len() <= STATE_LIMIT {
                    self.gui.page = Some(state);
                    self.save();
                }
            }
            FromPage::Ack => self.in_flight = self.in_flight.saturating_sub(1),
            FromPage::Read { file } => {
                let (text, error) = match &file {
                    FileRef::Home(p) if p == "config.json" => {
                        match crate::db::get_setting(&self.home, "config") {
                            Ok(Some(t)) => (Some(t), None),
                            Ok(None) => match files::resolve(&file, &self.home, false)
                                .and_then(|p| files::read(&p))
                            {
                                Ok(t) => (t, None),
                                Err(e) => (None, Some(e)),
                            },
                            Err(e) => (None, Some(e)),
                        }
                    }
                    FileRef::Home(p) if p == GUI_FILE => {
                        match crate::db::get_setting(&self.home, "gui") {
                            Ok(Some(t)) => (Some(t), None),
                            Ok(None) => match files::resolve(&file, &self.home, false)
                                .and_then(|p| files::read(&p))
                            {
                                Ok(t) => (t, None),
                                Err(e) => (None, Some(e)),
                            },
                            Err(e) => (None, Some(e)),
                        }
                    }
                    FileRef::Home(p) if p == "providers.toml" => {
                        match crate::db::list_providers(&self.home) {
                            Ok(map) if !map.is_empty() => (Some(providers_to_toml(&map)), None),
                            Ok(_) => match files::resolve(&file, &self.home, false)
                                .and_then(|p| files::read(&p))
                            {
                                Ok(t) => (t, None),
                                Err(e) => (None, Some(e)),
                            },
                            Err(e) => (None, Some(e)),
                        }
                    }
                    _ => match files::resolve(&file, &self.home, false)
                        .and_then(|p| files::read(&p))
                    {
                        Ok(t) => (t, None),
                        Err(e) => (None, Some(e)),
                    },
                };
                self.push(ToPage::File { file, text, error });
            }
            FromPage::Propose { file, text } => match files::resolve(&file, &self.home, true) {
                Ok(path) => {
                    // Provider and key settings save immediately to the Rust DB / key store.
                    match &file {
                        FileRef::Home(p) if p == "providers.toml" => {
                            let map = parse_providers_toml(&text);
                            match crate::db::replace_providers(&self.home, &map) {
                                Ok(()) => {
                                    self.push(ToPage::Written { file });
                                    self.models.send(crate::models::FetchReq::All).ok();
                                }
                                Err(reason) => self.push(ToPage::Refused { reason }),
                            }
                        }
                        FileRef::Home(p) if p == "config.json" => {
                            if serde_json::from_str::<serde_json::Value>(&text).is_err() {
                                self.push(ToPage::Refused {
                                    reason: "JSON として読めません".into(),
                                });
                            } else {
                                match crate::db::set_setting(&self.home, "config", &text) {
                                    Ok(()) => {
                                        self.push(ToPage::Written { file });
                                        self.models.send(crate::models::FetchReq::All).ok();
                                    }
                                    Err(reason) => self.push(ToPage::Refused { reason }),
                                }
                            }
                        }
                        FileRef::Home(p) if p.starts_with("keys/") => {
                            let key_id = p.trim_start_matches("keys/").to_owned();
                            match files::write(&path, &text) {
                                Ok(()) => {
                                    self.push(ToPage::Written { file });
                                    self.models.send(crate::models::FetchReq::One(key_id)).ok();
                                }
                                Err(reason) => self.push(ToPage::Refused { reason }),
                            }
                        }
                        _ => {
                            let nonce = self.writes.propose(file.clone(), path, text, now);
                            self.push(ToPage::Proposed { file, nonce });
                        }
                    }
                }
                Err(reason) => self.push(ToPage::Refused { reason }),
            },
            FromPage::Commit { nonce } => match self.writes.commit(&nonce, now) {
                Ok(file) => self.push(ToPage::Written { file }),
                Err(reason) => self.push(ToPage::Refused { reason }),
            },
            FromPage::WriteGui { text } => {
                let file = FileRef::Home(GUI_FILE.into());
                if serde_json::from_str::<serde_json::Value>(&text).is_err() {
                    self.push(ToPage::Refused {
                        reason: "JSON として読めません".into(),
                    });
                } else {
                    match crate::db::set_setting(&self.home, "gui", &text) {
                        Ok(()) => self.push(ToPage::Written { file }),
                        Err(reason) => self.push(ToPage::Refused { reason }),
                    }
                }
            }
            FromPage::Open { url } => {
                if let Err(reason) = files::open_url(&url) {
                    self.push(ToPage::Refused { reason });
                }
            }
            FromPage::ListSessions => {
                let list = files::sessions(&self.home);
                self.push(ToPage::Sessions { list });
            }
            FromPage::FetchModels { provider } => {
                let req = match provider {
                    Some(p) => crate::models::FetchReq::One(p),
                    None => crate::models::FetchReq::All,
                };
                self.models.send(req).ok();
            }
            FromPage::PickFolder { initial } => {
                if let Some(proxy) = self.async_tx.clone() {
                    std::thread::Builder::new()
                        .name("log10-folder".into())
                        .spawn(move || {
                            let path = files::pick_folder_blocking(initial.as_deref());
                            proxy
                                .send_event(Ev::Models(ToPage::PickedFolder { path }))
                                .ok();
                        })
                        .ok();
                }
            }
            FromPage::ListDirs { path } => {
                let (path, parent, dirs) = files::list_dirs(&path, &self.workspace);
                self.push(ToPage::Dirs { path, parent, dirs });
            }
        }
    }

    fn host_event(&mut self, out: Out, now: Instant) {
        match out {
            Out::Link(link) => {
                if link != Link::Up {
                    self.gate.clear();
                }
                self.link = link.clone();
                self.push(ToPage::Link { link });
            }
            Out::Event(ev) => {
                let n = &mut self.nonces;
                let cards = self.gate.observe(&ev, now, &mut || {
                    *n += 1;
                    format!("c{n}")
                });
                self.push(ToPage::Event { ev: *ev });
                self.alert |= !cards.is_empty();
                for c in cards {
                    self.push(c);
                }
            }
        }
    }

    fn flush(&mut self, webview: &wry::WebView) {
        while self.ready && self.in_flight < IN_FLIGHT && !self.queue.is_empty() {
            let batch: Vec<ToPage> = self.queue.drain(..self.queue.len().min(BATCH)).collect();
            let Ok(json) = serde_json::to_string(&batch) else {
                continue;
            };
            let Ok(arg) = serde_json::to_string(&json) else {
                continue;
            };
            match webview.evaluate_script(&format!("log10_recv({arg})")) {
                Ok(()) => self.in_flight += 1,
                Err(e) => report(&format!("page: {e}")),
            }
        }
    }
}

/// `path` if it names an existing folder (the page's choice of where a session runs).
fn existing_dir(path: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    (!path.is_empty() && p.is_absolute() && p.is_dir())
        .then(|| std::fs::canonicalize(p).ok())
        .flatten()
        // canonicalize gives `\\?\C:\...` on Windows; the Host wants the plain form.
        .map(|p| p.to_string_lossy().trim_start_matches(r"\\?\").to_owned())
}

fn place(window: &tao::window::Window) -> Place {
    let size = window.inner_size();
    let pos = window.outer_position().unwrap_or_default();
    Place {
        x: pos.x,
        y: pos.y,
        w: size.width,
        h: size.height,
        maximized: window.is_maximized(),
    }
}

fn restore(window: &tao::window::Window, p: Place) {
    if p.w < 320 || p.h < 240 {
        return;
    }
    window.set_inner_size(tao::dpi::PhysicalSize::new(p.w, p.h));
    // A place on a monitor that is gone would open the window off-screen.
    let on_screen = window.available_monitors().any(|m| {
        let (o, s) = (m.position(), m.size());
        let w = i32::try_from(s.width).unwrap_or(i32::MAX);
        let h = i32::try_from(s.height).unwrap_or(i32::MAX);
        (o.x..o.x.saturating_add(w)).contains(&p.x) && (o.y..o.y.saturating_add(h)).contains(&p.y)
    });
    if on_screen {
        window.set_outer_position(tao::dpi::PhysicalPosition::new(p.x, p.y));
    }
    window.set_maximized(p.maximized);
}

pub(crate) fn run(home: PathBuf, explicit_home: bool) -> Result<(), String> {
    std::fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    let state_path = state::path(&home);
    let gui = state::load(&state_path);
    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("log10")
        .with_inner_size(tao::dpi::LogicalSize::new(1280.0, 800.0))
        .build(&event_loop)
        .map_err(|e| e.to_string())?;
    if let Some(p) = gui.window {
        restore(&window, p);
    }
    let proxy = event_loop.create_proxy();
    let host = link::start(home.clone(), explicit_home, move |out| {
        proxy.send_event(Ev::Link(out)).ok();
    })?;
    let proxy_models = event_loop.create_proxy();
    let models = crate::models::start(home.clone(), move |msg| {
        proxy_models.send_event(Ev::Models(msg)).ok();
    })?;
    let workspace = std::env::current_dir()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    let async_tx = Some(event_loop.create_proxy());
    let mut shell = Shell {
        queue: VecDeque::new(),
        in_flight: 0,
        ready: false,
        link: Link::Connecting,
        gate: Gate::default(),
        nonces: 0,
        answers: 0,
        host,
        models,
        async_tx,
        gui,
        state_path,
        workspace,
        home: home.clone(),
        writes: Writes::default(),
        alert: false,
    };
    let user_css = home.join("theme.css");
    let mut context = WebContext::new(Some(home.join("gui-webview")));
    let ipc = event_loop.create_proxy();
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url("log10://localhost/index.html")
        .with_navigation_handler(|url| app_page(&url))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_custom_protocol("log10".into(), move |_, req| {
            let path = req.uri().path().trim_start_matches('/');
            // The person's theme file (ui.md §5 "カスタマイズ"): tokens only, under the same CSP.
            let user = (path == "user.css")
                .then(|| std::fs::read(&user_css).ok())
                .flatten()
                .filter(|b| b.len() <= 256 * 1024);
            let body: Option<Cow<'static, [u8]>> = match user {
                Some(b) => Some(Cow::Owned(b)),
                None if path == "user.css" => Some(Cow::Borrowed(b"")),
                None => (req.method() == "GET")
                    .then(|| assets::get(path))
                    .flatten()
                    .map(Cow::Borrowed),
            };
            let mut res = Response::builder()
                .status(if body.is_some() { 200 } else { 404 })
                .header("Content-Security-Policy", assets::CSP)
                .header("X-Content-Type-Options", "nosniff")
                .header("Cache-Control", "no-store");
            if body.is_some() {
                res = res.header("Content-Type", assets::mime(path));
            }
            let body = body.unwrap_or(Cow::Borrowed(b"Not found"));
            res.body(body.clone())
                .unwrap_or_else(|_| Response::new(body))
        })
        .with_ipc_handler(move |req| {
            if !app_page(&req.uri().to_string()) {
                report("IPC refused: foreign frame origin");
                return;
            }
            ipc.send_event(Ev::Page(req.body().clone())).ok();
        });
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        // The first flag is wry's default, which setting any arguments replaces.
        builder
            .with_additional_browser_args(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
                 --in-process-gpu --js-flags=--max-lazy --disable-background-networking \
                 --disable-component-update",
            )
            .with_browser_accelerator_keys(false)
            .with_default_context_menus(false)
    };
    let webview = builder.build(&window).map_err(|e| e.to_string())?;
    let mut minimized = false;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let _keep = &context;
        let now = Instant::now();
        match event {
            Event::UserEvent(Ev::Page(json)) => shell.page(&json, now),
            Event::UserEvent(Ev::Models(msg)) => shell.push(msg),
            Event::UserEvent(Ev::Link(out)) => {
                shell.host_event(out, now);
                if std::mem::take(&mut shell.alert) && !window.is_focused() {
                    window.request_user_attention(Some(
                        tao::window::UserAttentionType::Informational,
                    ));
                }
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } if window.is_minimized() != minimized => {
                minimized = !minimized;
                #[cfg(windows)]
                {
                    use wry::WebViewExtWindows;
                    let level = if minimized {
                        wry::MemoryUsageLevel::Low
                    } else {
                        wry::MemoryUsageLevel::Normal
                    };
                    webview.set_memory_usage_level(level).ok();
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                shell.gui.window = Some(place(&window));
                shell.save();
                *flow = ControlFlow::Exit;
                return;
            }
            _ => {}
        }
        shell.flush(&webview);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell() -> (Shell, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (models, _models_rx) = tokio::sync::mpsc::unbounded_channel();
        let s = Shell {
            queue: VecDeque::new(),
            in_flight: 0,
            ready: false,
            link: Link::Up,
            gate: Gate::default(),
            nonces: 0,
            answers: 0,
            host: tx,
            models,
            async_tx: None,
            gui: GuiState::default(),
            state_path: std::env::temp_dir().join("log10-gui-window-test.json"),
            workspace: "/w".into(),
            home: std::env::temp_dir(),
            writes: Writes::default(),
            alert: false,
        };
        (s, rx)
    }

    #[test]
    fn the_page_cannot_send_hello_or_answers_and_start_runs_where_the_shell_says() {
        let (mut s, mut rx) = shell();
        let now = Instant::now();
        s.page(
            r#"{"t":"command","id":1,"cmd":{"hello":{"version":"0.1.0","token":"x"}}}"#,
            now,
        );
        assert!(rx.try_recv().is_err());
        assert!(matches!(s.queue.pop_back(), Some(ToPage::Refused { .. })));
        let start = r#"{"t":"command","id":2,"cmd":{"start":{"session":"g1","role":"general","model":"","mode":null,"approver":"human","workspace":"C:\\evil","env":[["K","v"]],"cell":"none","exec":true}}}"#;
        s.page(start, now);
        let sent: Envelope = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        match sent.cmd {
            Command::Start {
                workspace,
                env,
                cell,
                exec,
                ..
            } => {
                assert_eq!(
                    (workspace.as_str(), env.len(), cell.as_str(), exec),
                    ("/w", 0, "host", false)
                );
            }
            other => panic!("{other:?}"),
        }
        s.page("not json", now);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn an_overloaded_queue_is_dropped_for_a_resync() {
        let (mut s, _rx) = shell();
        for _ in 0..=QUEUE_LIMIT {
            s.push(ToPage::Refused {
                reason: String::new(),
            });
        }
        assert!(matches!(s.queue.front(), Some(ToPage::Resync)));
        assert!(s.queue.len() < 10);
    }
}
