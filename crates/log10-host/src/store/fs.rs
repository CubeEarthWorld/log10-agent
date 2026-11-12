//! Filesystem `Store`: `sessions/<id>.jsonl`, `blobs/<hex[0..2]>/<hex>`, one writer per root (`LOCK`).
//!
//! Line format: `{"e":<Entry>,"h":"<hex of the kernel chain link after this entry>"}`.

use super::Store;
use crate::error::Error;
use log10_kernel::entry::{Blob, Entry};
use log10_kernel::log::{Link, Log, LogError};
use log10_proto::{Seq, SessionId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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

pub struct FsStore {
    root: PathBuf,
    /// Held for the life of the store; dropping it releases the lock.
    _lock: File,
    /// Per loaded session: (entry count, chain head). The only long-lived state.
    heads: Mutex<HashMap<String, (u64, Link)>>,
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

/// Parses a journal. Returns entries, links and the byte length worth keeping: a torn final line
/// (no newline, bad JSON, or bad chain link on the last line only) is excluded; anything earlier
/// that fails is `Corrupt`.
fn scan(bytes: &[u8]) -> Result<(Vec<Entry>, Vec<Link>, usize), Error> {
    let complete = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let lines: Vec<&[u8]> = bytes
        .get(..complete)
        .unwrap_or_default()
        .split_inclusive(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\n").unwrap_or(l))
        .collect();
    let (mut entries, mut links) = (Vec::new(), Vec::new());
    for (i, raw) in lines.iter().enumerate() {
        let parsed = serde_json::from_slice::<Line>(raw)
            .ok()
            .and_then(|l| Some((l.e, *blake3::Hash::from_hex(&l.h).ok()?.as_bytes())));
        match parsed {
            Some((e, h)) => {
                entries.push(e);
                links.push(h);
            }
            None if i + 1 == lines.len() => break,
            None => return Err(corrupt(format!("unreadable line {i}"))),
        }
    }
    let mut keep = entries.len();
    if let Err(e) = Log::restore(entries.clone(), links.clone()).verify() {
        match e {
            LogError::Corrupt(Seq(i)) if i as usize + 1 == entries.len() => keep -= 1,
            e => return Err(log_err(e)),
        }
    }
    entries.truncate(keep);
    links.truncate(keep);
    // Length of the kept lines: each is followed by one newline.
    let len = lines.iter().take(keep).map(|l| l.len() + 1).sum();
    Ok((entries, links, len))
}

fn session_name(id: &SessionId) -> Result<&str, Error> {
    let ok = !id.0.is_empty()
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

impl FsStore {
    /// Creates the layout if needed and takes the root-wide writer lock (`Error::Locked` if held).
    pub fn open(root: impl AsRef<Path>) -> Result<Self, Error> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(root.join("sessions"))?;
        std::fs::create_dir_all(root.join("blobs"))?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("LOCK"))?;
        let locked = lock.try_lock();
        match locked {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(Error::Locked(root.display().to_string()));
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        Ok(Self {
            root,
            _lock: lock,
            heads: Mutex::default(),
        })
    }

    fn journal(&self, id: &SessionId) -> Result<PathBuf, Error> {
        Ok(self
            .root
            .join("sessions")
            .join(format!("{}.jsonl", session_name(id)?)))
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

    /// Reads and checks the journal, truncating a torn tail on disk.
    async fn load(&self, path: &Path) -> Result<(Vec<Entry>, Vec<Link>), Error> {
        let bytes = match fs::read(path).await {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok((vec![], vec![])),
            Err(e) => return Err(e.into()),
        };
        let (entries, links, keep) = scan(&bytes)?;
        if keep < bytes.len() {
            let f = fs::OpenOptions::new().write(true).open(path).await?;
            f.set_len(keep as u64).await?;
            f.sync_all().await?;
        }
        Ok((entries, links))
    }
}

impl Store for FsStore {
    async fn append(&self, session: &SessionId, entry: &Entry) -> Result<Seq, Error> {
        let path = self.journal(session)?;
        let mut heads = self.heads.lock().await;
        let (n, prev) = match heads.get(&session.0).copied() {
            Some(head) => head,
            None => {
                let (entries, links) = self.load(&path).await?;
                (
                    entries.len() as u64,
                    links.last().copied().unwrap_or([0; 32]),
                )
            }
        };
        // Reuse the kernel's chain function: a log holding only the previous link.
        let mut log = Log::restore(vec![], vec![prev]);
        log.append(entry.clone()).map_err(log_err)?;
        let next = *log.links().last().ok_or_else(|| corrupt("empty chain"))?;
        let mut line = serde_json::to_vec(&Line {
            e: entry.clone(),
            h: hex(&next),
        })?;
        line.push(b'\n');
        let written = async {
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .await?;
            f.write_all(&line).await?;
            f.flush().await?;
            f.sync_data().await?;
            if n == 0 {
                // First entry of the session: the journal's directory entry must survive a crash too.
                sync_dir(&self.root.join("sessions")).await?;
            }
            Ok::<(), std::io::Error>(())
        }
        .await;
        match written {
            Ok(()) => {
                heads.insert(session.0.clone(), (n + 1, next));
                Ok(Seq(n))
            }
            Err(e) => {
                // The file may hold a partial line; forget the head so the next call re-checks.
                heads.remove(&session.0);
                Err(e.into())
            }
        }
    }

    async fn read(&self, session: &SessionId, from: Seq) -> Result<Vec<Entry>, Error> {
        let path = self.journal(session)?;
        let _guard = self.heads.lock().await; // no append may interleave with a tail repair
        let (entries, _) = self.load(&path).await?;
        Ok(entries.into_iter().skip(from.0 as usize).collect())
    }

    async fn put_blob(&self, bytes: &[u8]) -> Result<Blob, Error> {
        let blob = Blob::of(bytes);
        let (path, h) = self.blob_path(&blob);
        if fs::try_exists(&path).await? {
            return Ok(blob);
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
                return Ok(blob);
            }
            return Err(e.into());
        }
        sync_dir(dir).await?;
        // `blobs/<xx>` may be new as well.
        if let Some(root) = dir.parent() {
            sync_dir(root).await?;
        }
        Ok(blob)
    }

    async fn get_blob(&self, blob: &Blob) -> Result<Vec<u8>, Error> {
        let (path, h) = self.blob_path(blob);
        let bytes = match fs::read(&path).await {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => return Err(Error::NotFound(h)),
            Err(e) => return Err(e.into()),
        };
        if Blob::of(&bytes) == *blob {
            Ok(bytes)
        } else {
            Err(corrupt(format!("blob {h} does not match its hash")))
        }
    }

    async fn sessions(&self) -> Result<Vec<SessionId>, Error> {
        let mut dir = fs::read_dir(self.root.join("sessions")).await?;
        let mut ids = Vec::new();
        while let Some(ent) = dir.next_entry().await? {
            let name = ent.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".jsonl")
                && ent.metadata().await?.len() > 0
            {
                ids.push(SessionId(id.to_owned()));
            }
        }
        ids.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(ids)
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

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let n = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            Self(
                std::env::current_exe()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .join(format!("log10-fs-{tag}-{}-{n}", std::process::id())),
            )
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn user(t: &str) -> Entry {
        Entry::User { text: t.into() }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_same_blob_stored_at_once_by_many_calls_is_stored_once() {
        let d = Dir::new("blob-race");
        let store = FsStore::open(&d.0).unwrap();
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

    fn sid() -> SessionId {
        SessionId("s1".into())
    }

    async fn filled(d: &Dir) -> PathBuf {
        let store = FsStore::open(&d.0).unwrap();
        for t in ["a", "b", "c"] {
            store.append(&sid(), &user(t)).await.unwrap();
        }
        d.0.join("sessions").join("s1.jsonl")
    }

    #[tokio::test(flavor = "current_thread")]
    async fn append_read_round_trip() {
        let d = Dir::new("rt");
        let store = FsStore::open(&d.0).unwrap();
        assert!(store.read(&sid(), Seq(0)).await.unwrap().is_empty());
        assert_eq!(store.append(&sid(), &user("a")).await.unwrap(), Seq(0));
        assert_eq!(store.append(&sid(), &user("b")).await.unwrap(), Seq(1));
        assert_eq!(store.read(&sid(), Seq(1)).await.unwrap(), vec![user("b")]);
        assert_eq!(store.sessions().await.unwrap(), vec![sid()]);
        drop(store);
        let store = FsStore::open(&d.0).unwrap();
        assert_eq!(store.read(&sid(), Seq(0)).await.unwrap().len(), 2);
        assert_eq!(store.append(&sid(), &user("c")).await.unwrap(), Seq(2));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn torn_last_line_keeps_prefix() {
        for tail in [&b"{\"e\":{\"user\":{\"te"[..], b"\n{not json}"] {
            let d = Dir::new("torn");
            let path = filled(&d).await;
            let mut bytes = std::fs::read(&path).unwrap();
            bytes.extend_from_slice(tail);
            std::fs::write(&path, bytes).unwrap();
            let store = FsStore::open(&d.0).unwrap();
            assert_eq!(store.read(&sid(), Seq(0)).await.unwrap().len(), 3);
            assert_eq!(store.append(&sid(), &user("d")).await.unwrap(), Seq(3));
            assert_eq!(store.read(&sid(), Seq(0)).await.unwrap().len(), 4);
        }
        // A complete line missing only its newline is also torn.
        let d = Dir::new("nonl");
        let path = filled(&d).await;
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.pop();
        std::fs::write(&path, bytes).unwrap();
        let store = FsStore::open(&d.0).unwrap();
        assert_eq!(store.read(&sid(), Seq(0)).await.unwrap().len(), 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn tampered_middle_line_is_corrupt() {
        let d = Dir::new("tamper");
        let path = filled(&d).await;
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"b\""));
        std::fs::write(&path, text.replace("\"b\"", "\"X\"")).unwrap();
        let store = FsStore::open(&d.0).unwrap();
        assert!(matches!(
            store.read(&sid(), Seq(0)).await,
            Err(Error::Corrupt(_))
        ));
        assert!(matches!(
            store.append(&sid(), &user("d")).await,
            Err(Error::Corrupt(_))
        ));
    }

    #[test]
    fn second_writer_is_locked_until_drop() {
        let d = Dir::new("lock");
        let first = FsStore::open(&d.0).unwrap();
        assert!(matches!(FsStore::open(&d.0), Err(Error::Locked(_))));
        drop(first);
        assert!(FsStore::open(&d.0).is_ok());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn blobs_round_trip_idempotent_and_verified() {
        let d = Dir::new("blob");
        let store = FsStore::open(&d.0).unwrap();
        let b = store.put_blob(b"hello").await.unwrap();
        assert_eq!(store.put_blob(b"hello").await.unwrap(), b);
        assert_eq!(store.get_blob(&b).await.unwrap(), b"hello");
        assert!(matches!(
            store.get_blob(&Blob::of(b"nope")).await,
            Err(Error::NotFound(_))
        ));
        let (path, _) = store.blob_path(&b);
        std::fs::write(path, b"hellO").unwrap();
        assert!(matches!(store.get_blob(&b).await, Err(Error::Corrupt(_))));
    }
}
