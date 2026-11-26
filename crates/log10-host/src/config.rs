//! Provider configuration. `home/config.json` holds the provider (never a key). The key is read
//! at send time, from the environment variable `api_key_env` names or from the key file
//! `home/keys/<id>` that `write_key` wrote; it lives only for that call and is never printed.

use crate::error::{Error, ModelError};
use crate::model::{
    Conn, Format, HttpModel, Item, Model, Provider, Resolve, Settings, Table, client_config,
};
use log10_kernel::project::Request;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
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
/// `key` is the id of a file in `home/keys`; `api_key_env` names an environment variable.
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

fn key_path(home: &Path, id: &str) -> Result<PathBuf, String> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(home.join("keys").join(id))
    } else {
        Err("key id must be 1-64 characters of A-Z a-z 0-9 - _".into())
    }
}

/// The set-key path: stores `key` as `home/keys/<id>`, owner-only where the OS has file modes
/// (on Windows the folder under %LOCALAPPDATA% is already user-only). Returns no key text.
pub fn write_key(home: &Path, id: &str, key: &str) -> Result<(), String> {
    use std::io::Write;
    let path = key_path(home, id)?;
    let key = key.trim();
    if key.is_empty() {
        return Err("empty key".into());
    }
    let fail = |e: std::io::Error| format!("cannot write key `{id}`: {}", e.kind());
    std::fs::create_dir_all(home.join("keys")).map_err(fail)?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&path).map_err(fail)?;
    // An existing file keeps its old mode; tighten it before the new key goes in.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(fail)?;
    }
    f.write_all(key.as_bytes()).map_err(fail)
}

/// `home/providers.toml`: connections a person named, `[name] format = "chat" | "anthropic" |
/// "responses", base_url, api_key_env` (the name of the variable that holds the key). A session
/// (a spawned task's `provider`) names one; a model never passes a URL or a key.
pub const PROVIDERS: &str = "providers.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
    format: String,
    base_url: String,
    #[serde(default)]
    api_key_env: String,
    #[serde(default)]
    key: Option<String>,
}

fn normalize_base_url(format: &str, base_url: &str) -> String {
    if format == "anthropic" && base_url.trim_end_matches('/') == "https://api.anthropic.com" {
        "https://api.anthropic.com/v1".into()
    } else {
        base_url.to_owned()
    }
}

fn load_provider_entries(
    home: &Path,
) -> Result<BTreeMap<String, (ProviderConfig, Source)>, String> {
    let from_db = crate::db::list_providers(home)?;
    if !from_db.is_empty() {
        let mut out = BTreeMap::new();
        for (name, row) in from_db {
            if !row.enabled {
                continue;
            }
            let base_url = normalize_base_url(&row.format, &row.base_url);
            let cfg = ProviderConfig {
                format: row.format,
                base_url,
                model: String::new(),
                api_key_env: row.api_key_env,
            };
            cfg.format()
                .map_err(|_| format!("db providers: `{name}` has an unknown format"))?;
            let source = if !row.key.is_empty() {
                Source::File(key_path(home, &row.key)?)
            } else {
                Source::Env
            };
            out.insert(name, (cfg, source));
        }
        return Ok(out);
    }
    let path = home.join(PROVIDERS);
    let text = match crate::tool::read_text(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(format!("{}: {}", path.display(), e.kind())),
    };
    let named: BTreeMap<String, Named> = toml::from_str(&text)
        .map_err(|e| format!("{}: invalid at {:?}", path.display(), e.span()))?;
    let mut out = BTreeMap::new();
    for (name, n) in named {
        let base_url = normalize_base_url(&n.format, &n.base_url);
        let cfg = ProviderConfig {
            format: n.format,
            base_url,
            model: String::new(),
            api_key_env: n.api_key_env,
        };
        cfg.format()
            .map_err(|_| format!("{}: `{name}` has an unknown format", path.display()))?;
        let source = match n.key.as_deref().filter(|k| !k.is_empty()) {
            Some(id) => Source::File(key_path(home, id)?),
            None => Source::Env,
        };
        out.insert(name, (cfg, source));
    }
    Ok(out)
}

/// The named connections; none when the file is absent. Errors never quote the file.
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
    File(PathBuf),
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
    /// The person's named connections, each with its own reused connection, cached by `log10.redb` mtime.
    named: std::sync::Mutex<(Option<std::time::SystemTime>, NamedMap)>,
}

fn db_mtime(home: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(home.join(crate::db::FILE))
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
        }
    }

    /// Adds the connections of `home/providers.toml` (their keys come from `home/keys/<id>` or env).
    pub fn with_providers(mut self, home: &Path) -> Result<Self, String> {
        self.home = Some(home.to_path_buf());
        self.table = Table::load(home)?;
        let map = load_provider_entries(home)?
            .into_iter()
            .map(|(n, (c, s))| (n, (c, s, Arc::new(Mutex::new(None)))))
            .collect();
        self.named = std::sync::Mutex::new((db_mtime(home), map));
        Ok(self)
    }

    /// Reads the key from `home/keys/<id>` at send time instead of the environment, and takes
    /// the model constraints from `home/models.toml`.
    pub fn with_key_file(mut self, home: &Path, id: &str) -> Result<Self, String> {
        self.home = Some(home.to_path_buf());
        self.source = Source::File(key_path(home, id)?);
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
                    let stamp = db_mtime(h);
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
            Source::File(p) => crate::tool::read_text(p.as_ref())
                .map(|k| k.trim().to_owned())
                .map_err(|e| {
                    ModelError::Fatal(format!("cannot read the key file ({})", e.kind()))
                })?,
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
            let stamp = db_mtime(h);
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

    #[test]
    fn key_file_round_trip_and_never_leaks() {
        let home = scratch("key");
        write_key(
            &home,
            "main",
            &format!(
                "  {SECRET}
"
            ),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(home.join("keys/main")).unwrap(),
            SECRET
        );
        // Overwrite keeps it a single key.
        write_key(&home, "main", SECRET).unwrap();
        // Errors and Debug output carry the id/kind, never the key.
        for bad in ["", "../x", "a/b", "a b"] {
            let e = write_key(&home, bad, SECRET).unwrap_err();
            assert!(!e.contains(SECRET), "{e}");
        }
        assert!(write_key(&home, "k", "  ").is_err());
        let m = ConfiguredModel::new(ProviderConfig {
            format: "chat".into(),
            base_url: "http://127.0.0.1:1".into(),
            model: "m".into(),
            api_key_env: "UNUSED".into(),
        })
        .with_key_file(&home, "main")
        .unwrap();
        assert!(!format!("{:?}", m.cfg).contains(SECRET));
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

    #[cfg(unix)]
    #[test]
    fn key_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let home = scratch("mode");
        std::fs::create_dir_all(home.join("keys")).unwrap();
        std::fs::write(home.join("keys/k"), "old").unwrap();
        write_key(&home, "k", SECRET).unwrap();
        let mode = std::fs::metadata(home.join("keys/k"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(&home).ok();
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
            "[fast]\nformat = \"chat\"\nbase_url = \"http://127.0.0.1:1\"\napi_key_env = \"LOG10_TEST_FAST_KEY_UNSET\"\n",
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
            "[x]\nformat = \"sk-SECRET\"\nbase_url = \"u\"\napi_key_env = \"K\"\n",
        )
        .unwrap();
        let e = load_providers(&home).unwrap_err();
        assert!(!e.contains("sk-SECRET"), "{e}");
        std::fs::remove_dir_all(&home).ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn missing_key_file_error_has_no_path_content() {
        let home = scratch("nokey");
        let m = ConfiguredModel::new(ProviderConfig {
            format: "chat".into(),
            base_url: "http://127.0.0.1:1".into(),
            model: "m".into(),
            api_key_env: "UNUSED".into(),
        })
        .with_key_file(&home, "absent")
        .unwrap();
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
        assert!(e.is_some_and(|e| e.contains("key file")));
        std::fs::remove_dir_all(&home).ok();
    }
}
