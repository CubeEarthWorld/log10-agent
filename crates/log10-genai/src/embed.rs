//! `Embed` on genai (extensions §5.2, §6.1). One connection per model; local models reach it as
//! a local OpenAI-compatible connection.

use crate::space::{Space, ordered, shape};
use futures_util::future::LocalBoxFuture;
use genai::adapter::AdapterKind;
use genai::resolver::{AuthData, Endpoint};
use genai::{ModelIden, ServiceTarget};
use log10_host::embed::{Embed, EmbedInfo, EmbedKind};
use log10_host::model::{Embedding, Table};
use log10_host::{Error, ModelError};
use log10_proto::{Label, Labels};

/// Where a model is served. The key lives only in memory and goes out only to `base_url`.
#[derive(Clone)]
pub struct Connection {
    /// The connection's name in the connection table; no `/`.
    pub name: String,
    pub adapter: AdapterKind,
    pub base_url: String,
    pub key: String,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("name", &self.name)
            .field("adapter", &self.adapter)
            .field("base_url", &self.base_url)
            .field("key", &"[redacted]")
            .finish()
    }
}

struct Entry {
    info: EmbedInfo,
    conn: Connection,
    model: String,
    row: Embedding,
}

pub struct GenaiEmbed {
    client: std::cell::OnceCell<genai::Client>,
    /// Labels no model may see unless its row lists them (besides `private`).
    restricted: Vec<Label>,
    entries: Vec<Entry>,
    /// The local engines its `local` models are served by: they live as long as it does.
    engines: Vec<crate::local::LocalEngine>,
}

impl GenaiEmbed {
    pub fn new(restricted: Vec<Label>) -> Result<Self, Error> {
        Ok(Self {
            client: std::cell::OnceCell::new(),
            restricted,
            entries: Vec::new(),
            engines: Vec::new(),
        })
    }

    fn client(&self) -> Result<&genai::Client, Error> {
        if let Some(c) = self.client.get() {
            return Ok(c);
        }
        let c = crate::client()?;
        Ok(self.client.get_or_init(|| c))
    }

    /// Keeps `engine` (the local connection of a model added with [`Self::with_model`]) running
    /// as long as this value.
    pub fn with_engine(mut self, engine: crate::local::LocalEngine) -> Self {
        self.engines.push(engine);
        self
    }

    /// Offers `model` from `conn`. The model needs a `[embed."<model>"]` row: its facts are data,
    /// never guessed. `weights` is a local model's weight file hash.
    pub fn with_model(
        mut self,
        table: &Table,
        conn: &Connection,
        model: &str,
        weights: Option<&str>,
    ) -> Result<Self, Error> {
        if conn.name.is_empty() || conn.name.contains('/') {
            return Err(Error::Config(format!("connection name `{}`", conn.name)));
        }
        let row = table
            .embedding(model)
            .cloned()
            .ok_or_else(|| Error::Config(format!("no [embed.\"{model}\"] row in models.toml")))?;
        let digest = Space {
            adapter: conn.adapter.as_lower_str(),
            base_url: &conn.base_url,
            model,
            dimension: row.dimension,
            normalize: row.normalize,
            query_prefix: &row.query_prefix,
            document_prefix: &row.document_prefix,
            weights,
        }
        .digest();
        let info = EmbedInfo {
            id: format!("{}/{model}", conn.name),
            dimension: row.dimension,
            digest,
        };
        self.entries.push(Entry {
            info,
            conn: conn.clone(),
            model: model.to_owned(),
            row,
        });
        Ok(self)
    }

    async fn run(
        &self,
        id: &str,
        kind: EmbedKind,
        labels: &Labels,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, Error> {
        let e = self
            .entries
            .iter()
            .find(|e| e.info.id == id)
            .ok_or_else(|| Error::NotFound(format!("embedding model `{id}`")))?;
        for l in &labels.0 {
            let restricted = l.0 == log10_proto::PRIVATE || self.restricted.contains(l);
            if restricted && !e.row.labels.contains(&l.0) {
                return Err(Error::Refused(format!(
                    "embedding model `{id}` does not accept the `{}` label (models.toml labels)",
                    l.0
                )));
            }
        }
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let prefix = match kind {
            EmbedKind::Query => &e.row.query_prefix,
            EmbedKind::Document => &e.row.document_prefix,
        };
        let input: Vec<String> = texts.iter().map(|t| format!("{prefix}{t}")).collect();
        let target = ServiceTarget {
            endpoint: Endpoint::from_owned(crate::endpoint(&e.conn.base_url)),
            // Always given: genai's defaults may read keys from the environment.
            auth: AuthData::from_single(e.conn.key.clone()),
            model: ModelIden::new(e.conn.adapter, e.model.clone()),
        };
        let res = self
            .client()?
            .embed_batch(target, input, None)
            .await
            .map_err(|err| crate::model_error(&err, &e.conn.key))?;
        let got = res
            .embeddings
            .into_iter()
            .map(|v| (v.index(), v.into_vector()))
            .collect();
        let bad = |m: String| Error::Model(ModelError::Fatal(format!("embedding `{id}`: {m}")));
        ordered(texts.len(), got)
            .map_err(bad)?
            .into_iter()
            .map(|v| shape(v, e.row.dimension, e.row.native, e.row.normalize).map_err(bad))
            .collect()
    }
}

impl Embed for GenaiEmbed {
    fn models(&self) -> Vec<EmbedInfo> {
        self.entries.iter().map(|e| e.info.clone()).collect()
    }

    fn embed<'a>(
        &'a self,
        model: &'a str,
        kind: EmbedKind,
        labels: &'a Labels,
        texts: &'a [String],
    ) -> LocalBoxFuture<'a, Result<Vec<Vec<f32>>, Error>> {
        Box::pin(self.run(model, kind, labels, texts))
    }
}
