//! The engine's proxy: the browser's only way out. It listens on loopback inside the engine's
//! cell and carries each connection to the Host's egress pipe (`LOG10_PROXY_PIPE`), where the
//! Host judges and resolves it. The egress speaks only `CONNECT host:port`; a plain-http request
//! in absolute form (`GET http://h/x`) is turned into a `CONNECT h:80` and sent on in origin
//! form with `Connection: close`, so one tunnel never carries a second host.

use std::io;
#[cfg(windows)]
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
#[cfg(windows)]
use tokio::net::TcpListener;
#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

const HEAD_MAX: usize = 16 * 1024;
/// ERROR_PIPE_BUSY: every pipe instance is in use; the Host makes the next one.
#[cfg(windows)]
const PIPE_BUSY: i32 = 231;

#[cfg(windows)]
/// Binds the listener and serves it on a thread of its own; returns the port.
pub fn start(pipe: String) -> io::Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = l.local_addr()?.port();
    l.set_nonblocking(true)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    std::thread::spawn(move || {
        rt.block_on(async move {
            let Ok(l) = TcpListener::from_std(l) else {
                return;
            };
            while let Ok((s, _)) = l.accept().await {
                let pipe = pipe.clone();
                tokio::spawn(async move { handle(s, &pipe).await.ok() });
            }
        });
    });
    Ok(port)
}

#[cfg(windows)]
async fn open(pipe: &str) -> io::Result<NamedPipeClient> {
    for _ in 0..500 {
        match ClientOptions::new().open(pipe) {
            Err(e) if e.raw_os_error() == Some(PIPE_BUSY) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            r => return r,
        }
    }
    Err(io::Error::other("the egress pipe stayed busy"))
}

/// The head (through the blank line) and the bytes read after it.
async fn read_head<S: AsyncRead + Unpin>(s: &mut S) -> io::Result<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        let n = s.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::Error::other("closed before the head"));
        }
        buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(p + 4);
            return Ok((String::from_utf8_lossy(&buf).into_owned(), rest));
        }
        if buf.len() > HEAD_MAX {
            return Err(io::Error::other("head too long"));
        }
    }
}

/// `GET http://h:p/x?q HTTP/1.1` → (`h:p`, the head in origin form with `Connection: close`).
pub fn origin_form(head: &str) -> Option<(String, String)> {
    let mut lines = head.split("\r\n");
    let mut words = lines.next()?.split(' ');
    let (method, target, version) = (words.next()?, words.next()?, words.next()?);
    let u = url::Url::parse(target).ok()?;
    if u.scheme() != "http" || !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    let host = match u.host()? {
        url::Host::Ipv6(a) => format!("[{a}]"),
        h => h.to_string(),
    };
    let authority = format!("{host}:{}", u.port_or_known_default()?);
    let path = match u.query() {
        Some(q) => format!("{}?{q}", u.path()),
        None => u.path().to_owned(),
    };
    let mut out = format!("{method} {path} {version}\r\n");
    for l in lines.filter(|l| !l.is_empty()) {
        let name = l.split(':').next().unwrap_or_default().to_ascii_lowercase();
        if !matches!(
            name.as_str(),
            "proxy-connection" | "connection" | "keep-alive"
        ) {
            out.push_str(l);
            out.push_str("\r\n");
        }
    }
    out.push_str("Connection: close\r\n\r\n");
    Some((authority, out))
}

async fn refuse<S: AsyncWrite + Unpin>(s: &mut S, status: &str) -> io::Result<()> {
    let m = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    s.write_all(m.as_bytes()).await
}

#[cfg(windows)]
async fn handle(mut c: tokio::net::TcpStream, pipe: &str) -> io::Result<()> {
    let (head, rest) = read_head(&mut c).await?;
    if head.starts_with("CONNECT ") {
        let mut p = open(pipe).await?;
        p.write_all(head.as_bytes()).await?;
        p.write_all(&rest).await?;
        tokio::io::copy_bidirectional(&mut c, &mut p).await?;
        return Ok(());
    }
    let Some((authority, origin)) = origin_form(&head) else {
        return refuse(&mut c, "400 Bad Request").await;
    };
    let mut p = open(pipe).await?;
    let connect = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    p.write_all(connect.as_bytes()).await?;
    let (answer, early) = read_head(&mut p).await?;
    if !answer.starts_with("HTTP/1.1 200") {
        // The egress's refusal (403 with the reason) goes back to the browser as is.
        c.write_all(answer.as_bytes()).await?;
        c.write_all(&early).await?;
        return Ok(());
    }
    p.write_all(origin.as_bytes()).await?;
    p.write_all(&rest).await?;
    c.write_all(&early).await?;
    tokio::io::copy_bidirectional(&mut c, &mut p).await?;
    Ok(())
}
