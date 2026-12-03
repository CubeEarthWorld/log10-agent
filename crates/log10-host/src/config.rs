//! Provider configuration. `home/config.json` holds the provider (never a key). The key is read
//! at send time, from the environment variable `api_key_env` names or from the secret store
//! (`Secrets`) under the key id and the connection's origin; it lives only for that call and is
//! never printed.

use crate::error::{Error, ModelError};
use crate::model::{
    Conn, Format, HttpModel, Item, Model, Provider, Resolve, Settings, Table, client_config,
};
use crate::secrets::{HomeId, SecretName, Secrets};
use log10_kernel::project::Request;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use tokio::sync::{Mutex, mpsc::Receiver};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProviderConfig {
    /// `anthropic`, `chat` or `responses`.
    pub format: String,
    pub base_url: String,
    pub model: String,
    pub api_key_env: String,
}

/// `home/config.json`. All fields optional: env vars override it, then defaults fill in.
/// `provider` is the `LOG10_PROVIDER` word (`anthropic`, `openai-chat`, `openai-responses`);
/// `key` is the id of a stored key (`SecretName::provider`); `api_key_env` names an environment
/// variable.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// Reads config from the DB (`home/log10.redb`), falling back to `home/config.json`.
pub fn load(home: &Path) -> Result<FileConfig, String> {
    if let Ok(Some(text)) = crate::db::get_setting(home, "config") {
        return serde_json::from_str(&text)
            .map_err(|e| format!("db config: invalid ({:?}, line {})", e.classify(), e.line()));
    }
    let path = home.join("config.json");
    match crate::tool::read_text(&path) {
        // serde's message can quote a value, so only its category and line are reported.
        Ok(b) => serde_json::from_str(&b).map_err(|e| {
            format!(
                "{}: invalid config ({:?}, line {})",
                path.display(),
                e.classify(),
                e.line()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(FileConfig::default()),
        Err(e) => Err(format!("{}: {}", path.display(), e.kind())),
    }
}

/// Writes config to the DB (`home/log10.redb`) and `home/config.json` atomically.
pub fn save(home: &Path, cfg: &FileConfig) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("cannot write config.json: {}", e.kind());
    let json = serde_json::to_string_pretty(cfg).map_err(|_| "cannot encode config.json")?;
    crate::db::set_setting(home, "config", &json)?;
    std::fs::create_dir_all(home).map_err(fail)?;
    let tmp = home.join("config.json.tmp");
    std::fs::write(&tmp, json.as_bytes()).map_err(fail)?;
    std::fs::rename(&tmp, home.join("config.json")).map_err(fail)
}

/// Every (key id, secret name) a connection reads its key under. The E5 migration moves
/// `home/keys/<id>` to each name of its id: each `providers.toml` connection with a stored key
/// (its id is its name), and `config.json`'s `key` with its URL. Unusable URLs are skipped.
pub fn key_refs(home: &Path) -> Result<Vec<(String, SecretName)>, String> {
    let mut out = Vec::new();
    let hid = HomeId::load(home)?;
    let mut add = |id: &str, url: &str| {
        if let Ok(n) = SecretName::provider(&hid, id, url) {
            out.push((id.to_owned(), n));
        }
    };
    for (name, c) in load_table(home)? {
        if c.key == SECRET {
            add(&name, &c.base_url);
        }
    }
    let file = load(home)?;
    if let Some(k) = &file.key {
        // The same choice as `log10`'s provider_in: env, then the file, then the kind's default.
        let kind_default = match file.provider.as_deref() {
            Some("anthropic") => "https://api.anthropic.com/v1",
            _ => "https://api.openai.com/v1",
        };
        let url = std::env::var("LOG10_BASE_URL")
            .ok()
            .filter(|v| !v.is_empty())
            .or(file.base_url.clone())
            .unwrap_or_else(|| kind_default.into());
        add(k, &url);
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// `home/providers.toml`, the one place connections live (extensions §5.3). A session (a spawned
/// task's `provider`) names one; a model never passes a URL or a key.
pub const PROVIDERS: &str = "providers.toml";

/// `key = "secret"`: stored under the connection's name and its `base_url`'s origin.
pub const SECRET: &str = "secret";
/// `key = "none"`: the server takes no key.
pub const NO_KEY: &str = "none";

/// One connection of `providers.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    /// genai's adapter: `openai` (chat completions), `openai_resp` (Responses) or `anthropic`.
    pub adapter: String,
    pub base_url: String,
    /// `secret`, `env:NAME` or `none`.
    #[serde(default = "no_key")]
    pub key: String,
    /// The models to offer; empty: ask the server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub enabled: bool,
}

fn no_key() -> String {
    NO_KEY.into()
}

fn yes() -> bool {
    true
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn is_yes(b: &bool) -> bool {
    *b
}

/// The wire format an adapter speaks.
pub fn format_of(adapter: &str) -> Option<&'static str> {
    match adapter {
        "openai" => Some("chat"),
        "openai_resp" => Some("responses"),
        "anthropic" => Some("anthropic"),
        _ => None,
    }
}

/// The adapter that speaks a wire format (the inverse of `format_of`).
pub fn adapter_of(format: &str) -> Option<&'static str> {
    match format {
        "chat" => Some("openai"),
        "responses" => Some("openai_resp"),
        "anthropic" => Some("anthropic"),
        _ => None,
    }
}

impl Connection {
    /// The variable `env:NAME` names.
    pub fn env(&self) -> Option<&str> {
        self.key.strip_prefix("env:")
    }

    fn config(&self) -> ProviderConfig {
        let format = format_of(&self.adapter).unwrap_or("chat");
        let base_url = if format == "anthropic"
            && self.base_url.trim_end_matches('/') == "https://api.anthropic.com"
        {
            "https://api.anthropic.com/v1".into()
        } else {
            self.base_url.clone()
        };
        ProviderConfig {
            format: format.into(),
            base_url,
            model: String::new(),
            api_key_env: self.env().unwrap_or_default().into(),
        }
    }
}

/// Reads the person's connection table. A name cannot hold `/`: `<unit>/<name>` is kept for an
/// installed unit's connections (extensions.md §5.3), so none can ever read the person's key.
/// Errors name connections, never values.
pub fn parse_table(text: &str) -> Result<BTreeMap<String, Connection>, String> {
    let rows: BTreeMap<String, Connection> =
        toml::from_str(text).map_err(|e| format!("invalid at {:?}", e.span()))?;
    let mut out = BTreeMap::new();
    for (name, c) in rows {
        if name.is_empty() || name.contains('/') {
            return Err("a connection name cannot be empty or hold `/`".into());
        }
        if format_of(&c.adapter).is_none() {
            return Err(format!("`{name}` has an unknown adapter"));
        }
        let env_ok = c.env().is_some_and(|v| !v.is_empty());
        if c.key != SECRET && c.key != NO_KEY && !env_ok {
            return Err(format!(
                "`{name}`: key must be `secret`, `none` or `env:NAME`"
            ));
        }
        out.insert(name, c);
    }
    Ok(out)
}

/// The person's connections; none when the file is absent. Moves the old tables in first.
pub fn load_table(home: &Path) -> Result<BTreeMap<String, Connection>, String> {
    convert_legacy(home)?;
    let path = home.join(PROVIDERS);
    match crate::tool::read_text(&path) {
        Ok(t) => parse_table(&t).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("{}: {}", path.display(), e.kind())),
    }
}

/// Writes the person's connections atomically, refusing a table `load_table` would refuse.
pub fn save_table(home: &Path, table: &BTreeMap<String, Connection>) -> Result<(), String> {
    let text = toml::to_string(table).map_err(|_| "cannot encode the connections")?;
    parse_table(&text)?;
    let fail = |e: std::io::Error| format!("cannot write {PROVIDERS}: {}", e.kind());
    std::fs::create_dir_all(home).map_err(fail)?;
    let tmp = home.join(format!(".{PROVIDERS}-{}.tmp", std::process::id()));
    std::fs::write(&tmp, text.as_bytes()).map_err(fail)?;
    std::fs::rename(&tmp, home.join(PROVIDERS)).map_err(fail)
}

/// The old `providers.toml` row (`format`, `api_key_env`, and `key` as a key id).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Legacy {
    format: String,
    base_url: String,
    #[serde(default)]
    api_key_env: String,
    #[serde(default)]
    key: String,
    #[serde(default = "yes")]
    enabled: bool,
}

/// Moves the old tables (the DB's `providers`, or a `providers.toml` in the old shape) into
/// `providers.toml` and drops the DB's. A key id becomes `key = "secret"` under the connection's
/// own name; returns (old id, connection, base_url) for each connection whose key was stored
/// under another id, so the caller can copy it (`log10_secrets::migrate`).
pub fn convert_legacy(home: &Path) -> Result<Vec<(String, String, String)>, String> {
    let db = crate::db::legacy_providers(home)?;
    let path = home.join(PROVIDERS);
    let text = match crate::tool::read_text(&path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {}", path.display(), e.kind())),
    };
    let old_file = text.as_deref().is_some_and(|t| {
        toml::from_str::<BTreeMap<String, toml::Table>>(t)
            .is_ok_and(|m| m.values().any(|r| r.contains_key("format")))
    });
    if db.is_empty() && !old_file {
        return Ok(Vec::new());
    }
    let mut table = BTreeMap::new();
    let mut rows = db.clone();
    if old_file && let Some(t) = &text {
        let old: BTreeMap<String, Legacy> = toml::from_str(t)
            .map_err(|e| format!("{}: invalid at {:?}", path.display(), e.span()))?;
        for (name, l) in old {
            rows.entry(name).or_insert(crate::db::ProviderRow {
                format: l.format,
                base_url: l.base_url,
                api_key_env: l.api_key_env,
                key: l.key,
                enabled: l.enabled,
            });
        }
    } else if let Some(t) = &text {
        // A table in the new shape stays; the DB adds what it lacks.
        table = parse_table(t).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let paired = load(home)?.key;
    let mut renames = Vec::new();
    for (name, r) in rows {
        let name = name.replace('/', "-");
        let Some(adapter) = adapter_of(&r.format) else {
            continue;
        };
        if name.is_empty() || table.contains_key(&name) {
            continue;
        }
        // The old order: the row's key id, a key file of its own name, its variable, then the
        // key id `config.json` pairs with a keyless connection.
        let id = if !r.key.is_empty() {
            Some(r.key)
        } else if home.join("keys").join(&name).is_file() {
            Some(name.clone())
        } else if !r.api_key_env.is_empty() {
            None
        } else {
            paired.clone()
        };
        let key = match id {
            Some(id) => {
                if id != name {
                    // A shared key file is copied, so the E5 migration moves it for this name too.
                    let (from, to) = (home.join("keys").join(&id), home.join("keys").join(&name));
                    if from.is_file() && !to.exists() {
                        std::fs::copy(&from, &to)
                            .map_err(|e| format!("cannot copy key file: {}", e.kind()))?;
                    }
                    renames.push((id, name.clone(), r.base_url.clone()));
                }
                SECRET.to_owned()
            }
            None if !r.api_key_env.is_empty() => format!("env:{}", r.api_key_env),
            None => NO_KEY.to_owned(),
        };
        table.insert(
            name,
            Connection {
                adapter: adapter.into(),
                base_url: r.base_url,
                key,
                models: Vec::new(),
                enabled: r.enabled,
            },
        );
    }
    save_table(home, &table)?;
    if !db.is_empty() {
        crate::db::drop_legacy_providers(home)?;
    }
    Ok(renames)
}

fn load_provider_entries(
    home: &Path,
) -> Result<BTreeMap<String, (ProviderConfig, Source)>, String> {
    // Read once; a home whose id cannot be made refuses its stored keys at send, not the table.
    let hid = HomeId::load(home);
    Ok(load_table(home)?
        .into_iter()
        .filter(|(_, c)| c.enabled)
        .map(|(name, c)| {
            let cfg = c.config();
            let source = if c.key == SECRET {
                Source::stored(&hid, &name, &cfg.base_url)
            } else {
                Source::Env
            };
            (name, (cfg, source))
        })
        .collect())
}

/// The enabled connections; none when the file is absent. Errors never quote the file.
pub fn load_providers(home: &Path) -> Result<BTreeMap<String, ProviderConfig>, String> {
    Ok(load_provider_entries(home)?
        .into_iter()
        .map(|(n, (c, _))| (n, c))
        .collect())
}

/// A connection kept for the next send.
type Shared = Arc<Mutex<Option<Conn>>>;

/// Where `send` finds the key.
#[derive(Clone)]
enum Source {
    Env,
    Secret(SecretName),
    /// A stored key whose connection URL has no origin to bind it to: refused at send.
    Unbound(String),
}

impl Source {
    fn stored(home: &Result<HomeId, String>, id: &str, base_url: &str) -> Self {
        home.clone()
            .and_then(|h| SecretName::provider(&h, id, base_url))
            .map_or_else(Self::Unbound, Self::Secret)
    }
}

type NamedMap = BTreeMap<String, (ProviderConfig, Source, Shared)>;

/// `Model` that builds its `HttpModel` per send, so the key lives only for that call. The TLS
/// config (the root store and cipher tables) and the connection are built once and shared by
/// every send.
pub struct ConfiguredModel {
    cfg: ProviderConfig,
    source: Source,
    home: Option<PathBuf>,
    table: Table,
    tls: OnceLock<Arc<rustls::ClientConfig>>,
    conn: Arc<Mutex<Option<Conn>>>,
    /// The person's named connections, each with its own reused connection, cached by `providers.toml` mtime.
    named: std::sync::Mutex<(Option<std::time::SystemTime>, NamedMap)>,
    /// Where stored keys are read; without it a stored key is refused at send.
    secrets: Option<Rc<dyn Secrets>>,
}

fn table_mtime(home: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(home.join(PROVIDERS))
        .and_then(|m| m.modified())
        .ok()
}

impl ConfiguredModel {
    pub fn new(cfg: ProviderConfig) -> Self {
        Self {
            cfg,
            source: Source::Env,
            home: None,
            table: Table::builtin(),
            tls: OnceLock::new(),
            conn: Arc::new(Mutex::new(None)),
            named: std::sync::Mutex::new((None, BTreeMap::new())),
            secrets: None,
        }
    }

    pub fn with_secrets(mut self, secrets: Rc<dyn Secrets>) -> Self {
        self.secrets = Some(secrets);
        self
    }

    /// Adds the person's connections (their keys come from the secret store or env).
    pub fn with_providers(mut self, home: &Path) -> Result<Self, String> {
        self.home = Some(home.to_path_buf());
        self.table = Table::load(home)?;
        let map = load_provider_entries(home)?
            .into_iter()
            .map(|(n, (c, s))| (n, (c, s, Arc::new(Mutex::new(None)))))
            .collect();
        self.named = std::sync::Mutex::new((table_mtime(home), map));
        Ok(self)
    }

    /// Reads the key stored under `id` (and this connection's origin) at send time instead of
    /// the environment, and takes the model constraints from `home/models.toml`.
    pub fn with_key(mut self, home: &Path, id: &str) -> Result<Self, String> {
        self.home = Some(home.to_path_buf());
        self.source = Source::stored(&HomeId::load(home), id, &self.cfg.base_url);
        self.table = Table::load(home)?;
        Ok(self)
    }

    pub fn with_table(mut self, table: Table) -> Self {
        self.table = table;
        self
    }

    fn tls(&self) -> Result<Arc<rustls::ClientConfig>, Error> {
        if let Some(t) = self.tls.get() {
            return Ok(t.clone());
        }
        let built = client_config()?;
        Ok(self.tls.get_or_init(|| built).clone())
    }
}

impl ProviderConfig {
    fn format(&self) -> Result<Format, Error> {
        match self.format.as_str() {
            "anthropic" => Ok(Format::Anthropic),
            "chat" => Ok(Format::Chat),
            "responses" => Ok(Format::Responses),
            f => Err(ModelError::Fatal(format!("unknown provider format `{f}`")).into()),
        }
    }
}

impl Model for ConfiguredModel {
    async fn send(
        &self,
        req: &Request,
        settings: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<Receiver<Item>, Error> {
        let (c, source, conn) = match &settings.provider {
            None => (self.cfg.clone(), self.source.clone(), self.conn.clone()),
            Some(n) => {
                let mut guard = self
                    .named
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(h) = self.home.as_deref() {
                    let stamp = table_mtime(h);
                    if stamp != guard.0
                        && let Ok(entries) = load_provider_entries(h)
                    {
                        guard.0 = stamp;
                        let mut next = BTreeMap::new();
                        for (k, (c, s)) in entries {
                            let conn = guard
                                .1
                                .get(&k)
                                .map(|(_, _, conn)| conn.clone())
                                .unwrap_or_else(|| Arc::new(Mutex::new(None)));
                            next.insert(k, (c, s, conn));
                        }
                        guard.1 = next;
                    }
                }
                if let Some((c, s, conn)) = guard.1.get(n) {
                    (c.clone(), s.clone(), conn.clone())
                } else {
                    let names: Vec<&str> = guard.1.keys().map(String::as_str).collect();
                    return Err(ModelError::Fatal(format!(
                        "no provider `{n}` in {PROVIDERS}; configured: [{}]",
                        names.join(", ")
                    ))
                    .into());
                }
            }
        };
        let key = match source {
            Source::Env if c.api_key_env.is_empty() => String::new(),
            Source::Env => std::env::var(&c.api_key_env).map_err(|_| {
                ModelError::Fatal(format!("environment variable {} is not set", c.api_key_env))
            })?,
            Source::Unbound(why) => return Err(ModelError::Fatal(why).into()),
            Source::Secret(name) => {
                let s = self.secrets.as_ref().ok_or_else(|| {
                    ModelError::Fatal("no secret store: set the key's environment variable".into())
                })?;
                s.get(&name)
                    .await
                    .map_err(|e| ModelError::Fatal(format!("cannot read the key: {e}")))?
                    .ok_or_else(|| {
                        ModelError::Fatal(format!(
                            "no key is stored for this connection in {}; set it again",
                            s.store()
                        ))
                    })?
            }
        };
        let provider =
            Provider::new(c.format()?, &c.base_url, &key, &c.model).with_table(self.table.clone());
        HttpModel::with_tls(provider, self.tls()?)
            .with_conn(conn.clone())
            .send(req, settings, resolve)
            .await
    }

    fn providers(&self) -> Vec<String> {
        let mut guard = self
            .named
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(h) = self.home.as_deref() {
            let stamp = table_mtime(h);
            if stamp != guard.0
                && let Ok(entries) = load_provider_entries(h)
            {
                guard.0 = stamp;
                let mut next = BTreeMap::new();
                for (k, (c, s)) in entries {
                    let conn = guard
                        .1
                        .get(&k)
                        .map(|(_, _, conn)| conn.clone())
                        .unwrap_or_else(|| Arc::new(Mutex::new(None)));
                    next.insert(k, (c, s, conn));
                }
                guard.1 = next;
            }
        }
        guard.1.keys().cloned().collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn missing_key_names_the_variable_not_a_value() {
        let m = ConfiguredModel::new(ProviderConfig {
            format: "chat".into(),
            base_url: "http://127.0.0.1:1".into(),
            model: "m".into(),
            api_key_env: "LOG10_TEST_KEY_THAT_IS_NOT_SET".into(),
        });
        let req = Request {
            system: String::new(),
            tools: vec![],
            messages: vec![],
        };
        let s = Settings {
            model: "m".into(),
            effort: None,
            max_output: None,
            provider: None,
            session: None,
        };
        let e = m
            .send(&req, &s, &|_| None)
            .await
            .err()
            .map(|e| e.to_string());
        assert!(e.is_some_and(|e| e.contains("LOG10_TEST_KEY_THAT_IS_NOT_SET")));
    }

    fn scratch(name: &str) -> PathBuf {
        let exe = std::env::current_exe().unwrap_or_default();
        let d = exe
            .parent()
            .unwrap_or(Path::new("."))
            .join(format!("cfg-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).ok();
        d
    }

    const SECRET: &str = "sk-SECRET-VALUE-123";

    /// An in-memory store for the tests.
    #[derive(Default)]
    struct Mem(std::cell::RefCell<BTreeMap<SecretName, String>>);

    impl Secrets for Mem {
        fn get<'a>(
            &'a self,
            name: &'a SecretName,
        ) -> futures_util::future::LocalBoxFuture<'a, Result<Option<String>, String>> {
            Box::pin(std::future::ready(Ok(self.0.borrow().get(name).cloned())))
        }
        fn set<'a>(
            &'a self,
            name: &'a SecretName,
            value: &'a str,
        ) -> futures_util::future::LocalBoxFuture<'a, Result<(), String>> {
            self.0.borrow_mut().insert(name.clone(), value.into());
            Box::pin(std::future::ready(Ok(())))
        }
        fn delete<'a>(
            &'a self,
            name: &'a SecretName,
        ) -> futures_util::future::LocalBoxFuture<'a, Result<(), String>> {
            self.0.borrow_mut().remove(name);
            Box::pin(std::future::ready(Ok(())))
        }
        fn store(&self) -> &'static str {
            "test store"
        }
    }

    async fn quiet_send(m: &ConfiguredModel) -> String {
        let req = Request {
            system: String::new(),
            tools: vec![],
            messages: vec![],
        };
        let s = Settings {
            model: "m".into(),
            effort: None,
            max_output: None,
            provider: None,
            session: None,
        };
        m.send(&req, &s, &|_| None)
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_stored_key_is_read_by_id_and_origin_and_never_leaks() {
        let home = scratch("key");
        let mem = Rc::new(Mem::default());
        let hid = HomeId::load(&home).unwrap();
        let name = SecretName::provider(&hid, "main", "http://127.0.0.1:1/v1").unwrap();
        mem.set(&name, SECRET).await.unwrap();
        // Another home on the same store does not see this home's key.
        let other = scratch("key-other");
        let e = quiet_send(
            &ConfiguredModel::new(ProviderConfig {
                format: "chat".into(),
                base_url: "http://127.0.0.1:1/v1".into(),
                model: "m".into(),
                api_key_env: "UNUSED".into(),
            })
            .with_secrets(mem.clone())
            .with_key(&other, "main")
            .unwrap(),
        )
        .await;
        assert!(e.contains("no key is stored"), "{e}");
        std::fs::remove_dir_all(&other).ok();
        let model = |url: &str| {
            ConfiguredModel::new(ProviderConfig {
                format: "chat".into(),
                base_url: url.into(),
                model: "m".into(),
                api_key_env: "UNUSED".into(),
            })
            .with_secrets(mem.clone())
            .with_key(&home, "main")
            .unwrap()
        };
        // Found: the send gets as far as connecting, and nothing it says holds the key.
        let m = model("http://127.0.0.1:1/v1");
        let e = quiet_send(&m).await;
        assert!(
            !e.is_empty() && !e.contains(SECRET) && !e.contains("no key"),
            "{e}"
        );
        assert!(!format!("{:?}", m.cfg).contains(SECRET));
        // Another origin is another secret.
        let e = quiet_send(&model("http://127.0.0.2:1/v1")).await;
        assert!(
            e.contains("no key is stored") && e.contains("test store"),
            "{e}"
        );
        // No store at all: refused, pointing at the environment.
        let bare = ConfiguredModel::new(m.cfg.clone())
            .with_key(&home, "main")
            .unwrap();
        assert!(quiet_send(&bare).await.contains("no secret store"));
        let p = Provider::new(Format::Chat, "http://x", SECRET, "m");
        assert!(!format!("{p:?}").contains(SECRET));
        // A config.json that holds a key by mistake is rejected without quoting it.
        std::fs::write(
            home.join("config.json"),
            format!(r#"{{"api_key": "{SECRET}"}}"#),
        )
        .unwrap();
        let e = load(&home).unwrap_err();
        assert!(!e.contains(SECRET) && e.contains("invalid config"), "{e}");
        std::fs::write(
            home.join("config.json"),
            format!(r#"{{"model": "{SECRET}" "#),
        )
        .unwrap();
        assert!(!load(&home).unwrap_err().contains(SECRET));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn the_old_tables_move_into_providers_toml_with_their_keys() {
        let home = scratch("refs");
        let row = |url: &str, key: &str, env: &str| crate::db::ProviderRow {
            format: "chat".into(),
            base_url: url.into(),
            api_key_env: env.into(),
            key: key.into(),
            enabled: true,
        };
        let rows = BTreeMap::from([
            (
                "opencode".to_owned(),
                row("https://a.example/v1", "opencode", ""),
            ),
            (
                "opencode-go".to_owned(),
                row("https://b.example/v1", "opencode", ""),
            ),
            ("own".to_owned(), row("https://c.example/v1", "", "")),
            ("envy".to_owned(), row("https://d.example/v1", "", "ENVY")),
            ("bad".to_owned(), row("not a url", "bad", "")),
        ]);
        crate::db::put_legacy_providers(&home, &rows).unwrap();
        std::fs::create_dir_all(home.join("keys")).unwrap();
        std::fs::write(home.join("keys/own"), "x").unwrap();
        std::fs::write(home.join("keys/opencode"), "y").unwrap();
        std::fs::write(
            home.join("config.json"),
            r#"{"provider":"anthropic","key":"main"}"#,
        )
        .unwrap();
        let renames = convert_legacy(&home).unwrap();
        assert_eq!(
            renames,
            vec![(
                "opencode".to_owned(),
                "opencode-go".to_owned(),
                "https://b.example/v1".to_owned()
            )]
        );
        // The shared key file is copied for the connection that now reads its own.
        assert_eq!(
            std::fs::read_to_string(home.join("keys/opencode-go")).unwrap(),
            "y"
        );
        assert!(crate::db::legacy_providers(&home).unwrap().is_empty());
        let t = load_table(&home).unwrap();
        assert_eq!(t["envy"].key, "env:ENVY");
        assert_eq!(t["own"].key, "secret");
        assert_eq!(t["opencode"].adapter, "openai");
        let hid = HomeId::load(&home).unwrap();
        let p = |id: &str, url: &str| (id.to_owned(), SecretName::provider(&hid, id, url).unwrap());
        let mut want = vec![
            p("opencode", "https://a.example"),
            p("opencode-go", "https://b.example"),
            p("own", "https://c.example"),
            p("main", "https://api.anthropic.com"),
        ];
        want.sort();
        assert_eq!(key_refs(&home).unwrap(), want);
        // Once moved, nothing moves again.
        assert!(convert_legacy(&home).unwrap().is_empty());
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn an_old_providers_toml_is_rewritten_in_the_new_shape() {
        let home = scratch("oldtoml");
        std::fs::write(
            home.join(PROVIDERS),
            "[fast]
format = \"responses\"
base_url = \"https://x.example/v1\"
api_key_env = \"FAST\"
enabled = false
",
        )
        .unwrap();
        let t = load_table(&home).unwrap();
        assert_eq!(
            t["fast"],
            Connection {
                adapter: "openai_resp".into(),
                base_url: "https://x.example/v1".into(),
                key: "env:FAST".into(),
                models: Vec::new(),
                enabled: false,
            }
        );
        let text = std::fs::read_to_string(home.join(PROVIDERS)).unwrap();
        assert!(
            text.contains("adapter") && !text.contains("format"),
            "{text}"
        );
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn the_persons_connections_cannot_take_a_units_names() {
        let row = "[openrouter]
adapter = \"openai\"
base_url = \"https://openrouter.ai/api/v1\"
key = \"secret\"
";
        assert!(parse_table(row).unwrap().contains_key("openrouter"));
        let env = row.replace("\"secret\"", "\"env:OPENROUTER_API_KEY\"");
        assert!(parse_table(&env).is_ok());
        // `<unit>/<name>` is kept for units' connections.
        let slash = row.replace("[openrouter]", "[\"u1/openrouter\"]");
        assert!(parse_table(&slash).is_err());
        assert!(
            parse_table(&row.replace("openai", "sk-SECRET"))
                .unwrap_err()
                .contains("unknown adapter")
        );
        assert!(
            !parse_table("x = \"sk-SECRET\"")
                .unwrap_err()
                .contains("sk-SECRET")
        );
    }

    #[test]
    fn save_round_trips_and_replaces_atomically() {
        let home = scratch("save");
        let cfg = FileConfig {
            provider: Some("anthropic".into()),
            model: Some("m".into()),
            ..FileConfig::default()
        };
        save(&home, &cfg).unwrap();
        assert_eq!(load(&home).unwrap(), cfg);
        assert!(!home.join("config.json.tmp").exists());
        // Empty lists and unset fields are not written.
        save(&home, &FileConfig::default()).unwrap();
        let text = std::fs::read_to_string(home.join("config.json")).unwrap();
        assert_eq!(text.trim(), "{}");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn config_file_loads_and_missing_is_empty() {
        let home = scratch("load");
        assert_eq!(load(&home).unwrap(), FileConfig::default());
        std::fs::write(
            home.join("config.json"),
            r#"{"provider":"anthropic","model":"m","key":"main","effort":"low"}"#,
        )
        .unwrap();
        let c = load(&home).unwrap();
        assert_eq!(
            (c.provider.as_deref(), c.key.as_deref()),
            (Some("anthropic"), Some("main"))
        );
        std::fs::remove_dir_all(&home).ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_session_names_a_configured_connection_or_is_refused_with_the_names() {
        let home = scratch("providers");
        std::fs::write(
            home.join(PROVIDERS),
            "[fast]\nadapter = \"openai\"\nbase_url = \"http://127.0.0.1:1\"\nkey = \"env:LOG10_TEST_FAST_KEY_UNSET\"\n",
        )
        .unwrap();
        let m = ConfiguredModel::new(ProviderConfig {
            format: "chat".into(),
            base_url: "http://127.0.0.1:1".into(),
            model: "m".into(),
            api_key_env: "LOG10_TEST_MAIN_KEY_UNSET".into(),
        })
        .with_providers(&home)
        .unwrap();
        assert_eq!(m.providers(), vec!["fast".to_owned()]);
        let req = Request {
            system: String::new(),
            tools: vec![],
            messages: vec![],
        };
        let send = |p: Option<&str>| {
            let s = Settings {
                model: "m".into(),
                effort: None,
                max_output: None,
                provider: p.map(str::to_owned),
                session: None,
            };
            let req = &req;
            let m = &m;
            async move {
                m.send(req, &s, &|_| None)
                    .await
                    .err()
                    .map(|e| e.to_string())
            }
        };
        let e = send(Some("nope")).await.unwrap();
        assert!(
            e.contains("no provider `nope`") && e.contains("[fast]"),
            "{e}"
        );
        // The named connection is the one used: its own key variable is asked for.
        let e = send(Some("fast")).await.unwrap();
        assert!(e.contains("LOG10_TEST_FAST_KEY_UNSET"), "{e}");
        let e = send(None).await.unwrap();
        assert!(e.contains("LOG10_TEST_MAIN_KEY_UNSET"), "{e}");
        // A bad file is refused without quoting it.
        std::fs::write(
            home.join(PROVIDERS),
            "[x]\nadapter = \"sk-SECRET\"\nbase_url = \"u\"\nkey = \"none\"\n",
        )
        .unwrap();
        let e = load_providers(&home).unwrap_err();
        assert!(!e.contains("sk-SECRET"), "{e}");
        std::fs::remove_dir_all(&home).ok();
    }
}
