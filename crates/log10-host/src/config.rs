//! Provider configuration. The key is never stored: `api_key_env` names an environment variable
//! read at send time (the keystore replaces this later).

use crate::error::{Error, ModelError};
use crate::model::{Format, HttpModel, Item, Model, Provider, Resolve, Settings, client_config};
use log10_kernel::project::Request;
use serde::Deserialize;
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

/// `Model` that builds its `HttpModel` per send, so the key lives only for that call. The TLS
/// config (the root store and cipher tables) is built once and shared by every send.
pub struct ConfiguredModel {
    cfg: ProviderConfig,
    tls: OnceLock<Arc<rustls::ClientConfig>>,
}

impl ConfiguredModel {
    pub fn new(cfg: ProviderConfig) -> Self {
        Self {
            cfg,
            tls: OnceLock::new(),
        }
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
        let key = std::env::var(&c.api_key_env).map_err(|_| {
            ModelError::Fatal(format!("environment variable {} is not set", c.api_key_env))
        })?;
        let provider = Provider::new(c.format()?, &c.base_url, &key, &c.model);
        HttpModel::with_tls(provider, self.tls()?)
            .send(req, settings, resolve)
            .await
    }
}

#[cfg(test)]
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
}
