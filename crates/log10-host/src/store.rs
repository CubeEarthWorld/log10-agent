//! Persistence port (design §3.7): an append-only log per session with one writer each, a small
//! header per session that listing reads instead of the logs, and content-addressed blobs.

mod fs;
pub use fs::FsStore;

use crate::error::Error;
use log10_proto::{Admin, Blob, Entry, Part, Seq, SessionId, Speaker, Status, Usage};
use serde::{Deserialize, Serialize};

/// What a list or a fleet needs about a session, without reading its log. A pure fold of the log
/// ([`Header::apply`]), rewritten after every append.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub session: SessionId,
    /// Entries in the log: the next entry's `Seq`.
    pub seq: u64,
    /// `Running` until an `Admin::End` says otherwise.
    pub state: Status,
    /// The first words an Operator or a Party said.
    pub title: String,
    /// The log this one was forked from.
    pub parent: Option<SessionId>,
    /// Sum over the log's Turns.
    pub usage: Usage,
}

const TITLE_MAX: usize = 80;

impl Header {
    pub fn new(session: SessionId) -> Self {
        Self {
            session,
            seq: 0,
            state: Status::Working,
            title: String::new(),
            parent: None,
            usage: Usage::default(),
        }
    }

    pub fn apply(&mut self, e: &Entry) {
        self.seq += 1;
        match e {
            Entry::Said {
                speaker: Speaker::Operator { .. } | Speaker::Party { .. },
                parts,
                ..
            } if self.title.is_empty() => {
                let text = parts.iter().find_map(|p| match p {
                    Part::Text(t) => Some(t.as_str()),
                    Part::Attachment { .. } => None,
                });
                let one_line = text.unwrap_or_default().split_whitespace();
                let mut t = String::new();
                for w in one_line {
                    if t.len() + w.len() >= TITLE_MAX {
                        break;
                    }
                    if !t.is_empty() {
                        t.push(' ');
                    }
                    t.push_str(w);
                }
                self.title = t;
            }
            Entry::Turn { usage, .. } => {
                let u = &mut self.usage;
                u.input += usage.input;
                u.output += usage.output;
                u.cache_read += usage.cache_read;
                u.cache_write += usage.cache_write;
                u.reasoning += usage.reasoning;
                u.cost_micros += usage.cost_micros;
            }
            Entry::Admin(a) => match a.as_ref() {
                Admin::Charge { usage, .. } => {
                    let u = &mut self.usage;
                    u.input += usage.input;
                    u.output += usage.output;
                    u.cache_read += usage.cache_read;
                    u.cache_write += usage.cache_write;
                    u.reasoning += usage.reasoning;
                    u.cost_micros += usage.cost_micros;
                }
                Admin::End { status, .. } => self.state = *status,
                Admin::Fork { parent, .. } => self.parent = Some(parent.clone()),
                _ => {}
            },
            _ => {}
        }
    }
}

/// Contract:
/// - `append` writes the entry to the journal and flushes it; one `sync` per turn makes the
///   batch durable (a group commit). A `sync` is also taken before a front command's reply when
///   that command depends on the entries. Each session has one writer: a session another store
///   (or process) writes is `Error::Locked`. Appends to different sessions never wait for each
///   other.
/// - `read` returns the entries at positions `>= from`, checking the chain from `from` on. A log
///   cut mid-write reads up to its last complete entry. An unknown session reads as empty.
/// - `header` and `list` read only the headers. A header may lag its log after a crash; the next
///   writer rebuilds it.
/// - `put_blob` stores bytes under their blake3 hash (idempotent); `get_blob` returns exactly the
///   bytes stored, `Error::NotFound` if absent, `Error::Corrupt` if they no longer match.
#[allow(
    async_fn_in_trait,
    reason = "generic use only; hosts run on one current_thread runtime"
)]
pub trait Store {
    async fn append(&self, session: &SessionId, entry: &Entry) -> Result<Seq, Error>;
    /// Flushes and fsyncs the session's journal: everything appended so far is durable after.
    async fn sync(&self, session: &SessionId) -> Result<(), Error>;
    async fn read(&self, session: &SessionId, from: Seq) -> Result<Vec<Entry>, Error>;
    async fn header(&self, session: &SessionId) -> Result<Option<Header>, Error>;
    async fn list(&self) -> Result<Vec<Header>, Error>;
    async fn put_blob(&self, bytes: &[u8]) -> Result<Blob, Error>;
    async fn get_blob(&self, blob: &Blob) -> Result<Vec<u8>, Error>;
}
