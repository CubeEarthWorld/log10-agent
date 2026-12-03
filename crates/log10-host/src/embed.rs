//! The embedding port (extensions §5.2). One implementation, `log10-genai`; local models reach it
//! as a local OpenAI-compatible connection. Extensions get an `Rc<dyn Embed>` when built.

use crate::error::Error;
use futures_util::future::LocalBoxFuture;
use log10_proto::Labels;

/// One embedding model a connection offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedInfo {
    /// `<connection>/<model>`; connection names hold no `/`, so the first `/` splits them.
    pub id: String,
    /// Length of the vectors `embed` returns (after any truncation).
    pub dimension: usize,
    /// Names the vector space: vectors of different digests must never be compared.
    pub digest: String,
}

/// Which prefix the model's row puts before each text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbedKind {
    Document,
    Query,
}

pub trait Embed {
    fn models(&self) -> Vec<EmbedInfo>;

    /// One vector per text, in the order of `texts`. `labels` are the texts' labels: a restricted
    /// one is sent only to a model whose `models.toml` row accepts it (checked here, so a caller
    /// cannot forget).
    fn embed<'a>(
        &'a self,
        model: &'a str,
        kind: EmbedKind,
        labels: &'a Labels,
        texts: &'a [String],
    ) -> LocalBoxFuture<'a, Result<Vec<Vec<f32>>, Error>>;
}
