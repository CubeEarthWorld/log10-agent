//! Browser server: serves the embedded UI over HTTP on localhost and bridges `/ws` (RFC 6455
//! WebSocket) to the shared `Shell` and resident Host.
use crate::files::Writes;
use crate::gate::Gate;
use crate::link::{self, Out};
use crate::shell::Shell;
use crate::{assets, report, state};
use log10_ui::msg::{Link, ToPage};
use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::unbounded_channel;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Pure-Rust SHA-1 for RFC 6455 `Sec-WebSocket-Accept`.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, b) in chunk.as_chunks::<4>().0.iter().enumerate() {
            if let Some(slot) = w.get_mut(i) {
                *slot = u32::from_be_bytes(*b);
            }
        }
        for i in 16..80 {
            let v = w.get(i - 3).copied().unwrap_or(0)
                ^ w.get(i - 8).copied().unwrap_or(0)
                ^ w.get(i - 14).copied().unwrap_or(0)
                ^ w.get(i - 16).copied().unwrap_or(0);
            if let Some(slot) = w.get_mut(i) {
                *slot = v.rotate_left(1);
            }
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        let bytes = word.to_be_bytes();
        if let Some(dst) = out.get_mut(i * 4..i * 4 + 4) {
            dst.copy_from_slice(&bytes);
        }
    }
    out
}

fn b64_encode(bytes: &[u8]) -> String {
    const ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk.first().copied().unwrap_or(0) as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        let idx = [
            ((n >> 18) & 63) as usize,
            ((n >> 12) & 63) as usize,
            ((n >> 6) & 63) as usize,
            (n & 63) as usize,
        ];
        out.push(ALPHA.get(idx[0]).copied().unwrap_or(b'=') as char);
        out.push(ALPHA.get(idx[1]).copied().unwrap_or(b'=') as char);
        out.push(if chunk.len() > 1 {
            ALPHA.get(idx[2]).copied().unwrap_or(b'=') as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHA.get(idx[3]).copied().unwrap_or(b'=') as char
        } else {
            '='
        });
    }
    out
}

fn ws_accept(key: &str) -> String {
    let mut combined = String::with_capacity(key.len() + WS_GUID.len());
    combined.push_str(key.trim());
    combined.push_str(WS_GUID);
    b64_encode(&sha1(combined.as_bytes()))
}

/// Browsers always send `Origin`; a page from elsewhere must not use the socket.
fn same_origin(host: Option<&str>, origin: Option<&str>) -> bool {
    match origin {
        None => true,
        Some(o) => host == o.strip_prefix("http://"),
    }
}

enum WsFrame {
    Text(String),
    Ping(Vec<u8>),
    Close,
    Other,
}

async fn read_ws_frame<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<WsFrame> {
    let mut hdr = [0u8; 2];
    r.read_exact(&mut hdr).await?;
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    let mut len = u64::from(hdr[1] & 0x7F);
    if len == 126 {
        let mut b = [0u8; 2];
        r.read_exact(&mut b).await?;
        len = u64::from(u16::from_be_bytes(b));
    } else if len == 127 {
        let mut b = [0u8; 8];
        r.read_exact(&mut b).await?;
        len = u64::from_be_bytes(b);
    }
    if len > 4 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut mask = [0u8; 4];
    if masked {
        r.read_exact(&mut mask).await?;
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload).await?;
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask.get(i % 4).copied().unwrap_or(0);
        }
    }
    Ok(match opcode {
        0x1 => WsFrame::Text(String::from_utf8_lossy(&payload).into_owned()),
        0x8 => WsFrame::Close,
        0x9 => WsFrame::Ping(payload),
        _ => WsFrame::Other,
    })
}

async fn write_ws_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    opcode: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut hdr = Vec::with_capacity(10);
    hdr.push(0x80 | (opcode & 0x0F));
    let len = payload.len();
    if len < 126 {
        hdr.push(len as u8);
    } else if let Ok(l16) = u16::try_from(len) {
        hdr.push(126);
        hdr.extend_from_slice(&l16.to_be_bytes());
    } else {
        hdr.push(127);
        hdr.extend_from_slice(&(len as u64).to_be_bytes());
    }
    w.write_all(&hdr).await?;
    w.write_all(payload).await?;
    w.flush().await
}

async fn handle_conn(stream: TcpStream, home: PathBuf, explicit_home: bool, workspace: String) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
        return;
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/");

    let mut ws_key = None;
    let mut is_upgrade = false;
    let mut host = None;
    let mut origin = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            if k == "upgrade" && v.eq_ignore_ascii_case("websocket") {
                is_upgrade = true;
            } else if k == "sec-websocket-key" {
                ws_key = Some(v.to_owned());
            } else if k == "host" {
                host = Some(v.to_owned());
            } else if k == "origin" {
                origin = Some(v.to_owned());
            }
        }
    }

    if path == "/ws" && is_upgrade {
        // A page on another origin must not drive the agent through this browser's socket.
        if !same_origin(host.as_deref(), origin.as_deref()) {
            let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            drop(write_half.write_all(resp.as_bytes()).await);
            return;
        }
        let Some(key) = ws_key else {
            return;
        };
        let accept = ws_accept(&key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        if write_half.write_all(resp.as_bytes()).await.is_err() {
            return;
        }
        run_ws(reader, write_half, home, explicit_home, workspace).await;
        return;
    }

    let rel = path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    let user_css = home.join("theme.css");
    let body: Option<Vec<u8>> = if method == "GET" {
        if rel == "user.css" {
            Some(
                std::fs::read(&user_css)
                    .ok()
                    .filter(|b| b.len() <= 256 * 1024)
                    .unwrap_or_default(),
            )
        } else {
            assets::get(rel).map(|b| b.to_vec())
        }
    } else {
        None
    };

    let (status, mime, bytes) = match body {
        Some(b) => ("200 OK", assets::mime(rel), b),
        None => (
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"Not found".to_vec(),
        ),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nContent-Security-Policy: {}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        bytes.len(),
        assets::CSP
    );
    drop(write_half.write_all(head.as_bytes()).await);
    drop(write_half.write_all(&bytes).await);
    drop(write_half.flush().await);
}

async fn run_ws<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    mut reader: R,
    mut write_half: W,
    home: PathBuf,
    explicit_home: bool,
    workspace: String,
) {
    let (link_tx, mut link_rx) = unbounded_channel::<Out>();
    let Ok(host) = link::start(home.clone(), explicit_home, move |out| {
        link_tx.send(out).ok();
    }) else {
        return;
    };
    let (models_tx, mut models_rx) = unbounded_channel::<ToPage>();
    let models_tx_clone = models_tx.clone();
    let Ok(models) = crate::models::start(home.clone(), move |msg| {
        models_tx_clone.send(msg).ok();
    }) else {
        return;
    };
    let async_tx: Option<Arc<dyn Fn(ToPage) + Send + Sync>> = Some(Arc::new(move |msg| {
        models_tx.send(msg).ok();
    }));

    let state_path = state::path(&home);
    let gui = state::load(&state_path);
    let mut shell = Shell {
        queue: VecDeque::new(),
        in_flight: 0,
        ready: false,
        link: Link::Connecting,
        gate: Gate::default(),
        nonces: 0,
        answers: 0,
        host,
        models,
        async_tx,
        gui,
        state_path,
        workspace,
        home,
        writes: Writes::default(),
        alert: false,
    };

    loop {
        let mut to_send = Vec::new();
        shell.flush_with(|json| {
            to_send.push(json.to_owned());
            true
        });
        for msg in to_send {
            if write_ws_frame(&mut write_half, 0x1, msg.as_bytes())
                .await
                .is_err()
            {
                return;
            }
        }

        tokio::select! {
            frame = read_ws_frame(&mut reader) => match frame {
                Ok(WsFrame::Text(text)) => shell.page(&text, Instant::now()),
                Ok(WsFrame::Ping(p)) => {
                    if write_ws_frame(&mut write_half, 0xA, &p).await.is_err() {
                        break;
                    }
                }
                Ok(WsFrame::Close) | Err(_) => break,
                Ok(WsFrame::Other) => {}
            },
            Some(out) = link_rx.recv() => {
                shell.host_event(out, Instant::now());
            }
            Some(msg) = models_rx.recv() => {
                shell.push(msg);
            }
        }
    }
}

pub(crate) fn run(home: PathBuf, explicit_home: bool, port: u16) -> Result<(), String> {
    std::fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    let workspace = std::env::current_dir()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    tokio::task::LocalSet::new().block_on(&rt, async move {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| format!("bind 127.0.0.1:{port}: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let url = format!("http://{addr}/");
        writeln!(std::io::stdout(), "log10 GUI (browser): {url}").ok();
        std::io::stdout().flush().ok();
        // Also write port file in home so tools/scripts can discover it if stdout is detached.
        write_url_file(&home, &url);
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let h = home.clone();
                    let ws = workspace.clone();
                    tokio::task::spawn_local(handle_conn(stream, h, explicit_home, ws));
                }
                Err(e) => report(&format!("accept: {e}")),
            }
        }
    })
}

fn write_url_file(home: &Path, url: &str) {
    drop(std::fs::write(home.join("gui-web.url"), url));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_accept_matches_spec_vector() {
        assert_eq!(
            ws_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn the_websocket_refuses_another_origin() {
        assert!(same_origin(Some("127.0.0.1:10100"), None));
        assert!(same_origin(
            Some("127.0.0.1:10100"),
            Some("http://127.0.0.1:10100")
        ));
        assert!(!same_origin(
            Some("127.0.0.1:10100"),
            Some("https://evil.example")
        ));
        assert!(!same_origin(None, Some("http://evil.example")));
    }
}
