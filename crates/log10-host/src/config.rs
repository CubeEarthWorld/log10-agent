//! Provider configuration. `home/config.json` holds the provider (never a key). The key is read
//! at send time, from the environment variable `api_key_env` names or from the key file
//! `home/keys/<id>` that `write_key` wrote; it lives only for that call and is never printed.

use crate::error::{Error, ModelError};
use crate::model::{Format, HttpModel, Item, Model, Provider, Resolve, Settings, client_config};
use log10_kernel::project::Request;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use tokio::sync::mpsc::Receiver;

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
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub api_key_env: Option<String>,
    pub key: Option<String>,
    pub effort: Option<String>,
}

/// Reads `home/config.json`; a missing file is the empty config. Errors never quote the file.
pub fn load(home: &Path) -> Result<FileConfig, String> {
    let path = home.join("config.json");
    match std::fs::read(&path) {
        // serde's message can quote a value, so only its category and line are reported.
        Ok(b) => serde_json::from_slice(&b).map_err(|e| {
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

/// Where `send` finds the key.
#[derive(Clone)]
enum Source {
    Env,
    File(PathBuf),
}

/// `Model` that builds its `HttpModel` per send, so the key lives only for that call. The TLS
/// config (the root store and cipher tables) is built once and shared by every send.
pub struct ConfiguredModel {
    cfg: ProviderConfig,
    source: Source,
    tls: OnceLock<Arc<rustls::ClientConfig>>,
}

impl ConfiguredModel {
    pub fn new(cfg: ProviderConfig) -> Self {
        Self {
            cfg,
            source: Source::Env,
            tls: OnceLock::new(),
        }
    }

    /// Reads the key from `home/keys/<id>` at send time instead of the environment.
    pub fn with_key_file(mut self, home: &Path, id: &str) -> Result<Self, String> {
        self.source = Source::File(key_path(home, id)?);
        Ok(self)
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
        let c = &self.cfg;
        let key = match &self.source {
            Source::Env => std::env::var(&c.api_key_env).map_err(|_| {
                ModelError::Fatal(format!("environment variable {} is not set", c.api_key_env))
            }),
            Source::File(p) => std::fs::read_to_string(p)
                .map(|k| k.trim().to_owned())
                .map_err(|e| ModelError::Fatal(format!("cannot read the key file ({})", e.kind()))),
        }?;
        let provider = Provider::new(c.format()?, &c.base_url, &key, &c.model);
        HttpModel::with_tls(provider, self.tls()?)
            .send(req, settings, resolve)
            .await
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
