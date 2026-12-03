//! The connections port (extensions.md §5.1, §5.3): a front hands a key to the Host and asks it
//! for a connection's models, so no front ever reads a key. The build that knows the built-in
//! connections and the secrets store implements it (the CLI's `log10 serve`).

use futures_util::future::LocalBoxFuture;
use log10_proto::ModelEntry;

pub trait Providers {
    /// Stores the key of the connection `provider` (empty: deletes it). The error never holds
    /// the key.
    fn set_key<'a>(
        &'a self,
        provider: &'a str,
        value: &'a str,
    ) -> LocalBoxFuture<'a, Result<(), String>>;
    /// The connection's models, asked of its server with its key; the error never holds the key.
    fn models<'a>(
        &'a self,
        provider: &'a str,
    ) -> LocalBoxFuture<'a, Result<Vec<ModelEntry>, String>>;
}
