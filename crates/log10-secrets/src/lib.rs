//! log10's default `Secrets` (extensions.md §5.1): the OS credential store through
//! `keyring-core`, and the one-time move of `home/keys/<id>` into it (`migrate`, E5).
//!
//! Which store, in order: the OS store (Windows Credential Manager, checked to write `Local`;
//! macOS Keychain; Linux Secret Service, `Tier::Kept` because it cannot show that it keeps keys
//! across a reboot) when a write-read-delete probe passes; on Linux without one, the kernel
//! keyring (memory only, gone at reboot); else none, and every call is refused with a pointer
//! to `api_key_env`. Every name holds its home's id (`SecretName`), so homes never share a key.
//!
//! A store call can block for as long as an unlock dialog stays open, and opening a Secret
//! Service can block forever on a bus that never answers (prototypes/secrets.md §3). So every
//! call, opening included, runs in order on one worker thread; a caller waits at most
//! `DEADLINE`, and while a call has been running longer than that, new calls are refused at
//! once instead of queueing behind it. A call whose caller gave up still finishes on the worker.

mod migrate;

pub use migrate::migrate;

use futures_util::future::LocalBoxFuture;
#[cfg(test)]
use log10_host::secrets::HomeId;
use log10_host::secrets::{SecretName, Secrets};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// How long a caller waits for one store call, an unlock dialog included.
const DEADLINE: Duration = Duration::from_secs(120);
/// The largest value kept: Windows' limit, the smallest of the stores.
const MAX_VALUE: usize = 2560;
const STUCK: &str = "the secret store is not answering (an unlock dialog may be open)";

/// How long what a store keeps lasts, by log10's own knowledge of the store (never the store's
/// `persistence()`, which says `UntilDelete` for all three OS stores).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    /// On disk, checked: survives a reboot (Windows `Local`, macOS Keychain).
    Durable,
    /// Kept by a service that cannot show where (Linux Secret Service: its collection may be
    /// memory only). Used, but a key file moved into it is not deleted.
    Kept,
    /// Kernel memory: gone at reboot (and possibly earlier).
    UntilReboot,
    /// No store: nothing can be kept.
    None,
}

/// One store's three calls, on the worker thread. Ids are already namespaced and hashed.
trait Backend {
    fn get(&self, id: &str) -> Result<Option<String>, String>;
    fn set(&self, id: &str, value: &str) -> Result<(), String>;
    fn delete(&self, id: &str) -> Result<(), String>;
}

struct Opened {
    tier: Tier,
    name: &'static str,
    backend: Option<Box<dyn Backend>>,
}

enum Op {
    Get,
    Set(String),
    Delete,
    /// Waits for the store to be open.
    Ready,
}

struct Job {
    id: String,
    op: Op,
    reply: tokio::sync::oneshot::Sender<Result<Option<String>, String>>,
}

/// The OS store. Cheap to keep for the whole process; the worker ends when this is dropped.
pub struct OsSecrets {
    namespace: String,
    tx: mpsc::Sender<Job>,
    opened: Arc<OnceLock<(Tier, &'static str)>>,
    /// When the worker's current call started; `None` when it is idle.
    busy_since: Arc<Mutex<Option<Instant>>>,
    deadline: Duration,
}

impl OsSecrets {
    /// Starts the worker; the store is opened (and probed) on it, so this never blocks.
    /// `namespace` prefixes every entry (`log10` in production).
    pub fn open(namespace: &str) -> Self {
        let ns = namespace.to_owned();
        Self::spawn(namespace, DEADLINE, move || open_os(&ns))
    }

    fn spawn(
        namespace: &str,
        deadline: Duration,
        open: impl FnOnce() -> Opened + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let opened = Arc::new(OnceLock::new());
        let busy_since = Arc::new(Mutex::new(Some(Instant::now())));
        let (o, b) = (opened.clone(), busy_since.clone());
        let started = std::thread::Builder::new()
            .name("log10-secrets".into())
            .spawn(move || {
                let busy = |v| *b.lock().unwrap_or_else(PoisonError::into_inner) = v;
                let store = open();
                o.set((store.tier, store.name)).ok();
                busy(None);
                for job in rx {
                    busy(Some(Instant::now()));
                    let r = run(&store, job.op, &job.id);
                    busy(None);
                    job.reply.send(r).ok();
                }
            });
        if started.is_err() {
            // No worker: the channel is closed and every call says so.
            opened.set((Tier::None, "なし")).ok();
            *busy_since.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        Self {
            namespace: namespace.to_owned(),
            tx,
            opened,
            busy_since,
            deadline,
        }
    }

    /// The store's tier, once it is open (bounded like any call).
    pub async fn tier(&self) -> Result<Tier, String> {
        self.call(String::new(), Op::Ready).await?;
        Ok(self.opened.get().map_or(Tier::None, |o| o.0))
    }

    /// The entry id a name is kept under: lowercase hex, so a store that folds case (Windows)
    /// cannot merge two names.
    fn id(&self, name: &SecretName) -> String {
        format!(
            "{}/{}",
            self.namespace,
            blake3::hash(name.as_str().as_bytes()).to_hex()
        )
    }

    async fn call(&self, id: String, op: Op) -> Result<Option<String>, String> {
        let stuck = self
            .busy_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|t| t.elapsed() >= self.deadline);
        if stuck {
            return Err(STUCK.into());
        }
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.tx
            .send(Job { id, op, reply })
            .map_err(|_| "the secret store's worker has stopped".to_owned())?;
        match tokio::time::timeout(self.deadline, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("the secret store's worker has stopped".into()),
            Err(_) => Err(STUCK.into()),
        }
    }
}

impl Secrets for OsSecrets {
    fn get<'a>(
        &'a self,
        name: &'a SecretName,
    ) -> LocalBoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(self.call(self.id(name), Op::Get))
    }

    fn set<'a>(
        &'a self,
        name: &'a SecretName,
        value: &'a str,
    ) -> LocalBoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.call(self.id(name), Op::Set(value.to_owned()))
                .await
                .map(drop)
        })
    }

    fn delete<'a>(&'a self, name: &'a SecretName) -> LocalBoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.call(self.id(name), Op::Delete).await.map(drop) })
    }

    fn store(&self) -> &'static str {
        self.opened.get().map_or("確認中", |o| o.1)
    }
}

fn run(store: &Opened, op: Op, id: &str) -> Result<Option<String>, String> {
    if matches!(op, Op::Ready) {
        return Ok(None);
    }
    let b = store.backend.as_ref().ok_or(
        "no secret store on this system: put the key in an environment variable (api_key_env)",
    )?;
    match op {
        Op::Ready => Ok(None),
        Op::Get => b.get(id),
        Op::Set(v) if v.is_empty() => Err("an empty key is not stored".into()),
        Op::Set(v) if v.len() > MAX_VALUE => {
            Err(format!("a key longer than {MAX_VALUE} bytes is not stored"))
        }
        Op::Set(v) => b.set(id, &v).map(|()| None),
        Op::Delete => {
            // A store may keep a second entry under the same id (Windows did, by case); delete
            // until nothing reads back.
            for _ in 0..4 {
                b.delete(id)?;
                if b.get(id)?.is_none() {
                    return Ok(None);
                }
            }
            Err("the key is still there after deleting it".into())
        }
    }
}

/// An entry id no other probe uses at the same time (another process, another store opened in
/// this one): with one fixed id, one probe's delete made another's read fail, and that store
/// stayed `Tier::None` for the life of its process.
fn probe_id(namespace: &str) -> String {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{namespace}/probe-{}-{n}", std::process::id())
}

/// Writes, reads back and deletes a probe entry ([`probe_id`]).
fn probe(b: &dyn Backend, namespace: &str) -> bool {
    let id = probe_id(namespace);
    let ok = b.set(&id, "probe").is_ok() && b.get(&id).is_ok_and(|v| v.as_deref() == Some("probe"));
    b.delete(&id).ok();
    ok
}

/// keyring-core's store, holding values as UTF-8 bytes.
struct Keyring {
    store: Arc<keyring_core::CredentialStore>,
}

impl Keyring {
    fn entry(&self, id: &str) -> Result<keyring_core::Entry, String> {
        #[cfg(windows)]
        let e = {
            // `Local`: the key stays on this computer (the default, `Enterprise`, roams).
            let m = std::collections::HashMap::from([("target", id), ("persistence", "Local")]);
            self.store.build("", "", Some(&m))
        };
        #[cfg(not(windows))]
        let e = self.store.build("log10", id, None);
        e.map_err(say)
    }
}

impl Backend for Keyring {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        match self.entry(id)?.get_secret() {
            Ok(b) => String::from_utf8(b)
                .map(Some)
                .map_err(|_| "the stored key is not UTF-8".into()),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(say(e)),
        }
    }

    fn set(&self, id: &str, value: &str) -> Result<(), String> {
        self.entry(id)?.set_secret(value.as_bytes()).map_err(say)
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        match self.entry(id)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(say(e)),
        }
    }
}

#[cfg(windows)]
impl Keyring {
    /// What it writes is kept as `Local` (this computer, every logon), as asked.
    fn writes_local(&self, namespace: &str) -> bool {
        let id = probe_id(namespace);
        let ok = self.set(&id, "probe").is_ok()
            && self
                .entry(&id)
                .and_then(|e| e.get_attributes().map_err(say))
                .is_ok_and(|a| a.get("persistence").is_some_and(|p| p == "Local"));
        self.delete(&id).ok();
        ok
    }
}

/// A keyring error as text. Never `{:?}`: `BadEncoding` and `BadDataFormat` carry the stored bytes.
fn say(e: keyring_core::Error) -> String {
    use keyring_core::Error as E;
    match e {
        E::PlatformFailure(e) => format!("the secret store failed: {e}"),
        E::NoStorageAccess(e) => format!("the secret store refused access: {e}"),
        E::NoEntry => "no such key".into(),
        E::BadEncoding(_) | E::BadDataFormat(..) => "the stored key is malformed".into(),
        E::TooLong(what, n) => format!("{what} is longer than the store's limit ({n})"),
        E::Invalid(what, why) => format!("{what}: {why}"),
        E::Ambiguous(v) => format!("{} entries match the key", v.len()),
        _ => "the secret store failed".into(),
    }
}

#[cfg_attr(
    not(any(windows, target_os = "macos", target_os = "linux")),
    allow(unused_variables, reason = "no store on this OS")
)]
fn open_os(namespace: &str) -> Opened {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let try_store = |r: keyring_core::Result<Arc<keyring_core::CredentialStore>>| {
        r.ok()
            .map(|store| Box::new(Keyring { store }) as Box<dyn Backend>)
            .filter(|b| probe(b.as_ref(), namespace))
    };
    #[cfg(windows)]
    if let Ok(store) = windows_native_keyring_store::Store::new() {
        let k = Keyring { store };
        if probe(&k, namespace) && k.writes_local(namespace) {
            return Opened {
                tier: Tier::Durable,
                name: "Windows 資格情報マネージャー",
                backend: Some(Box::new(k)),
            };
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(b) = try_store(apple_native_keyring_store::keychain::Store::new().map(|s| s as _)) {
        return Opened {
            tier: Tier::Durable,
            name: "macOS キーチェーン",
            backend: Some(b),
        };
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(b) = try_store(zbus_secret_service_keyring_store::Store::new().map(|s| s as _))
        {
            return Opened {
                tier: Tier::Kept,
                name: "Secret Service",
                backend: Some(b),
            };
        }
        // `Store::new` succeeds even where the keyring syscalls are refused: the probe decides.
        if let Some(b) = try_store(linux_keyutils_keyring_store::Store::new().map(|s| s as _)) {
            return Opened {
                tier: Tier::UntilReboot,
                name: "カーネルの鍵輪（再起動で消えます）",
                backend: Some(b),
            };
        }
    }
    Opened {
        tier: Tier::None,
        name: "なし",
        backend: None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// An in-memory backend; `gate` makes `get` wait until it is released.
    #[derive(Default, Clone)]
    pub(crate) struct Mem {
        pub(crate) map: Arc<Mutex<BTreeMap<String, String>>>,
        gate: Option<Arc<Mutex<mpsc::Receiver<()>>>>,
    }

    impl Backend for Mem {
        fn get(&self, id: &str) -> Result<Option<String>, String> {
            if let Some(g) = &self.gate {
                g.lock().unwrap().recv().ok();
            }
            Ok(self.map.lock().unwrap().get(id).cloned())
        }
        fn set(&self, id: &str, value: &str) -> Result<(), String> {
            self.map.lock().unwrap().insert(id.into(), value.into());
            Ok(())
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.map.lock().unwrap().remove(id);
            Ok(())
        }
    }

    pub(crate) fn mem_secrets(mem: Mem, tier: Tier, deadline: Duration) -> OsSecrets {
        OsSecrets::spawn("t", deadline, move || Opened {
            tier,
            name: "mem",
            backend: (tier != Tier::None).then(|| Box::new(mem) as Box<dyn Backend>),
        })
    }

    /// A fresh home folder (removed first) and its id.
    pub(crate) fn home(name: &str) -> (std::path::PathBuf, HomeId) {
        let d = std::env::temp_dir().join(format!("log10-secrets-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(d.join("keys")).unwrap();
        let id = HomeId::load(&d).unwrap();
        (d, id)
    }

    fn unit(name: &str) -> SecretName {
        SecretName::unit(&home(name).1, "u", None, "k")
    }

    /// A backend another probe runs on between this probe's write and its read (another
    /// process opening the store at the same moment).
    struct Raced {
        mem: Mem,
        raced: std::cell::Cell<bool>,
    }

    impl Backend for Raced {
        fn get(&self, id: &str) -> Result<Option<String>, String> {
            if !self.raced.replace(true) {
                assert!(probe(&self.mem, "log10"));
            }
            self.mem.get(id)
        }
        fn set(&self, id: &str, value: &str) -> Result<(), String> {
            self.mem.set(id, value)
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.mem.delete(id)
        }
    }

    #[test]
    fn two_probes_at_once_both_pass_and_leave_nothing() {
        let mem = Mem::default();
        let b = Raced {
            mem: mem.clone(),
            raced: std::cell::Cell::new(false),
        };
        assert!(probe(&b, "log10"));
        assert!(mem.map.lock().unwrap().is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn two_homes_on_one_store_never_see_each_others_keys() {
        let s = mem_secrets(Mem::default(), Tier::Durable, DEADLINE);
        let ((a, ia), (b, ib)) = (home("home-a"), home("home-b"));
        let n =
            |h: &HomeId| SecretName::provider(h, "openai", "https://api.openai.com/v1").unwrap();
        s.set(&n(&ia), "sk-a").await.unwrap();
        assert_eq!(s.get(&n(&ib)).await.unwrap(), None);
        s.set(&n(&ib), "sk-b").await.unwrap();
        assert_eq!(s.get(&n(&ia)).await.unwrap().as_deref(), Some("sk-a"));
        s.delete(&n(&ib)).await.unwrap();
        assert_eq!(s.get(&n(&ia)).await.unwrap().as_deref(), Some("sk-a"));
        for d in [a, b] {
            std::fs::remove_dir_all(d).ok();
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn round_trip_limits_and_ids() {
        let mem = Mem::default();
        let s = mem_secrets(mem.clone(), Tier::Durable, DEADLINE);
        let (d, hid) = home("ids");
        let n = SecretName::provider(&hid, "Main", "https://api.example.com/v1").unwrap();
        assert_eq!(s.get(&n).await.unwrap(), None);
        s.set(&n, "鍵 key").await.unwrap();
        assert_eq!(s.get(&n).await.unwrap().as_deref(), Some("鍵 key"));
        assert_eq!(s.tier().await.unwrap(), Tier::Durable);
        assert_eq!(s.store(), "mem");
        // Ids are lowercase hex under the namespace: names differing in case stay apart.
        let id = s.id(&n);
        assert!(id.starts_with("t/") && id == id.to_lowercase(), "{id}");
        assert_ne!(
            id,
            s.id(&SecretName::provider(&hid, "main", "https://api.example.com").unwrap())
        );
        std::fs::remove_dir_all(d).ok();
        assert!(s.set(&n, "").await.is_err());
        assert!(s.set(&n, &"x".repeat(MAX_VALUE + 1)).await.is_err());
        s.set(&n, &"x".repeat(MAX_VALUE)).await.unwrap();
        s.delete(&n).await.unwrap();
        s.delete(&n).await.unwrap();
        assert_eq!(s.get(&n).await.unwrap(), None);
        assert!(mem.map.lock().unwrap().is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn without_a_store_every_call_is_refused() {
        let s = mem_secrets(Mem::default(), Tier::None, DEADLINE);
        let n = unit("none");
        let e = s.set(&n, "v").await.unwrap_err();
        assert!(e.contains("api_key_env"), "{e}");
        assert!(s.get(&n).await.is_err());
        assert_eq!(s.tier().await.unwrap(), Tier::None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_stuck_call_times_out_and_later_calls_fail_fast_until_it_ends() {
        let (release, gate) = mpsc::channel();
        let mem = Mem {
            gate: Some(Arc::new(Mutex::new(gate))),
            ..Mem::default()
        };
        let s = mem_secrets(mem, Tier::Durable, Duration::from_millis(200));
        let n = unit("stuck");
        assert_eq!(s.get(&n).await.unwrap_err(), STUCK);
        let t = Instant::now();
        assert_eq!(s.set(&n, "v").await.unwrap_err(), STUCK);
        assert!(
            t.elapsed() < Duration::from_millis(100),
            "{:?}",
            t.elapsed()
        );
        // The dialog closes: the stuck call finishes and the store answers again.
        release.send(()).unwrap();
        release.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        s.set(&n, "v").await.unwrap();
        assert_eq!(s.get(&n).await.unwrap().as_deref(), Some("v"));
    }
}
