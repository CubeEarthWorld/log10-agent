//! The Host's connections port ([`log10_host::providers::Providers`]): keys go into the secrets
//! store and model lists are asked here, so a front (the GUI shell) never reads a key.

use futures_util::future::LocalBoxFuture;
use log10_genai::GenaiEmbed;
use log10_genai::local::{LocalEngine, Slot};
use log10_genai::providers::{builtin, connection};
use log10_host::config::{Connection, SECRET};
use log10_host::model::{Format, HttpModel, Item, Model, Provider, Resolve, Settings};
use log10_host::secrets::{HomeId, SecretName, Secrets};
use log10_host::tool::FsHome;
use log10_kernel::project::Request;
use log10_proto::ModelEntry;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub struct Port {
    pub home: PathBuf,
    pub secrets: Rc<dyn Secrets>,
}

impl Port {
    /// The person's connection `id` (`providers.toml`), else the built-in one of that name.
    fn row(&self, id: &str) -> Option<Connection> {
        log10_host::config::load_table(&self.home)
            .unwrap_or_default()
            .remove(id)
            .or_else(|| builtin(id).map(connection))
    }

    async fn key(&self, id: &str, row: &Connection) -> Option<String> {
        if row.key == SECRET
            && let Ok(hid) = HomeId::load(&self.home)
            && let Ok(name) = SecretName::provider(&hid, id, &row.base_url)
            && let Ok(Some(v)) = self.secrets.get(&name).await
            && !v.trim().is_empty()
        {
            return Some(v.trim().to_owned());
        }
        row.env()
            .and_then(|var| std::env::var(var).ok())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    }
}

impl Port {
    /// Long-term memory's embedding model (extensions §5.2, §6.2): the unit's `embed-model`
    /// setting, `<connection>/<model>`, and nothing when it is unset. `<model>` needs its
    /// `[embed."<model>"]` row in models.toml. `local/<slot>` is an `embed` slot of the local
    /// engine (§6.4), started on first use; any other connection is the person's in
    /// providers.toml (else the built-in of that name), its key read now and held only in memory.
    /// shortcut: read when log10 starts; a changed `embed-model` needs a restart.
    pub async fn embed(&self) -> Result<GenaiEmbed, String> {
        let restricted = log10_host::settings::load_home(&self.home)?
            .restricted
            .into_iter()
            .map(|r| r.label)
            .collect();
        let none = GenaiEmbed::new(restricted).map_err(|e| e.to_string())?;
        let want = log10_host::ext::state(&FsHome(self.home.clone()))
            .get(log10_ext::long_term_memory::ID)
            .and_then(|r| r.settings.get("embed-model")?.as_str().map(str::to_owned));
        let Some(want) = want else {
            return Ok(none);
        };
        let (conn, model) = want
            .split_once('/')
            .ok_or_else(|| format!("embed-model `{want}` is not <connection>/<model>"))?;
        let table = log10_host::model::Table::load(&self.home)?;
        if conn == "local" {
            return self.local(none, &table, model).await;
        }
        let row = self
            .row(conn)
            .filter(|r| r.enabled)
            .ok_or_else(|| format!("embed-model: no connection `{conn}` in providers.toml"))?;
        if !row.adapter.starts_with("openai") {
            return Err(format!(
                "embed-model: `{conn}` ({}) serves no embeddings",
                row.adapter
            ));
        }
        let c = log10_genai::Connection {
            name: conn.to_owned(),
            adapter: log10_genai::AdapterKind::OpenAI,
            key: self.key(conn, &row).await.unwrap_or_default(),
            base_url: row.base_url,
        };
        none.with_model(&table, &c, model, None)
            .map_err(|e| e.to_string())
    }

    async fn local(
        &self,
        none: GenaiEmbed,
        table: &log10_host::model::Table,
        name: &str,
    ) -> Result<GenaiEmbed, String> {
        let slot = log10_genai::local::slots(&self.home)
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|s| s.embed && s.name == name)
            .ok_or_else(|| format!("embed-model: no embed slot `{name}` in models/slots.toml"))?;
        let weights = slot.sha256.clone();
        let engine = start_engine(&self.home, "local-embed", &[slot])
            .await
            .map_err(|e| e.to_string())?;
        let c = log10_genai::Connection {
            name: "local".into(),
            adapter: log10_genai::AdapterKind::OpenAI,
            base_url: engine.base_url.clone(),
            key: engine.token.clone(),
        };
        Ok(none
            .with_model(table, &c, name, Some(&weights))
            .map_err(|e| e.to_string())?
            .with_engine(engine))
    }
}

/// The local engine stops after this long without a request (extensions §6.4).
#[cfg(windows)]
const LOCAL_IDLE: std::time::Duration = std::time::Duration::from_secs(300);

/// Starts `log10-local.exe` (next to this binary) for `slots` in a read-only cell named `session`.
#[cfg(windows)]
async fn start_engine(
    home: &Path,
    session: &str,
    slots: &[Slot],
) -> Result<LocalEngine, log10_host::Error> {
    let exe = std::env::current_exe()?.with_file_name("log10-local.exe");
    LocalEngine::start(home, &exe, session, slots, LOCAL_IDLE).await
}

#[cfg(not(windows))]
async fn start_engine(_: &Path, _: &str, _: &[Slot]) -> Result<LocalEngine, log10_host::Error> {
    Err(log10_host::Error::Cell(
        "the local engine runs on Windows only".into(),
    ))
}

/// The chat slots of the local engine (models/slots.toml): the `local` connection's models.
fn chat_slots(home: &Path) -> Result<Vec<Slot>, log10_host::Error> {
    Ok(log10_genai::local::slots(home)?
        .into_iter()
        .filter(|s| !s.embed)
        .collect())
}

/// The chat slot a request names: model `local/<slot>`, or `<slot>` on the `local` connection.
fn local_slot(s: &Settings) -> Option<&str> {
    s.model
        .strip_prefix("local/")
        .or_else(|| (s.provider.as_deref() == Some("local")).then_some(s.model.as_str()))
}

/// The engine serving the chat slots, and the slots it was started with.
struct Running {
    slots: Vec<Slot>,
    base_url: String,
    token: String,
    /// Keeps the cell and the relay; `None` only in tests (a fake engine at `base_url`).
    _engine: Option<LocalEngine>,
}

/// Local chat (extensions §6.4): a request for a chat slot goes to the local engine, started on
/// first use with every chat slot (again when slots.toml changes); any other goes to `inner`.
pub struct LocalChat<M> {
    inner: M,
    home: PathBuf,
    engine: RefCell<Option<Running>>,
}

impl<M> LocalChat<M> {
    pub fn new(home: &Path, inner: M) -> Self {
        Self {
            inner,
            home: home.to_owned(),
            engine: RefCell::new(None),
        }
    }
}

impl<M: Model> Model for LocalChat<M> {
    async fn send(
        &self,
        req: &Request,
        settings: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<tokio::sync::mpsc::Receiver<Item>, log10_host::Error> {
        let Some(slot) = local_slot(settings) else {
            return self.inner.send(req, settings, resolve).await;
        };
        let slots = chat_slots(&self.home)?;
        if !slots.iter().any(|s| s.name == slot) {
            return Err(log10_host::Error::Config(format!(
                "no chat slot `{slot}` in models/slots.toml"
            )));
        }
        if self
            .engine
            .borrow()
            .as_ref()
            .is_none_or(|r| r.slots != slots)
        {
            let e = start_engine(&self.home, "local-chat", &slots).await?;
            *self.engine.borrow_mut() = Some(Running {
                slots,
                base_url: e.base_url.clone(),
                token: e.token.clone(),
                _engine: Some(e),
            });
        }
        let table =
            log10_host::model::Table::load(&self.home).map_err(log10_host::Error::Config)?;
        let provider = {
            let g = self.engine.borrow();
            let r = g
                .as_ref()
                .ok_or_else(|| log10_host::Error::Cell("local engine: not started".into()))?;
            Provider::new(Format::Chat, &r.base_url, &r.token, slot).with_table(table)
        };
        let s = Settings {
            model: slot.to_owned(),
            provider: None,
            ..settings.clone()
        };
        HttpModel::new(provider)?.send(req, &s, resolve).await
    }

    fn search_schemas(&self) -> bool {
        self.inner.search_schemas()
    }

    fn providers(&self) -> Vec<String> {
        self.inner.providers()
    }
}

impl log10_host::providers::Providers for Port {
    fn set_key<'a>(
        &'a self,
        provider: &'a str,
        value: &'a str,
    ) -> LocalBoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let url = self.row(provider).map(|c| c.base_url).unwrap_or_default();
            let hid = HomeId::load(&self.home)?;
            let name = SecretName::provider(&hid, provider, &url)
                .map_err(|_| "接続先 URL がないので、鍵を結び付ける先がありません".to_owned())?;
            let value = value.trim();
            let r = if value.is_empty() {
                self.secrets.delete(&name).await
            } else {
                self.secrets.set(&name, value).await
            };
            r.map_err(|e| format!("API キーを保存できません（{}）: {e}", self.secrets.store()))
        })
    }

    fn models<'a>(
        &'a self,
        provider: &'a str,
    ) -> LocalBoxFuture<'a, Result<Vec<ModelEntry>, String>> {
        Box::pin(async move {
            if provider == "local" {
                let slots = chat_slots(&self.home).map_err(|e| e.to_string())?;
                return Ok(slots
                    .into_iter()
                    .map(|s| ModelEntry {
                        id: s.name,
                        label: None,
                        context_window: None,
                        max_output: None,
                        vision: false,
                        reasoning: false,
                    })
                    .collect());
            }
            let row = self
                .row(provider)
                .ok_or_else(|| "プロバイダが見つかりません".to_owned())?;
            let key = self.key(provider, &row).await;
            let list = log10_host::listing::models(&row, key.as_deref()).await?;
            Ok(list
                .into_iter()
                .map(|m| ModelEntry {
                    id: m.id,
                    label: m.label,
                    context_window: m.context_window,
                    max_output: m.max_output,
                    vision: m.vision,
                    reasoning: m.reasoning,
                })
                .collect())
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use log10_host::embed::Embed;

    /// `embed-model` names a connection and a models.toml `[embed.*]` row; unset, nothing.
    #[test]
    fn embed_model_names_a_connection_and_an_embed_row() {
        let home = std::env::temp_dir().join(format!("log10-embed-{}", std::process::id()));
        std::fs::remove_dir_all(&home).ok();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("providers.toml"),
            "[c]\nadapter = \"openai\"\nbase_url = \"http://127.0.0.1:9/v1\"\nkey = \"none\"\n\n\
             [a]\nadapter = \"anthropic\"\nbase_url = \"http://127.0.0.1:9\"\nkey = \"none\"\n",
        )
        .unwrap();
        let port = Port {
            home: home.clone(),
            secrets: Rc::new(crate::ext_cmd::tests::Mem::default()),
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let set = |v: &str| {
            let s = serde_json::json!({ log10_ext::long_term_memory::ID:
                { "settings": { "embed-model": v } } });
            std::fs::write(home.join("extensions.json"), s.to_string()).unwrap();
        };
        assert!(rt.block_on(port.embed()).unwrap().models().is_empty());
        set("c/text-embedding-3-small");
        let m = rt.block_on(port.embed()).unwrap().models();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].id, "c/text-embedding-3-small");
        assert_eq!(m[0].dimension, 1536);
        for bad in [
            "c/no-such-row",
            "nope/text-embedding-3-small",
            "a/text-embedding-3-small",
            "c",
        ] {
            set(bad);
            assert!(rt.block_on(port.embed()).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(&home).ok();
    }

    /// Stands for the person's connections: says it was asked.
    struct Inner;

    impl Model for Inner {
        async fn send(
            &self,
            _: &Request,
            _: &Settings,
            _: Resolve<'_>,
        ) -> Result<tokio::sync::mpsc::Receiver<Item>, log10_host::Error> {
            Err(log10_host::Error::Refused("inner".into()))
        }
    }

    /// A fake engine on loopback: takes one request, answers one chat stream, hands back the
    /// request.
    async fn fake_engine() -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let seen = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = s.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).to_lowercase();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if n == 0 || buf.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{sse}"
            );
            s.write_all(reply.as_bytes()).await.unwrap();
            s.shutdown().await.ok();
            String::from_utf8_lossy(&buf).into_owned()
        });
        (url, seen)
    }

    /// The `local` connection lists the chat slots only; a session on `local/<slot>` chats with
    /// the engine (a fake one here: no cell, no weights); any other model goes to the person's
    /// connections.
    #[tokio::test(flavor = "current_thread")]
    async fn local_chat_slots_are_listed_and_chat_through_the_engine() {
        use log10_host::model::Event;
        use log10_host::providers::Providers;
        let home = std::env::temp_dir().join(format!("log10-local-chat-{}", std::process::id()));
        std::fs::remove_dir_all(&home).ok();
        std::fs::create_dir_all(home.join("models")).unwrap();
        std::fs::write(
            home.join("models/slots.toml"),
            "[[slot]]\nname = \"tiny\"\nkind = \"chat\"\nfile = \"t.gguf\"\nsha256 = \"00\"\n\n\
             [[slot]]\nname = \"emb\"\nkind = \"embed\"\nfile = \"e.gguf\"\nsha256 = \"00\"\n",
        )
        .unwrap();
        let port = Port {
            home: home.clone(),
            secrets: Rc::new(crate::ext_cmd::tests::Mem::default()),
        };
        let listed = port.models("local").await.unwrap();
        assert_eq!(
            listed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["tiny"]
        );

        let (url, seen) = fake_engine().await;
        let m = LocalChat::new(&home, Inner);
        *m.engine.borrow_mut() = Some(Running {
            slots: chat_slots(&home).unwrap(),
            base_url: url,
            token: "tok".into(),
            _engine: None,
        });
        let req = Request {
            system: String::new(),
            tools: vec![],
            messages: vec![],
        };
        let settings = |model: &str, provider: Option<&str>| Settings {
            model: model.into(),
            effort: None,
            max_output: None,
            provider: provider.map(str::to_owned),
            session: None,
        };
        let mut rx = m
            .send(&req, &settings("local/tiny", None), &|_| None)
            .await
            .unwrap();
        let mut text = String::new();
        while let Some(item) = rx.recv().await {
            if let Event::Text(t) = item.unwrap() {
                text.push_str(&t);
            }
        }
        assert_eq!(text, "hi");
        let raw = seen.await.unwrap().to_lowercase();
        assert!(raw.starts_with("post /v1/chat/completions "), "{raw}");
        assert!(raw.contains("authorization: bearer tok"));
        assert!(raw.contains("\"model\":\"tiny\""));

        // `<slot>` on the `local` connection is the same slot; an embed slot is no chat model.
        assert_eq!(local_slot(&settings("tiny", Some("local"))), Some("tiny"));
        assert_eq!(local_slot(&settings("tiny", Some("openai"))), None);
        for bad in ["local/emb", "local/nope"] {
            let e = m.send(&req, &settings(bad, None), &|_| None).await;
            assert!(matches!(e, Err(log10_host::Error::Config(_))), "{bad}");
        }
        let e = m.send(&req, &settings("gpt-x", None), &|_| None).await;
        assert!(matches!(e, Err(log10_host::Error::Refused(r)) if r == "inner"));
        std::fs::remove_dir_all(&home).ok();
    }
}
