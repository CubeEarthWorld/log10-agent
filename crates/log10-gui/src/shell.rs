//! Shared GUI shell state and Host bridge used by both the desktop webview and the browser
//! WebSocket server.
use crate::files::{self, GUI_FILE, Writes};
use crate::gate::Gate;
use crate::link::Out;
use crate::report;
use crate::state::{self, GuiState};
use log10_proto::{Choice, Command};
use log10_ui::msg::{FileRef, FromPage, Link, MESSAGE_LIMIT, STATE_LIMIT, ToPage};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;

/// Batches sent to the page and not yet acknowledged.
const IN_FLIGHT: usize = 4;
/// Messages waiting for the page; past this the queue is dropped and the page resyncs.
const QUEUE_LIMIT: usize = 4096;
const BATCH: usize = 256;
/// Ids of the commands the shell sends itself (gated answers), apart from the page's.
const SHELL_IDS: u64 = 1 << 62;

const NO_DIALOG: &str = "この操作はデスクトップのアプリか CLI で行ってください";

pub(crate) struct Shell {
    pub(crate) queue: VecDeque<ToPage>,
    pub(crate) in_flight: usize,
    /// The page announced itself; before that, nothing is sent.
    pub(crate) ready: bool,
    pub(crate) link: Link,
    pub(crate) gate: Gate,
    pub(crate) nonces: u64,
    pub(crate) answers: u64,
    pub(crate) host: UnboundedSender<String>,
    /// Connections whose model list was asked without the person asking: an error is not shown.
    pub(crate) quiet: std::collections::BTreeSet<String>,
    pub(crate) async_tx: Option<Arc<dyn Fn(ToPage) + Send + Sync>>,
    pub(crate) gui: GuiState,
    pub(crate) state_path: PathBuf,
    /// Where sessions start when the page names no existing folder.
    pub(crate) workspace: String,
    pub(crate) home: PathBuf,
    pub(crate) writes: Writes,
    /// A new card arrived: ask for the person's attention if the window is in the background.
    pub(crate) alert: bool,
    /// What this shell may run of an artifact, and its open frames.
    pub(crate) artifacts: crate::artifacts::Artifacts,
}

impl Shell {
    pub(crate) fn to_host(&self, id: u64, cmd: Command) {
        if let Ok(s) = serde_json::to_string(&log10_proto::Envelope { id, cmd }) {
            // A closed link thread only happens at exit.
            self.host.send(s).ok();
        }
    }

    /// Asks the Host for model lists (and hands it a key): the shell never reads one.
    pub(crate) fn fetch(&mut self, req: crate::models::FetchReq) {
        let (cmds, quiet) = crate::models::commands(&self.home, req);
        for c in cmds {
            if let Command::Models { provider } = &c {
                if quiet.contains(provider) {
                    self.quiet.insert(provider.clone());
                } else {
                    self.quiet.remove(provider);
                }
            }
            self.to_host(0, c);
        }
    }

    /// The folders the page may see (extensions.md §6.7): the default workspace, the stored
    /// sessions' workspaces, and what the person picked in the OS dialog.
    pub(crate) fn roots(&self) -> Vec<String> {
        std::iter::once(&self.workspace)
            .chain(&self.gui.seen)
            .chain(&self.gui.roots)
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .map(|p| p.to_string_lossy().trim_start_matches(r"\\?\").to_owned())
            .collect()
    }

    /// `path` if it is a folder inside the roots.
    fn inside(&self, path: &str) -> Option<String> {
        files::within(path, &self.roots())
    }

    fn sessions(&mut self) -> Vec<log10_ui::msg::SessionMeta> {
        let list = files::sessions(&self.home);
        self.gui.seen = list
            .iter()
            .map(|s| s.workspace.clone())
            .filter(|w| !w.is_empty())
            .collect();
        list
    }

    /// Runs `work` once the person says yes to `question` in an OS dialog (extensions.md §3.2),
    /// off the page's thread; its answer, if any, goes to the page. Without a dialog (the
    /// browser-served shell) it is refused.
    fn confirmed(
        &mut self,
        question: String,
        work: impl FnOnce() -> Option<ToPage> + Send + 'static,
    ) {
        let (Some(ok), Some(tx)) = (self.writes.confirm.clone(), self.async_tx.clone()) else {
            self.push(ToPage::Refused {
                reason: NO_DIALOG.into(),
            });
            return;
        };
        std::thread::Builder::new()
            .name("log10-confirm".into())
            .spawn(move || {
                let m = if ok(&question) {
                    work()
                } else {
                    Some(ToPage::Refused {
                        reason: "取り消しました".into(),
                    })
                };
                if let Some(m) = m {
                    tx(m);
                }
            })
            .ok();
    }

    /// Off the page's thread (a child process, a dialog), its answer to the page.
    fn later(&self, work: impl FnOnce() -> ToPage + Send + 'static) {
        if let Some(tx) = self.async_tx.clone() {
            std::thread::Builder::new()
                .name("log10-work".into())
                .spawn(move || tx(work()))
                .ok();
        }
    }

    /// A settings file's new text. What can raise trust waits for the person's yes outside the
    /// page; keys go to the Host's secrets store, never to a file.
    fn propose(&mut self, file: FileRef, text: String) {
        let name = match &file {
            FileRef::Home(p) => p.clone(),
            FileRef::Place { workspace, path } => format!("{workspace}/{path}"),
        };
        let host = self.host.clone();
        let home = self.home.clone();
        let send = move |cmds: Vec<Command>| {
            for (i, cmd) in cmds.into_iter().enumerate() {
                if let Ok(s) = serde_json::to_string(&log10_proto::Envelope {
                    id: SHELL_IDS / 2 + i as u64,
                    cmd,
                }) {
                    host.send(s).ok();
                }
            }
        };
        if let FileRef::Home(p) = &file
            && let Some(id) = p.strip_prefix("keys/")
        {
            let id = id.to_owned();
            let key = crate::models::KeyText(text);
            let question = format!("接続「{id}」の API キーを保存しますか？");
            return self.confirmed(question, move || {
                send(crate::models::commands(&home, crate::models::FetchReq::SetKey { id, key }).0);
                Some(ToPage::Written { file })
            });
        }
        let path = match files::resolve(&file, &self.home, true) {
            Ok(p) => p,
            Err(reason) => return self.push(ToPage::Refused { reason }),
        };
        if let FileRef::Place { workspace, .. } = &file
            && self.inside(workspace).is_none()
        {
            return self.push(ToPage::Refused {
                reason: "このフォルダは扱えません".into(),
            });
        }
        // Checked now, so a refusal does not wait for the dialog.
        let checked = match &file {
            FileRef::Home(p) if p == log10_host::config::PROVIDERS => {
                log10_host::config::parse_table(&text).map(drop)
            }
            _ if path.extension().is_some_and(|e| e == "json") => {
                serde_json::from_str::<serde_json::Value>(&text)
                    .map(drop)
                    .map_err(|_| "JSON として読めません".to_owned())
            }
            _ => Ok(()),
        };
        if let Err(reason) = checked {
            return self.push(ToPage::Refused { reason });
        }
        let trusted = files::trusted(&file);
        let preview: String = text.chars().take(1500).collect();
        let write = move || -> Option<ToPage> {
            let done = match &file {
                FileRef::Home(p) if p == log10_host::config::PROVIDERS => {
                    log10_host::config::parse_table(&text)
                        .and_then(|t| log10_host::config::save_table(&home, &t))
                }
                FileRef::Home(p) if p == "config.json" => {
                    crate::db::set_setting(&home, "config", &text)
                }
                _ => files::write(&path, &text),
            };
            let connections = matches!(&file, FileRef::Home(p)
                if p == log10_host::config::PROVIDERS || p == "config.json");
            Some(match done {
                Ok(()) => {
                    if connections {
                        send(crate::models::commands(&home, crate::models::FetchReq::All).0);
                    }
                    ToPage::Written { file }
                }
                Err(reason) => ToPage::Refused { reason },
            })
        };
        if trusted {
            self.confirmed(format!("{name} を書き換えますか？\n\n{preview}"), write);
        } else if let Some(m) = write() {
            self.push(m);
        }
    }

    pub(crate) fn push(&mut self, m: ToPage) {
        // A folder the person picked in the OS dialog: the page may see inside it from now on.
        if let ToPage::PickedFolder { path: Some(p) } = &m
            && !self.gui.roots.contains(p)
        {
            self.gui.roots.push(p.clone());
            self.save();
        }
        if let ToPage::Event {
            ev: log10_proto::Event::Partial { session, text },
        } = &m
            && let Some(ToPage::Event {
                ev:
                    log10_proto::Event::Partial {
                        session: prev,
                        text: prev_text,
                    },
            }) = self.queue.back_mut()
            && prev == session
        {
            prev_text.push_str(text);
            return;
        }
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

    pub(crate) fn save(&self) {
        if let Err(e) = state::save(&self.state_path, &self.gui) {
            report(&format!("gui-state: {e}"));
        }
    }

    pub(crate) fn page(&mut self, json: &str, _now: Instant) {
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
                self.push(ToPage::Builtins {
                    list: log10_genai::providers::BUILTINS
                        .iter()
                        .map(|b| log10_ui::msg::BuiltinProvider {
                            name: b.name.into(),
                            label: b.label.into(),
                            adapter: b.adapter.into(),
                            base_url: b.base_url.into(),
                            env: b.env.into(),
                        })
                        .collect(),
                });
                let list = self.sessions();
                self.push(ToPage::Sessions { list });
                if let Ok(cache) = crate::db::list_model_cache(&self.home) {
                    for (provider, models) in cache {
                        self.push(ToPage::ProviderModels {
                            provider,
                            models: models.into_iter().map(crate::models::to_ui_model).collect(),
                            error: None,
                        });
                    }
                }
                self.fetch(crate::models::FetchReq::All);
            }
            FromPage::Command { id, cmd } => match cmd {
                // A key reaches the Host only after the person's yes (`Propose` of `keys/…`).
                Command::Hello { .. } | Command::Answer { .. } | Command::SetSecret { .. } => {
                    self.push(ToPage::Refused {
                        reason: "この操作は画面から送れません".into(),
                    });
                }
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
                        workspace: self
                            .inside(&workspace)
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
            } => match (
                self.gate
                    .approves(&nonce)
                    .filter(|_| choice == Choice::Allow),
                self.gate.answer(&nonce, choice, scope),
            ) {
                // An approval for good (an MCP server): the person says yes outside the page.
                (Some(what), Ok(cmd)) => {
                    self.answers += 1;
                    let id = SHELL_IDS + self.answers;
                    // A "no" in the dialog denies the card, so it does not wait on a used nonce.
                    let deny = match &cmd {
                        Command::Answer {
                            request, instance, ..
                        } => Command::Answer {
                            request: request.clone(),
                            instance: instance.clone(),
                            choice: Choice::Deny,
                            scope: log10_proto::Scope::Once,
                        },
                        other => other.clone(),
                    };
                    let host = self.host.clone();
                    let Some(ok) = self.writes.confirm.clone() else {
                        self.to_host(id, deny);
                        return self.push(ToPage::Refused {
                            reason: NO_DIALOG.into(),
                        });
                    };
                    std::thread::Builder::new()
                        .name("log10-confirm".into())
                        .spawn(move || {
                            let cmd = if ok(&format!("承認しますか？\n\n{what}")) {
                                cmd
                            } else {
                                deny
                            };
                            if let Ok(s) = serde_json::to_string(&log10_proto::Envelope { id, cmd })
                            {
                                host.send(s).ok();
                            }
                        })
                        .ok();
                }
                (None, Ok(cmd)) => {
                    self.answers += 1;
                    self.to_host(SHELL_IDS + self.answers, cmd);
                }
                (_, Err(reason)) => self.push(ToPage::Refused { reason }),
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
                    FileRef::Place { workspace, .. } if self.inside(workspace).is_none() => {
                        (None, Some("このフォルダは扱えません".to_owned()))
                    }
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
                    // The old tables move into the file first (once).
                    FileRef::Home(p) if p == log10_host::config::PROVIDERS => {
                        match log10_host::config::convert_legacy(&self.home).and_then(|_| {
                            files::resolve(&file, &self.home, false).and_then(|p| files::read(&p))
                        }) {
                            Ok(t) => (t, None),
                            Err(e) => (None, Some(e)),
                        }
                    }
                    FileRef::Place { .. } => match files::resolve(&file, &self.home, false)
                        .and_then(|p| files::read_view(&p))
                    {
                        Ok(t) => (t, None),
                        Err(e) => (None, Some(e)),
                    },
                    _ => match files::resolve(&file, &self.home, false)
                        .and_then(|p| files::read(&p))
                    {
                        Ok(t) => (t, None),
                        Err(e) => (None, Some(e)),
                    },
                };
                self.push(ToPage::File { file, text, error });
            }
            FromPage::Propose { file, text } => self.propose(file, text),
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
                let list = self.sessions();
                self.push(ToPage::Sessions { list });
            }
            FromPage::FetchModels { provider } => {
                let req = match provider {
                    Some(p) => crate::models::FetchReq::One(p),
                    None => crate::models::FetchReq::All,
                };
                self.fetch(req);
            }
            // Without a dialog of its own (the browser-served shell) no OS picker opens: it
            // would open on the computer serving the page, before whoever sits there.
            FromPage::PickFolder { .. } if self.writes.confirm.is_none() => {
                self.push(ToPage::PickedFolder { path: None });
            }
            FromPage::PickFolder { initial } => self.later(move || ToPage::PickedFolder {
                path: crate::ext::pick_folder(initial.as_deref()),
            }),
            FromPage::ListDirs { path } => {
                let (path, parent, dirs) = files::list_dirs(&path, &self.roots());
                self.push(ToPage::Dirs { path, parent, dirs });
            }
            FromPage::OpenArtifact { workspace, path } => match self.inside(&workspace) {
                Some(ws) => {
                    let m = self.artifacts.open(&ws, &path, self.async_tx.clone());
                    self.push(m);
                }
                None => self.push(ToPage::Refused {
                    reason: "このフォルダは扱えません".into(),
                }),
            },
            // Approving, installing (a picked folder or zip too) and updating are always a
            // person's: without a dialog, refused before anything runs or any picker opens.
            FromPage::Ext {
                op:
                    log10_ui::msg::ExtOp::Approve { .. }
                    | log10_ui::msg::ExtOp::Add { .. }
                    | log10_ui::msg::ExtOp::AddFolder
                    | log10_ui::msg::ExtOp::AddZip
                    | log10_ui::msg::ExtOp::Update { .. },
            } if self.writes.confirm.is_none() => self.push(ToPage::Refused {
                reason: NO_DIALOG.into(),
            }),
            FromPage::Ext { op } => {
                let home = self.home.clone();
                let confirm = self.writes.confirm.clone();
                // Off the page's thread: the list is a child process, the question a dialog.
                self.later(move || match crate::ext::question(&home, &op) {
                    Ok(None) => crate::ext::run(&home, &op, false),
                    Ok(Some(q)) => match confirm {
                        Some(ok) if ok(&q) => crate::ext::run(&home, &op, true),
                        Some(_) => ToPage::Refused {
                            reason: "取り消しました".into(),
                        },
                        None => ToPage::Refused {
                            reason: NO_DIALOG.into(),
                        },
                    },
                    Err(reason) => ToPage::Refused { reason },
                });
            }
        }
    }

    pub(crate) fn host_event(&mut self, out: Out, now: Instant) {
        match out {
            Out::Link(link) => {
                if link != Link::Up {
                    self.gate.clear();
                }
                self.link = link.clone();
                self.push(ToPage::Link { link });
            }
            // The Host's answer to a library this shell asked for: for the thread that waits.
            Out::Event(ev)
                if matches!(&*ev, log10_proto::Event::Reply { id, result }
                    if self.artifacts.answer(*id, result)) => {}
            Out::Event(ev) if matches!(*ev, log10_proto::Event::Models { .. }) => {
                if let log10_proto::Event::Models {
                    provider,
                    models,
                    error,
                } = *ev
                {
                    let quiet = self.quiet.remove(&provider);
                    if let Some(m) =
                        crate::models::answer(&self.home, provider, models, error, quiet)
                    {
                        self.push(m);
                    }
                }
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

    pub(crate) fn flush_with(&mut self, mut send: impl FnMut(&str) -> bool) {
        while self.ready && self.in_flight < IN_FLIGHT && !self.queue.is_empty() {
            let batch: Vec<ToPage> = self.queue.drain(..self.queue.len().min(BATCH)).collect();
            let Ok(json) = serde_json::to_string(&batch) else {
                continue;
            };
            if send(&json) {
                self.in_flight += 1;
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::Envelope;

    fn shell() -> (Shell, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let s = Shell {
            queue: VecDeque::new(),
            in_flight: 0,
            ready: false,
            link: Link::Up,
            gate: Gate::default(),
            nonces: 0,
            answers: 0,
            host: tx,
            quiet: Default::default(),
            async_tx: None,
            gui: GuiState::default(),
            state_path: std::env::temp_dir().join("log10-gui-window-test.json"),
            workspace: "/w".into(),
            home: std::env::temp_dir(),
            writes: Writes::default(),
            alert: false,
            artifacts: crate::artifacts::Artifacts::source_only(std::env::temp_dir()),
        };
        (s, rx)
    }

    type Page = std::sync::mpsc::Receiver<ToPage>;

    /// A shell on a home of its own whose dialog answers `yes` (`None`: the browser-served
    /// shell, no dialog), and what its threads send the page.
    fn on_home(
        name: &str,
        yes: Option<bool>,
    ) -> (
        Shell,
        tokio::sync::mpsc::UnboundedReceiver<String>,
        Page,
        PathBuf,
    ) {
        let (mut s, rx) = shell();
        let home = std::env::temp_dir().join(format!("log10-shell-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&home).ok();
        std::fs::create_dir_all(home.join("ws")).unwrap();
        let (tx, page) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        s.async_tx = Some(Arc::new(move |m| {
            if let Ok(t) = tx.lock() {
                t.send(m).ok();
            }
        }));
        s.writes = Writes {
            confirm: yes.map(|y| Arc::new(move |_: &str| y) as crate::ext::Confirm),
        };
        s.home = home.clone();
        s.workspace = home.join("ws").to_string_lossy().into_owned();
        s.state_path = home.join("gui-state.json");
        (s, rx, page, home)
    }

    fn wait(page: &Page) -> Option<ToPage> {
        page.recv_timeout(std::time::Duration::from_secs(10)).ok()
    }

    const RULES: &str = r#"{"t":"propose","file":{"home":"settings.json"},"text":"{\"rules\":[{\"tool\":\"*\",\"value\":\"allow\"}]}"}"#;

    #[test]
    fn page_messages_alone_cannot_add_rules_keys_or_approve() {
        let now = Instant::now();
        // The browser-served shell has no dialog: refused, nothing written or sent.
        let (mut s, mut rx, _page, home) = on_home("web", None);
        s.page(RULES, now);
        assert!(matches!(s.queue.pop_back(), Some(ToPage::Refused { .. })));
        assert!(!home.join("settings.json").exists());
        s.page(
            r#"{"t":"propose","file":{"home":"keys/openai"},"text":"sk-x"}"#,
            now,
        );
        s.page(
            r#"{"t":"command","id":3,"cmd":{"set_secret":{"provider":"openai","value":"sk-x"}}}"#,
            now,
        );
        assert!(rx.try_recv().is_err(), "no key reached the Host");
        s.page(
            r#"{"t":"ext","op":{"op":"approve","id":"a","hash":"b3:00"}}"#,
            now,
        );
        assert!(matches!(s.queue.pop_back(), Some(ToPage::Refused { .. })));
        // No OS picker opens on the serving computer: refused, or nothing picked.
        for op in ["add_folder", "add_zip"] {
            s.page(&format!(r#"{{"t":"ext","op":{{"op":"{op}"}}}}"#), now);
            assert!(
                matches!(s.queue.pop_back(), Some(ToPage::Refused { .. })),
                "{op}"
            );
        }
        s.page(r#"{"t":"pick_folder"}"#, now);
        assert!(matches!(
            s.queue.pop_back(),
            Some(ToPage::PickedFolder { path: None })
        ));
        std::fs::remove_dir_all(&home).ok();
        // The desktop: the person's "no" writes nothing, "yes" writes.
        let (mut s, _rx, page, home) = on_home("no", Some(false));
        s.page(RULES, now);
        assert!(matches!(wait(&page), Some(ToPage::Refused { .. })));
        assert!(!home.join("settings.json").exists());
        std::fs::remove_dir_all(&home).ok();
        let (mut s, _rx, page, home) = on_home("yes", Some(true));
        s.page(RULES, now);
        assert!(matches!(wait(&page), Some(ToPage::Written { .. })));
        assert!(home.join("settings.json").exists());
        // Instructions are the person's own text: written without a dialog.
        s.page(
            r#"{"t":"propose","file":{"home":"AGENTS.md"},"text":"be brief"}"#,
            now,
        );
        assert!(matches!(s.queue.pop_back(), Some(ToPage::Written { .. })));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn allowing_an_mcp_server_needs_the_dialog() {
        use log10_proto::{
            CardView, Class, Event, InstanceKey, InstanceView, Labels, RequestId, ScopeKey, Seq,
            SessionId, State, Target, Topic, Touch,
        };
        let now = Instant::now();
        let (mut s, mut rx, _page, home) = on_home("mcp", None);
        let target = Target("svc:mcp-approve/fs|/bin/fs|abcd".into());
        let card = CardView {
            request: RequestId("r".into()),
            root: SessionId("s".into()),
            scope: ScopeKey {
                tool: "mcp-approve".into(),
                target: target.clone(),
                class: Class::Commit,
            },
            labels: Labels::default(),
            instances: vec![InstanceView {
                key: InstanceKey("k".into()),
                touch: Touch {
                    target,
                    class: Class::Commit,
                },
                details: vec![],
                more: 0,
                count: 1,
                scopes: vec![log10_proto::Scope::Once],
                roles: vec![],
                human: true,
            }],
            kind: Default::default(),
        };
        s.host_event(
            Out::Event(Box::new(Event::Snapshot {
                topic: Topic::Attention,
                seq: Seq(1),
                state: State::Attention(vec![card]),
            })),
            now,
        );
        let nonce = s
            .queue
            .iter()
            .find_map(|m| match m {
                ToPage::Card { nonce, .. } => Some(nonce.clone()),
                _ => None,
            })
            .unwrap();
        s.page(
            &format!(r#"{{"t":"answer","nonce":"{nonce}","choice":"allow","scope":"once"}}"#),
            now,
        );
        let sent: Envelope = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert!(
            matches!(
                sent.cmd,
                Command::Answer {
                    choice: Choice::Deny,
                    ..
                }
            ),
            "the page's allow became a deny"
        );
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn the_page_reads_only_inside_workspaces_and_picked_folders() {
        let now = Instant::now();
        let (mut s, _rx, _page, home) = on_home("roots", None);
        std::fs::write(home.join("ws/a.txt"), "in").unwrap();
        std::fs::create_dir_all(home.join("out")).unwrap();
        std::fs::write(home.join("out/b.txt"), "out").unwrap();
        let read = |s: &mut Shell, ws: &std::path::Path, p: &str| {
            let m = FromPage::Read {
                file: FileRef::Place {
                    workspace: ws.to_string_lossy().into_owned(),
                    path: p.into(),
                },
            };
            s.page(&serde_json::to_string(&m).unwrap(), now);
            match s.queue.pop_back() {
                Some(ToPage::File { text, .. }) => text,
                _ => None,
            }
        };
        assert_eq!(
            read(&mut s, &home.join("ws"), "a.txt").as_deref(),
            Some("in")
        );
        assert_eq!(read(&mut s, &home.join("out"), "b.txt"), None);
        // A folder the person picked in the OS dialog opens from then on.
        s.push(ToPage::PickedFolder {
            path: Some(home.join("out").to_string_lossy().into_owned()),
        });
        assert_eq!(
            read(&mut s, &home.join("out"), "b.txt").as_deref(),
            Some("out")
        );
        // A picture opens as data for the viewer.
        std::fs::write(home.join("ws/p.png"), [0x89, b'P', b'N', b'G']).unwrap();
        assert!(
            read(&mut s, &home.join("ws"), "p.png")
                .is_some_and(|t| t.starts_with("data:image/png;base64,"))
        );
        std::fs::remove_dir_all(&home).ok();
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
