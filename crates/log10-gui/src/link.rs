//! The pipe to the resident Host (design §3.2, §3.7). The shell finds `log10 serve` through
//! `home/host.json`, starts it (from this exe's folder, never PATH) when none runs, authenticates
//! with the launch token (the page never sees it), then relays JSON lines both ways. A lost Host is
//! retried with backoff; nothing here ends the window.
use log10_proto::{Command, Envelope, Event};
use log10_ui::msg::{Link, MESSAGE_LIMIT};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The wire version; the Host refuses a client of another version.
const VERSION: &str = log10_proto::PROTOCOL;
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a started Host may take to publish its discovery file.
const START_WAIT: Duration = Duration::from_secs(10);
/// A Host that failed to start is started again after this long.
const RESTART_AFTER: Duration = Duration::from_secs(30);

/// `home/host.json`, as `log10 serve` writes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Discovery {
    name: String,
    token: String,
    version: String,
}

pub(crate) enum Out {
    Link(Link),
    Event(Box<Event>),
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Starts the link thread; send command lines (one `Envelope` each) through the returned sender.
pub(crate) fn start(
    home: PathBuf,
    explicit_home: bool,
    sink: impl Fn(Out) + Send + 'static,
) -> Result<UnboundedSender<String>, String> {
    let (tx, rx) = unbounded_channel();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    std::thread::Builder::new()
        .name("log10-link".into())
        .spawn(move || rt.block_on(run(home, explicit_home, rx, sink)))
        .map_err(|e| e.to_string())?;
    Ok(tx)
}

async fn run(
    home: PathBuf,
    explicit_home: bool,
    mut rx: UnboundedReceiver<String>,
    sink: impl Fn(Out),
) {
    let mut backoff = Duration::from_millis(250);
    let mut launched: Option<Instant> = None;
    let mut was_down = false;
    loop {
        if !was_down {
            sink(Out::Link(Link::Connecting));
        }
        let reason = match connect(&home).await {
            Ok(io) => {
                backoff = Duration::from_millis(250);
                // Lines queued while down belong to the old connection; the page resubscribes.
                while rx.try_recv().is_ok() {}
                sink(Out::Link(Link::Up));
                pump(io, &mut rx, &sink).await
            }
            Err(Missing::Absent) => {
                if launched.is_none_or(|t| t.elapsed() >= RESTART_AFTER) {
                    launched = Some(Instant::now());
                    match launch(&home, explicit_home) {
                        Ok(()) => {
                            if appeared(&home).await {
                                continue;
                            }
                            serve_log(&home)
                        }
                        Err(e) => e,
                    }
                } else {
                    serve_log(&home)
                }
            }
            Err(Missing::Refused(e)) => e,
        };
        was_down = true;
        sink(Out::Link(Link::Down { reason }));
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(10));
    }
}

enum Missing {
    /// No Host runs (no discovery file, or nobody listens on it).
    Absent,
    Refused(String),
}

async fn connect(home: &Path) -> Result<BufReader<Box<dyn Io>>, Missing> {
    let path = home.join("host.json");
    let bytes = std::fs::read(&path).map_err(|_| Missing::Absent)?;
    let d: Discovery = serde_json::from_slice(&bytes).map_err(|_| Missing::Absent)?;
    // Probe the pipe before checking the version so a stale `host.json` from a dead older Host
    // is cleaned up and replaced instead of trapping the GUI in an infinite reconnect loop.
    // A busy pipe is a live Host taking another client: retry, never start a second Host.
    let io = open(&d.name).map_err(|e| {
        if e.raw_os_error() == Some(231) && cfg!(windows) {
            Missing::Refused("Host がビジー状態です".into())
        } else {
            if std::fs::read(&path).ok().as_deref() == Some(bytes.as_slice()) {
                std::fs::remove_file(&path).ok();
            }
            Missing::Absent
        }
    })?;
    if d.version != VERSION {
        return Err(Missing::Refused(format!(
            "Host (v{}) と画面 (v{VERSION}) のバージョンが一致しません",
            d.version
        )));
    }
    let mut io = BufReader::new(io);
    let hello = line(&Envelope {
        id: 0,
        cmd: Command::Hello {
            version: VERSION.into(),
            token: d.token,
        },
    })
    .map_err(Missing::Refused)?;
    let reply = async {
        io.get_mut().write_all(&hello).await?;
        let mut buf = Vec::new();
        loop {
            buf.clear();
            if io.read_until(b'\n', &mut buf).await? == 0 {
                return Ok::<_, std::io::Error>(Err("Host との接続が切断されました".to_owned()));
            }
            if let Ok(Event::Reply { id: 0, result }) = serde_json::from_slice(&buf) {
                return Ok(result);
            }
        }
    };
    match tokio::time::timeout(HELLO_TIMEOUT, reply).await {
        Ok(Ok(Ok(()))) => Ok(io),
        Ok(Ok(Err(e))) => Err(Missing::Refused(format!("Host に拒否されました: {e}"))),
        Ok(Err(e)) => Err(Missing::Refused(e.to_string())),
        Err(_) => Err(Missing::Refused("Host が応答しません".into())),
    }
}

#[cfg(windows)]
fn open(name: &str) -> std::io::Result<Box<dyn Io>> {
    Ok(Box::new(
        tokio::net::windows::named_pipe::ClientOptions::new().open(name)?,
    ))
}

#[cfg(unix)]
fn open(name: &str) -> std::io::Result<Box<dyn Io>> {
    let s = std::os::unix::net::UnixStream::connect(name)?;
    s.set_nonblocking(true)?;
    Ok(Box::new(tokio::net::UnixStream::from_std(s)?))
}

fn line<T: serde::Serialize>(v: &T) -> Result<Vec<u8>, String> {
    let mut b = serde_json::to_vec(v).map_err(|e| e.to_string())?;
    b.push(b'\n');
    Ok(b)
}

/// Relays until the connection ends; returns why. One task reads and writes (the two halves of a
/// split Windows pipe can block each other). `read_until` keeps a partial line in `buf` when the
/// other branch wins, so no byte is lost.
async fn pump(
    mut io: BufReader<Box<dyn Io>>,
    rx: &mut UnboundedReceiver<String>,
    sink: &impl Fn(Out),
) -> String {
    let mut buf = Vec::new();
    loop {
        tokio::select! {
            r = io.read_until(b'\n', &mut buf) => match r {
                Ok(0) => return "Host との接続が切断されました".into(),
                Err(e) => return e.to_string(),
                Ok(_) if buf.ends_with(b"\n") || buf.len() > MESSAGE_LIMIT => {
                    if buf.len() > MESSAGE_LIMIT {
                        return "Host からのメッセージが上限を超えました".into();
                    }
                    if let Ok(ev) = serde_json::from_slice::<Event>(&buf) {
                        sink(Out::Event(Box::new(ev)));
                    }
                    buf.clear();
                }
                Ok(_) => {}
            },
            out = rx.recv() => match out {
                Some(mut l) => {
                    l.push('\n');
                    if let Err(e) = io.get_mut().write_all(l.as_bytes()).await {
                        return e.to_string();
                    }
                }
                // The window is gone.
                None => return String::new(),
            },
        }
    }
}

/// `log10 serve` from this exe's folder, detached so it outlives the window (it is resident).
/// Its stderr goes to `home/serve.log`, which explains a failed start.
fn launch(home: &Path, explicit_home: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe
        .parent()
        .ok_or("この実行ファイルにフォルダがありません")?;
    let host = dir.join(format!("log10{}", std::env::consts::EXE_SUFFIX));
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    let log = std::fs::File::create(home.join("serve.log")).map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(&host);
    cmd.arg("serve");
    if explicit_home {
        cmd.arg("--home").arg(home);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP: no console, and not ended with the window.
        cmd.creation_flags(0x0800_0000 | 0x0000_0200);
    }
    cmd.spawn()
        .map(drop)
        .map_err(|e| format!("{} を起動できません: {e}", host.display()))
}

async fn appeared(home: &Path) -> bool {
    let until = Instant::now() + START_WAIT;
    while Instant::now() < until {
        if home.join("host.json").exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// The end of `serve.log`: why the Host did not start.
fn serve_log(home: &Path) -> String {
    let text = std::fs::read_to_string(home.join("serve.log")).unwrap_or_default();
    let text = text.trim();
    let tail: String = text
        .chars()
        .rev()
        .take(300)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if tail.is_empty() {
        "Host を起動できませんでした".into()
    } else {
        format!("Host を起動できませんでした: {tail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_discovery_file_the_host_writes_is_read() {
        // The shape `log10_host::transport::Discovery` serialises (it also has `pid`).
        let d: Discovery = serde_json::from_str(
            r#"{"name":"\\\\.\\pipe\\log10-ab","token":"t","version":"1","pid":7}"#,
        )
        .unwrap();
        assert_eq!(d.name, r"\\.\pipe\log10-ab");
        assert_eq!(d.version, "1");
    }

    #[test]
    fn a_failed_start_reports_the_end_of_its_log() {
        let home = std::env::temp_dir().join(format!("log10-gui-link-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(serve_log(&home), "Host を起動できませんでした");
        std::fs::write(
            home.join("serve.log"),
            "x".repeat(400) + "set LOG10_PROVIDER\n",
        )
        .unwrap();
        let r = serve_log(&home);
        assert!(r.ends_with("set LOG10_PROVIDER"));
        assert!(r.chars().count() < 340);
        std::fs::remove_dir_all(&home).ok();
    }
}
