//! The TUI's side of the host socket: JSON lines, a Hello first. `recv` keeps its partial line
//! in `buf`, so it can sit in a `select!` and be dropped without losing bytes (`read_until` is
//! cancel-safe; `transport::Connection::recv` is not).

use log10_host::transport::{self, DISCOVERY, Discovery, VERSION};
use log10_proto::{Command, Envelope, Event};
use std::path::Path;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

trait Io: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> Io for T {}

pub struct Client {
    rd: BufReader<Box<dyn Io>>,
    buf: Vec<u8>,
}

#[cfg(windows)]
async fn open(name: &str) -> std::io::Result<Box<dyn Io>> {
    use tokio::net::windows::named_pipe::ClientOptions;
    const PIPE_BUSY: i32 = 231;
    let mut tries = 0;
    loop {
        match ClientOptions::new().open(name) {
            Ok(p) => return Ok(Box::new(p)),
            // The server makes the next pipe instance right after each connect.
            Err(e) if e.raw_os_error() == Some(PIPE_BUSY) && tries < 50 => tries += 1,
            Err(e) => return Err(e),
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[cfg(unix)]
async fn open(name: &str) -> std::io::Result<Box<dyn Io>> {
    Ok(Box::new(tokio::net::UnixStream::connect(name).await?))
}

impl Client {
    /// The Host whose discovery file is in `dir`; `None` when nobody serves there (a stale file
    /// is removed unless a newer Host replaced it). A refused Hello is an error.
    pub async fn connect(dir: &Path) -> Result<Option<Self>, String> {
        let Some(d) = transport::discover(dir) else {
            return Ok(None);
        };
        let io = match open(&d.name).await {
            Ok(io) => io,
            // A live Host that stays busy: its file stays, and no second Host is started.
            Err(e) if transport::busy(&e) => return Err(format!("the host is busy: {e}")),
            Err(_) => {
                if transport::discover(dir).as_ref() == Some(&d) {
                    std::fs::remove_file(dir.join(DISCOVERY)).ok();
                }
                return Ok(None);
            }
        };
        let c = Self {
            rd: BufReader::new(io),
            buf: Vec::new(),
        };
        c.hello(d).await.map(Some)
    }

    async fn hello(mut self, d: Discovery) -> Result<Self, String> {
        let cmd = Command::Hello {
            version: VERSION.into(),
            token: d.token,
        };
        self.send(&Envelope { id: 0, cmd }).await?;
        match self.recv().await? {
            Some(Event::Reply { id: 0, result }) => result.map(|()| self),
            _ => Err("the host did not answer hello".into()),
        }
    }

    pub async fn send(&mut self, env: &Envelope) -> Result<(), String> {
        let mut b = serde_json::to_vec(env).map_err(|e| e.to_string())?;
        b.push(b'\n');
        let w = self.rd.get_mut();
        w.write_all(&b).await.map_err(|e| e.to_string())?;
        w.flush().await.map_err(|e| e.to_string())
    }

    /// The next event; `None` when the Host closed the connection.
    pub async fn recv(&mut self) -> Result<Option<Event>, String> {
        let n = self
            .rd
            .read_until(b'\n', &mut self.buf)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 && self.buf.is_empty() {
            return Ok(None);
        }
        let line = std::mem::take(&mut self.buf);
        serde_json::from_slice(&line)
            .map(Some)
            .map_err(|e| e.to_string())
    }
}
