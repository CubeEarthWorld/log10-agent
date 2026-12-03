//! The local model engine, Host side (extensions §6.4): it runs `log10-local` in a cell that may
//! only read `home/models`, and makes it a local OpenAI-compatible connection. The engine opens
//! no listener: it connects to the Host's pipe, and a loopback relay in the Host (not in the
//! cell) hands each request to one of those connections. Every request carries a token made at
//! start, so another local process reaching the relay gets nowhere.

use log10_host::Error;
use std::path::{Path, PathBuf};

/// A model the engine serves: chat or embeddings, by a name the connection uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub name: String,
    pub embed: bool,
    /// The model file, inside `home/models`.
    pub file: PathBuf,
    /// Lower-case hex sha256 of the file ([`SlotRow::sha256`]): part of an embedding's digest.
    pub sha256: String,
}

/// The local engine's connection. The engine itself starts on the first request and stops after
/// `idle` without one (extensions §6.4); the relay and the token live as long as this value.
/// Dropping it ends the cell (and every process in it) and the relay.
pub struct LocalEngine {
    /// `http://127.0.0.1:<port>/v1`: the relay, for the `local` connection.
    pub base_url: String,
    /// The connection's key: the engine refuses any request without it.
    pub token: String,
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    relay: tokio::task::JoinHandle<()>,
}

impl Drop for LocalEngine {
    fn drop(&mut self) {
        self.relay.abort();
    }
}

fn io(e: impl std::fmt::Display) -> Error {
    Error::Cell(format!("local engine: {e}"))
}

impl LocalEngine {
    /// Prepares `exe` for `slots` in a cell named `session` and opens the relay; the engine
    /// starts when the first request comes. The engine binary is put in `models/.engine` (a cell
    /// runs only what it may read).
    #[cfg(windows)]
    pub async fn start(
        home: &Path,
        exe: &Path,
        session: &str,
        slots: &[Slot],
        idle: std::time::Duration,
    ) -> Result<Self, Error> {
        use log10_cell::windows::{CellSpec, is_trusted_read, trust_read};
        let models = home.join("models");
        std::fs::create_dir_all(&models)?;
        let models_canon = std::fs::canonicalize(&models).unwrap_or_else(|_| models.clone());
        for s in slots {
            let has_parent = s
                .file
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir));
            let file_canon = std::fs::canonicalize(&s.file).ok();
            let inside = !has_parent
                && file_canon.as_ref().map_or_else(
                    || s.file.starts_with(&models),
                    |c| c.starts_with(&models_canon),
                );
            if !inside || s.name.contains('=') {
                return Err(io(format!(
                    "slot `{}` is outside {}",
                    s.name,
                    models.display()
                )));
            }
        }
        let bin = models.join(".engine");
        std::fs::create_dir_all(&bin)?;
        // The chat and embed engines share this copy, and a running one holds it open: copy only
        // when it differs. shortcut: compares whole files; compare hashes when the engine is large.
        let dst = bin.join("log10-local.exe");
        if std::fs::read(&dst).ok() != Some(std::fs::read(exe)?) {
            std::fs::copy(exe, &dst)?;
        }
        if !is_trusted_read(home, &models).map_err(io)? {
            trust_read(home, &models).map_err(io)?;
        }
        let token = log10_host::transport::token()?;
        let mut argv: Vec<std::ffi::OsString> = vec![bin.join("log10-local.exe").into()];
        for s in slots {
            argv.push(if s.embed { "--embed" } else { "--chat" }.into());
            argv.push(format!("{}={}", s.name, s.file.display()).into());
        }
        let spec = CellSpec {
            home: home.to_owned(),
            session: session.into(),
            workspace: models,
            read_only: true,
            proxy: true,
            max_processes: Some(1),
            // The same cap as every cell (design §8 D9): half the memory unless set.
            memory_bytes: log10_host::settings::cell_memory(home).map_err(io)?,
            env: vec![("LOG10_LOCAL_TOKEN".into(), token.clone().into())],
            argv,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}/v1", listener.local_addr()?);
        let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let relay = tokio::spawn(relay(listener, spec, idle, running.clone()));
        Ok(Self {
            base_url,
            token,
            running,
            relay,
        })
    }

    /// The engine's cell is up (it is started by a request and stopped when idle).
    pub fn running(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// A running engine: its cell, and the pipe connections it has opened to the Host.
#[cfg(windows)]
struct Live {
    _cell: log10_cell::windows::Child,
    pipes: tokio::sync::mpsc::Receiver<tokio::net::windows::named_pipe::NamedPipeServer>,
    accept: tokio::task::JoinHandle<()>,
}

#[cfg(windows)]
impl Drop for Live {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// Starts the cell and the task that takes its pipe connections. Pipe instances are made one
/// after another; one whose other end is not the engine's process is dropped.
#[cfg(windows)]
fn launch(spec: &log10_cell::windows::CellSpec) -> Result<Live, Error> {
    use log10_cell::windows::{egress_pipe, enter};
    let first = egress_pipe(&spec.session, true).map_err(io)?;
    let (cell, _) = enter(spec).map_err(io)?;
    let (engine, session) = (cell.id(), spec.session.clone());
    let (tx, pipes) = tokio::sync::mpsc::channel(4);
    let accept = tokio::spawn(async move {
        let mut next = Some(first);
        loop {
            let pipe = match next.take() {
                Some(p) => p,
                None => match egress_pipe(&session, false) {
                    Ok(p) => p,
                    Err(_) => return,
                },
            };
            if pipe.connect().await.is_err() {
                continue;
            }
            let peer = log10_cell::ipc::peer_process(&pipe);
            if peer.is_ok_and(|p| p.pid == engine) && tx.send(pipe).await.is_err() {
                return;
            }
        }
    });
    Ok(Live {
        _cell: cell,
        pipes,
        accept,
    })
}

/// Pairs each loopback connection with one pipe connection from the engine, starting the engine
/// first when it is not running, and stopping it after `idle` with no connection open.
#[cfg(windows)]
async fn relay(
    listener: tokio::net::TcpListener,
    spec: log10_cell::windows::CellSpec,
    idle: std::time::Duration,
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let open = Arc::new(AtomicUsize::new(0));
    let mut live: Option<Live> = None;
    let mut last = tokio::time::Instant::now();
    loop {
        let quiet = live.is_some() && open.load(Ordering::Relaxed) == 0;
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((mut tcp, _)) = accepted else { return };
                if live.is_none() {
                    live = launch(&spec).ok();
                    running.store(live.is_some(), Ordering::Relaxed);
                }
                // A failed start or a stopped engine just closes this connection: the client
                // sees no response and retries.
                let Some(mut pipe) = (match live.as_mut() {
                    Some(l) => l.pipes.recv().await,
                    None => None,
                }) else {
                    live = None;
                    running.store(false, Ordering::Relaxed);
                    continue;
                };
                let n = open.clone();
                n.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(async move {
                    drop(tokio::io::copy_bidirectional(&mut tcp, &mut pipe).await);
                    n.fetch_sub(1, Ordering::Relaxed);
                });
                last = tokio::time::Instant::now();
            }
            () = tokio::time::sleep_until(last + idle), if quiet => {
                // Idle: the cell (and every process in it) ends; the next request starts it again.
                live = None;
                running.store(false, Ordering::Relaxed);
            }
            // While connections are open, look again soon: the idle time counts from the last.
            () = tokio::time::sleep(std::time::Duration::from_millis(200)), if !quiet && live.is_some() => {
                if open.load(Ordering::Relaxed) > 0 {
                    last = tokio::time::Instant::now();
                }
            }
        }
    }
}

/// `home/models/slots.toml`: the models the engine serves.
const SLOTS: &str = "slots.toml";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotRow {
    /// The model's name for the `local` connection (`models.toml` row for embeddings).
    pub name: String,
    /// `chat` or `embed`.
    pub kind: String,
    /// File name inside `home/models`.
    pub file: String,
    /// Lower-case hex of the file, computed when the slot was added.
    pub sha256: String,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SlotsFile {
    #[serde(default)]
    slot: Vec<SlotRow>,
}

fn models_dir(home: &Path) -> PathBuf {
    home.join("models")
}

/// The slots, as the engine takes them. A missing file is no slots.
pub fn slots(home: &Path) -> Result<Vec<Slot>, Error> {
    let dir = models_dir(home);
    let text = match std::fs::read_to_string(dir.join(SLOTS)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let f: SlotsFile =
        toml::from_str(&text).map_err(|e| Error::Config(format!("{SLOTS}: {}", e.message())))?;
    Ok(f.slot
        .into_iter()
        .map(|r| Slot {
            name: r.name,
            embed: r.kind == "embed",
            file: dir.join(r.file),
            sha256: r.sha256,
        })
        .collect())
}

/// Adds (or replaces, by name) a slot for a file already in `home/models`, after hashing it.
pub fn add_slot(home: &Path, name: &str, embed: bool, file: &str) -> Result<SlotRow, Error> {
    let ok = |s: &str| !s.is_empty() && !s.contains(['/', '\\', '=']) && s != "." && s != "..";
    if !ok(name) || !ok(file) {
        return Err(Error::Config(format!(
            "slot `{name}` for `{file}`: bad name"
        )));
    }
    let dir = models_dir(home);
    let row = SlotRow {
        name: name.into(),
        kind: if embed { "embed" } else { "chat" }.into(),
        file: file.into(),
        sha256: sha256_of(&dir.join(file))?,
    };
    let path = dir.join(SLOTS);
    let mut f: SlotsFile = match std::fs::read_to_string(&path) {
        Ok(t) => {
            toml::from_str(&t).map_err(|e| Error::Config(format!("{SLOTS}: {}", e.message())))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => SlotsFile::default(),
        Err(e) => return Err(e.into()),
    };
    f.slot.retain(|r| r.name != name);
    f.slot.push(row.clone());
    let text = toml::to_string(&f).map_err(|e| Error::Config(e.to_string()))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)?;
    Ok(row)
}

fn sha256_of(path: &Path) -> Result<String, Error> {
    use sha2::Digest;
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(buf.get(..n).unwrap_or_default());
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Downloads a catalogue entry into `home/models`, resuming a `.part` left by an earlier try, and
/// keeps it only when its size and sha256 match the manifest. `progress` gets (bytes, total).
pub async fn download(
    home: &Path,
    e: &crate::catalog::Entry,
    url: &str,
    mut progress: impl FnMut(u64, u64),
) -> Result<PathBuf, Error> {
    use futures_util::StreamExt;
    use std::io::Write;
    let dir = models_dir(home);
    std::fs::create_dir_all(&dir)?;
    let dest = dir.join(&e.filename);
    if dest.is_file() && std::fs::metadata(&dest)?.len() == e.size && sha256_of(&dest)? == e.sha256
    {
        return Ok(dest);
    }
    let part = dir.join(format!("{}.part", e.filename));
    let have = std::fs::metadata(&part)
        .map(|m| m.len())
        .unwrap_or(0)
        .min(e.size);
    let mut req = crate::http()?.get(url);
    if have > 0 {
        req = req.header("range", format!("bytes={have}-"));
    }
    let res = req
        .send()
        .await
        .map_err(|err| io(format!("download: {err}")))?;
    let resumed = res.status().as_u16() == 206;
    if !res.status().is_success() {
        return Err(io(format!("download: HTTP {}", res.status())));
    }
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(&part)?;
    let mut got = if resumed { have } else { 0 };
    let mut body = res.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|err| io(format!("download: {err}")))?;
        got += chunk.len() as u64;
        if got > e.size {
            drop(std::fs::remove_file(&part));
            return Err(io(format!(
                "{} is larger than the manifest says",
                e.filename
            )));
        }
        out.write_all(&chunk)?;
        progress(got, e.size);
    }
    out.sync_all()?;
    drop(out);
    if got != e.size {
        return Err(io(format!(
            "{}: {got} of {} bytes (try again to resume)",
            e.filename, e.size
        )));
    }
    if sha256_of(&part)? != e.sha256 {
        drop(std::fs::remove_file(&part));
        return Err(io(format!(
            "{}: sha256 does not match the manifest",
            e.filename
        )));
    }
    std::fs::rename(&part, &dest)?;
    Ok(dest)
}
