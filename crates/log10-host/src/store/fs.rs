//! Filesystem `Store`: `sessions/<id>.jsonl` (the log), `sessions/<id>.head` (its [`Header`]),
//! `sessions/<id>.lock` (held by the session's one writer), `blobs/<hex[0..2]>/<hex>`.
//!
//! Line format: `{"e":<Entry>,"h":"<hex of the kernel chain link after this entry>"}`.

use super::{Header, Store};
use crate::error::Error;
use log10_kernel::log::{Link, Log, LogError, blob};
use log10_proto::{Blob, Entry, Seq, SessionId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as SyncMutex, PoisonError};
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
struct Line {
    e: Entry,
    h: String,
}

/// Makes a directory entry (a new file, a rename) durable: POSIX fsyncs the file, not its name.
/// Windows: not done. NTFS journals metadata, and std cannot open a directory handle to flush.
#[cfg(unix)]
async fn sync_dir(dir: &Path) -> std::io::Result<()> {
    fs::File::open(dir).await?.sync_all().await
}

#[cfg(not(unix))]
async fn sync_dir(_: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The one writer of a session: its lock file, its open journal and its chain head.
struct Writer {
    _lock: File,
    file: fs::File,
    n: u64,
    head: Link,
    header: Header,
}

/// `None` until the first append opens the writer, and again after a failed write (the next
/// append re-opens it, repairing the tail).
type Slot = Arc<Mutex<Option<Writer>>>;

pub struct FsStore {
    root: PathBuf,
    /// One slot per session this store writes; a slot's lock is held only by that session.
    writers: SyncMutex<HashMap<String, Slot>>,
}

fn hex(link: &Link) -> String {
    blake3::Hash::from_bytes(*link).to_hex().to_string()
}

fn corrupt(what: impl std::fmt::Display) -> Error {
    Error::Corrupt(what.to_string())
}

fn log_err(e: LogError) -> Error {
    corrupt(format!("{e:?}"))
}

fn parse(raw: &[u8]) -> Option<(Entry, Link)> {
    let l = serde_json::from_slice::<Line>(raw).ok()?;
    Some((l.e, *blake3::Hash::from_hex(&l.h).ok()?.as_bytes()))
}

/// The complete lines of a journal (without their newlines).
fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    let complete = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    bytes
        .get(..complete)
        .unwrap_or_default()
        .split_inclusive(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\n").unwrap_or(l))
        .collect()
}

/// Entries `from..` of the journal lines, with the chain checked from the link stored on line
/// `from - 1` (zeros at the start). Only lines `from - 1..` are decoded. The last line may be torn
/// (bad JSON or a link that does not follow): it is left out and `torn` is set. Anything earlier
/// that fails is `Corrupt`.
struct Scan {
    entries: Vec<Entry>,
    links: Vec<Link>,
    torn: bool,
}

fn scan(lines: &[&[u8]], from: usize) -> Result<Scan, Error> {
    let start = from.min(lines.len());
    let mut prev = match start.checked_sub(1) {
        Some(i) => {
            let raw = lines.get(i).ok_or_else(|| corrupt("line index"))?;
            parse(raw)
                .ok_or_else(|| corrupt(format!("unreadable line {i}")))?
                .1
        }
        None => [0; 32],
    };
    let (mut entries, mut links) = (Vec::new(), Vec::new());
    let tail = lines.get(start..).unwrap_or_default();
    for (k, raw) in tail.iter().enumerate() {
        let i = start + k;
        let last = i + 1 == lines.len();
        let ok = parse(raw).and_then(|(e, h)| {
            let mut log = Log::restore(vec![], vec![prev]);
            let next = log
                .append(e.clone())
                .ok()
                .and_then(|_| log.links().last().copied());
            (next == Some(h)).then_some((e, h))
        });
        match ok {
            Some((e, h)) => {
                prev = h;
                entries.push(e);
                links.push(h);
            }
            None if last => {
                return Ok(Scan {
                    entries,
                    links,
                    torn: true,
                });
            }
            None => return Err(corrupt(format!("line {i} does not follow its chain"))),
        }
    }
    Ok(Scan {
        entries,
        links,
        torn: false,
    })
}

fn session_name(id: &SessionId) -> Result<&str, Error> {
    let ok = !id.0.is_empty()
        && id.0.len() <= 128
        && id
            .0
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok {
        Ok(&id.0)
    } else {
        Err(Error::Io(std::io::Error::new(
            ErrorKind::InvalidInput,
            format!("invalid session id {:?}", id.0),
        )))
    }
}

async fn read_or_empty(path: &Path) -> Result<Vec<u8>, Error> {
    match fs::read(path).await {
        Ok(b) => Ok(b),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

impl FsStore {
    /// Creates the layout if needed. Takes no lock: each session's writer locks that session.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, Error> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(root.join("sessions"))?;
        std::fs::create_dir_all(root.join("blobs"))?;
        Ok(Self {
            root,
            writers: SyncMutex::default(),
        })
    }

    fn path(&self, id: &SessionId, ext: &str) -> Result<PathBuf, Error> {
        Ok(self
            .root
            .join("sessions")
            .join(format!("{}.{ext}", session_name(id)?)))
    }

    fn blob_path(&self, blob: &Blob) -> (PathBuf, String) {
        let h = hex(&blob.0);
        (
            self.root
                .join("blobs")
                .join(h.get(..2).unwrap_or_default())
                .join(&h),
            h,
        )
    }

    fn slot(&self, id: &SessionId) -> Slot {
        let mut w = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(w.entry(id.0.clone()).or_default())
    }

    /// Takes the session's lock, repairs a torn tail and finds the chain head. Decodes only the
    /// last line, unless the header lags the log (after a crash): then it rebuilds the header.
    async fn open_writer(&self, id: &SessionId) -> Result<Writer, Error> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path(id, "lock")?)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(Error::Locked(id.0.clone())),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        let path = self.path(id, "jsonl")?;
        let bytes = read_or_empty(&path).await?;
        let all = lines(&bytes);
        let s = scan(&all, all.len().saturating_sub(1))?;
        let n = all.len() - usize::from(s.torn);
        let keep: usize = all.iter().take(n).map(|l| l.len() + 1).sum();
        if keep < bytes.len() {
            let f = fs::OpenOptions::new().write(true).open(&path).await?;
            f.set_len(keep as u64).await?;
            f.sync_all().await?;
        }
        let head = match s.links.last() {
            Some(h) => *h,
            None if n == 0 => [0; 32],
            // The last line was torn: the head is the link stored on the line before it.
            None => {
                let raw = all.get(n - 1).ok_or_else(|| corrupt("line index"))?;
                parse(raw).ok_or_else(|| corrupt("unreadable line"))?.1
            }
        };
        let n = n as u64;
        let stored = read_or_empty(&self.path(id, "head")?).await?;
        let header = match serde_json::from_slice::<Header>(&stored) {
            Ok(h) if h.seq == n && h.session == *id => h,
            _ => {
                let mut h = Header::new(id.clone());
                let full = scan(all.get(..n as usize).unwrap_or_default(), 0)?;
                for e in &full.entries {
                    h.apply(e);
                }
                h
            }
        };
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await?;
        Ok(Writer {
            _lock: lock,
            file,
            n,
            head,
            header,
        })
    }

    /// Replaces the header file. Not synced: it is derived from the log and rebuilt when it lags.
    async fn write_header(&self, h: &Header) -> Result<(), Error> {
        let path = self.path(&h.session, "head")?;
        let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("head.{}-{n}.tmp", std::process::id()));
        fs::write(&tmp, serde_json::to_vec(h)?).await?;
        if let Err(e) = fs::rename(&tmp, &path).await {
            drop(fs::remove_file(&tmp).await);
            return Err(e.into());
        }
        Ok(())
    }
}

impl Store for FsStore {
    async fn append(&self, session: &SessionId, entry: &Entry) -> Result<Seq, Error> {
        let slot = self.slot(session);
        let mut guard = slot.lock().await;
        if guard.is_none() {
            *guard = Some(self.open_writer(session).await?);
        }
        let w = guard.as_mut().ok_or_else(|| corrupt("writer"))?;
        // Reuse the kernel's chain function: a log holding only the previous link.
        let mut log = Log::restore(vec![], vec![w.head]);
        log.append(entry.clone()).map_err(log_err)?;
        let next = *log.links().last().ok_or_else(|| corrupt("empty chain"))?;
        let mut line = serde_json::to_vec(&Line {
            e: entry.clone(),
            h: hex(&next),
        })?;
        line.push(b'\n');
        let first = w.n == 0;
        let written = async {
            w.file.write_all(&line).await?;
            w.file.flush().await?;
            w.file.sync_data().await?;
            if first {
                // The journal's directory entry must survive a crash too.
                sync_dir(&self.root.join("sessions")).await?;
            }
            Ok::<(), std::io::Error>(())
        }
        .await;
        if let Err(e) = written {
            // The file may hold a partial line: the next append re-opens and repairs it.
            *guard = None;
            return Err(e.into());
        }
        let seq = Seq(w.n);
        w.n += 1;
        w.head = next;
        w.header.apply(entry);
        // The entry is durable; a header that fails to land is rebuilt by the next writer.
        drop(self.write_header(&w.header).await);
        Ok(seq)
    }

    async fn read(&self, session: &SessionId, from: Seq) -> Result<Vec<Entry>, Error> {
        let path = self.path(session, "jsonl")?;
        let slot = self.slot(session);
        // An append of ours never interleaves with this read.
        let _guard = slot.lock().await;
        let bytes = read_or_empty(&path).await?;
        let from = usize::try_from(from.0).unwrap_or(usize::MAX);
        // Another process's writer may be mid-line: a torn tail is left out, never truncated here.
        Ok(scan(&lines(&bytes), from)?.entries)
    }

    async fn header(&self, session: &SessionId) -> Result<Option<Header>, Error> {
        let bytes = read_or_empty(&self.path(session, "head")?).await?;
        if bytes.is_empty() {
            return Ok(None);
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| corrupt(format!("header of {}", session.0)))
    }

    async fn list(&self) -> Result<Vec<Header>, Error> {
        let mut dir = fs::read_dir(self.root.join("sessions")).await?;
        let mut out = Vec::new();
        while let Some(ent) = dir.next_entry().await? {
            let name = ent.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".head")
                && let Ok(Some(h)) = self.header(&SessionId(id.to_owned())).await
            {
                out.push(h);
            }
        }
        out.sort_by(|a, b| a.session.cmp(&b.session));
        Ok(out)
    }

    async fn put_blob(&self, bytes: &[u8]) -> Result<Blob, Error> {
        let b = blob(bytes);
        let (path, h) = self.blob_path(&b);
        if fs::try_exists(&path).await? {
            return Ok(b);
        }
        let dir = path.parent().ok_or_else(|| corrupt("blob path"))?;
        fs::create_dir_all(dir).await?;
        // A name of its own per call: two puts of one blob must not share (and truncate) a file.
        let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{h}.{}-{n}.tmp", std::process::id()));
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .await?;
        let written = async {
            f.write_all(bytes).await?;
            f.sync_all().await?;
            drop(f);
            fs::rename(&tmp, &path).await
        }
        .await;
        if let Err(e) = written {
            drop(fs::remove_file(&tmp).await);
            // Another put of the same bytes won the rename (Windows refuses to replace a file
            // in use): the blob is there, and `get_blob` checks its hash.
            if fs::try_exists(&path).await.unwrap_or(false) {
                return Ok(b);
            }
            return Err(e.into());
        }
        sync_dir(dir).await?;
        // `blobs/<xx>` may be new as well.
        if let Some(root) = dir.parent() {
            sync_dir(root).await?;
        }
        Ok(b)
    }

    async fn get_blob(&self, b: &Blob) -> Result<Vec<u8>, Error> {
        let (path, h) = self.blob_path(b);
        let bytes = match fs::read(&path).await {
            Ok(x) => x,
            Err(e) if e.kind() == ErrorKind::NotFound => return Err(Error::NotFound(h)),
            Err(e) => return Err(e.into()),
        };
        if blob(&bytes) == *b {
            Ok(bytes)
        } else {
            Err(corrupt(format!("blob {h} does not match its hash")))
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]
mod tests {
    use super::*;
    use crate::testutil::{said, tmp};
    use log10_proto::{Admin, Status, Usage};
    use std::time::Duration;

    fn sid() -> SessionId {
        SessionId("s1".into())
    }

    async fn filled(root: &Path) -> PathBuf {
        let store = FsStore::open(root).unwrap();
        for t in ["a", "b", "c"] {
            store.append(&sid(), &said(t)).await.unwrap();
        }
        root.join("sessions").join("s1.jsonl")
    }

    #[tokio::test(flavor = "current_thread")]
    async fn append_read_round_trip_and_tail_reads() {
        let d = tmp("rt");
        let store = FsStore::open(&d).unwrap();
        assert!(store.read(&sid(), Seq(0)).await.unwrap().is_empty());
        assert_eq!(store.append(&sid(), &said("a")).await.unwrap(), Seq(0));
        assert_eq!(store.append(&sid(), &said("b")).await.unwrap(), Seq(1));
        assert_eq!(store.read(&sid(), Seq(1)).await.unwrap(), vec![said("b")]);
        assert!(store.read(&sid(), Seq(9)).await.unwrap().is_empty());
        drop(store);
        let store = FsStore::open(&d).unwrap();
        assert_eq!(store.read(&sid(), Seq(0)).await.unwrap().len(), 2);
        assert_eq!(store.append(&sid(), &said("c")).await.unwrap(), Seq(2));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn torn_last_line_is_repaired_by_the_writer_and_skipped_by_readers() {
        for tail in [&b"{\"e\":{\"said\":{\"te"[..], b"\n{not json}"] {
            let d = tmp("torn");
            let path = filled(&d).await;
            let mut bytes = std::fs::read(&path).unwrap();
            bytes.extend_from_slice(tail);
            std::fs::write(&path, &bytes).unwrap();
            let store = FsStore::open(&d).unwrap();
            assert_eq!(store.read(&sid(), Seq(0)).await.unwrap().len(), 3);
            assert_eq!(
                std::fs::read(&path).unwrap(),
                bytes,
                "a reader never truncates"
            );
            assert_eq!(store.append(&sid(), &said("d")).await.unwrap(), Seq(3));
            assert_eq!(store.read(&sid(), Seq(0)).await.unwrap().len(), 4);
        }
        // A complete line missing only its newline is torn too.
        let d = tmp("nonl");
        let path = filled(&d).await;
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.pop();
        std::fs::write(&path, bytes).unwrap();
        let store = FsStore::open(&d).unwrap();
        assert_eq!(store.read(&sid(), Seq(0)).await.unwrap().len(), 2);
        assert_eq!(store.append(&sid(), &said("d")).await.unwrap(), Seq(2));
        assert_eq!(store.header(&sid()).await.unwrap().unwrap().seq, 3);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_tampered_line_is_corrupt_for_reads_that_cover_it() {
        let d = tmp("tamper");
        let path = filled(&d).await;
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replacen("\"b\"", "\"X\"", 1)).unwrap();
        let store = FsStore::open(&d).unwrap();
        assert!(matches!(
            store.read(&sid(), Seq(0)).await,
            Err(Error::Corrupt(_))
        ));
        // A tail read past the damage checks only its own range.
        assert_eq!(store.read(&sid(), Seq(2)).await.unwrap(), vec![said("c")]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn one_writer_per_session_not_per_store() {
        let d = tmp("lock");
        let (a, b) = (FsStore::open(&d).unwrap(), FsStore::open(&d).unwrap());
        a.append(&sid(), &said("x")).await.unwrap();
        assert!(matches!(
            b.append(&sid(), &said("y")).await,
            Err(Error::Locked(_))
        ));
        let other = SessionId("s2".into());
        assert_eq!(b.append(&other, &said("y")).await.unwrap(), Seq(0));
        // The other store still reads what `a` writes.
        assert_eq!(b.read(&sid(), Seq(0)).await.unwrap().len(), 1);
        drop(a);
        assert_eq!(b.append(&sid(), &said("y")).await.unwrap(), Seq(1));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn many_sessions_append_at_once_without_waiting_for_each_other() {
        let d = tmp("many");
        let store = FsStore::open(&d).unwrap();
        let ids: Vec<SessionId> = (0..200).map(|i| SessionId(format!("s{i}"))).collect();
        // Session s0's writer is busy (held) for the whole test: nobody else waits on it.
        let busy = store.slot(&ids[0]);
        let _held = busy.lock().await;
        let entry = said("a");
        let appends = ids.iter().skip(1).map(|id| store.append(id, &entry));
        let all = tokio::time::timeout(
            Duration::from_secs(60),
            futures_util::future::join_all(appends),
        )
        .await
        .expect("no append waits for another session's writer");
        assert!(all.iter().all(|r| matches!(r, Ok(Seq(0)))), "{all:?}");
        assert_eq!(store.list().await.unwrap().len(), 199);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn list_reads_headers_not_logs() {
        let d = tmp("list");
        let store = FsStore::open(&d).unwrap();
        let op = log10_proto::Speaker::Operator {
            id: log10_proto::OperatorId("o".into()),
            role: log10_proto::RoleName("admin".into()),
        };
        let s = sid();
        store.append(&s, &said("<env>")).await.unwrap();
        let first = Entry::Said {
            speaker: op,
            parts: vec![log10_proto::Part::Text("fix   the\nbuild please".into())],
            labels: Default::default(),
        };
        store.append(&s, &first).await.unwrap();
        let usage = Usage {
            input: 10,
            output: 3,
            ..Usage::default()
        };
        let turn = Entry::Turn {
            text: "ok".into(),
            reasoning: vec![],
            calls: vec![],
            usage,
            model: "m".into(),
        };
        store.append(&s, &turn).await.unwrap();
        store.append(&s, &turn).await.unwrap();
        let fork = Entry::Admin(Admin::Fork {
            parent: SessionId("p".into()),
            at: Seq(4),
        });
        store.append(&s, &fork).await.unwrap();
        let end = Entry::Admin(Admin::End {
            status: Status::Completed,
            verified: true,
            summary: "s".into(),
        });
        store.append(&s, &end).await.unwrap();
        // Destroy the log: listing still works, because it never opens it.
        std::fs::write(d.join("sessions").join("s1.jsonl"), b"garbage").unwrap();
        let h = store.list().await.unwrap().pop().unwrap();
        assert_eq!(h.seq, 6);
        assert_eq!(h.title, "fix the build please");
        assert_eq!(h.state, Status::Completed);
        assert_eq!(h.parent, Some(SessionId("p".into())));
        assert_eq!((h.usage.input, h.usage.output), (20, 6));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_lagging_header_is_rebuilt_by_the_next_writer() {
        let d = tmp("lag");
        filled(&d).await;
        std::fs::remove_file(d.join("sessions").join("s1.head")).unwrap();
        let store = FsStore::open(&d).unwrap();
        assert_eq!(store.header(&sid()).await.unwrap(), None);
        store.append(&sid(), &said("d")).await.unwrap();
        assert_eq!(store.header(&sid()).await.unwrap().unwrap().seq, 4);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_same_blob_stored_at_once_by_many_calls_is_stored_once() {
        let d = tmp("blob-race");
        let store = FsStore::open(&d).unwrap();
        let bytes = vec![7u8; 1 << 20];
        let puts = (0..16).map(|_| store.put_blob(&bytes));
        let blobs = futures_util::future::join_all(puts).await;
        assert!(blobs.iter().all(Result::is_ok), "{blobs:?}");
        let b = blobs[0].as_ref().unwrap();
        assert_eq!(store.get_blob(b).await.unwrap(), bytes);
        let (path, _) = store.blob_path(b);
        let dir = std::fs::read_dir(path.parent().unwrap()).unwrap();
        assert_eq!(dir.count(), 1, "no temp file is left behind");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn blobs_round_trip_and_are_verified() {
        let d = tmp("blob");
        let store = FsStore::open(&d).unwrap();
        let b = store.put_blob(b"hello").await.unwrap();
        assert_eq!(store.put_blob(b"hello").await.unwrap(), b);
        assert_eq!(store.get_blob(&b).await.unwrap(), b"hello");
        assert!(matches!(
            store.get_blob(&blob(b"nope")).await,
            Err(Error::NotFound(_))
        ));
        let (path, _) = store.blob_path(&b);
        std::fs::write(&path, b"HELLO").unwrap();
        assert!(matches!(store.get_blob(&b).await, Err(Error::Corrupt(_))));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn session_ids_cannot_escape_the_store() {
        let d = tmp("ids");
        let store = FsStore::open(&d).unwrap();
        for bad in ["", "../x", "a/b", "a.b"] {
            let id = SessionId(bad.into());
            assert!(store.append(&id, &said("x")).await.is_err(), "{bad}");
        }
    }
}
