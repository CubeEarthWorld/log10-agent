//! Persistence port (design §3.3 Log). W3 implements it; nothing else lives in this file's contract.

#[cfg(feature = "native")]
mod fs;
#[cfg(feature = "native")]
pub use fs::FsStore;

use crate::error::Error;
use log10_kernel::entry::{Blob, Entry};
use log10_proto::{Seq, SessionId};

/// Append-only journal per session plus a content-addressed blob store.
///
/// Contract:
/// - `append` is durable when it returns; the returned `Seq` is the entry's 0-based position, so
///   consecutive appends return consecutive values. One writer per store: a second opener gets
///   `Error::Locked`.
/// - `read` returns the entries with position `>= from`, in order. A journal cut mid-write yields
///   everything up to the last complete line. An unknown session reads as empty.
/// - `put_blob` stores the bytes under their blake3 hash (idempotent); `get_blob` returns exactly
///   the bytes stored, `Error::NotFound` if absent, `Error::Corrupt` if they no longer hash to `b`.
/// - `sessions` lists every session that has at least one entry.
#[allow(
    async_fn_in_trait,
    reason = "generic use only; hosts run on one current_thread runtime"
)]
pub trait Store {
    async fn append(&self, session: &SessionId, entry: &Entry) -> Result<Seq, Error>;
    async fn read(&self, session: &SessionId, from: Seq) -> Result<Vec<Entry>, Error>;
    async fn put_blob(&self, bytes: &[u8]) -> Result<Blob, Error>;
    async fn get_blob(&self, blob: &Blob) -> Result<Vec<u8>, Error>;
    async fn sessions(&self) -> Result<Vec<SessionId>, Error>;
}
