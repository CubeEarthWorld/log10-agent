//! Browser server: serves the embedded UI over HTTP on localhost and bridges `/ws` (RFC 6455
//! WebSocket) to the shared `Shell` and resident Host.
//!
//! Who may use it: every request must name the exact authority of the launch URL as its `Host`, so
//! a name rebound to 127.0.0.1 reaches nothing. The WebSocket must also come from that origin, and
//! its first message must be the launch token, since a local process can write any header.
use crate::files::Writes;
use crate::gate::Gate;
use crate::link::{self, Out};
use crate::shell::Shell;
use crate::{assets, report, state};
use log10_ui::msg::{Link, ToPage};
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::unbounded_channel;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// How long a new WebSocket may take to send the launch token.
const TOKEN_WAIT: Duration = Duration::from_secs(5);
/// The longest frame read before the token is accepted, and after it.
const TOKEN_FRAME: u64 = 256;
const PAGE_FRAME: u64 = 4 * 1024 * 1024;
/// The close code of a refused token (boot.js then asks for the new URL instead of retrying).
const BAD_TOKEN: u16 = 4401;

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

/// What one launch serves.
struct Site {
    /// The authority of the launch URL, as browsers write it in `Host` and `Origin`.
    at: String,
    token: String,
}

impl Site {
    fn new(port: u16) -> Result<Self, String> {
        let mut b = [0u8; 32];
        rustls_rustcrypto::provider()
            .secure_random
            .fill(&mut b)
            .map_err(|_| "no random bytes for the launch token")?;
        Ok(Self {
            // Browsers leave out http's default port.
            at: match port {
                80 => "127.0.0.1".into(),
                p => format!("127.0.0.1:{p}"),
            },
            token: b.iter().map(|x| format!("{x:02x}")).collect(),
        })
    }

    /// The token is in the fragment: browsers never send it, so it is in no request or `Referer`.
    fn url(&self) -> String {
        format!("http://{}/#{}", self.at, self.token)
    }

    fn host(&self, host: Option<&str>) -> bool {
        host == Some(&self.at)
    }

    fn origin(&self, origin: Option<&str>) -> bool {
        origin.and_then(|o| o.strip_prefix("http://")) == Some(&self.at)
    }
}

/// Compares two secrets without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

enum WsFrame {
    Text(String),
    Ping(Vec<u8>),
    Close,
    Other,
}

async fn read_http_line<R: AsyncRead + Unpin>(
    r: &mut BufReader<R>,
    buf: &mut String,
) -> std::io::Result<usize> {
    const MAX_HTTP_LINE: usize = 8 * 1024;
    buf.clear();
    let n = (&mut *r)
        .take(MAX_HTTP_LINE as u64 + 1)
        .read_line(buf)
        .await?;
    if n > MAX_HTTP_LINE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "http line too long",
        ));
    }
    Ok(n)
}

async fn read_ws_frame<R: AsyncRead + Unpin>(r: &mut R, limit: u64) -> std::io::Result<WsFrame> {
    let mut text_buf: Option<Vec<u8>> = None;
    loop {
        let mut hdr = [0u8; 2];
        r.read_exact(&mut hdr).await?;
        let fin = (hdr[0] & 0x80) != 0;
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
        let acc_len = text_buf.as_ref().map_or(0u64, |v| v.len() as u64);
        if len > limit || acc_len.saturating_add(len) > limit {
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
        match opcode {
            0x8 => return Ok(WsFrame::Close),
            0x9 => return Ok(WsFrame::Ping(payload)),
            0x1 if fin && text_buf.is_none() => {
                return Ok(WsFrame::Text(
                    String::from_utf8_lossy(&payload).into_owned(),
                ));
            }
            0x1 if !fin && text_buf.is_none() => {
                text_buf = Some(payload);
            }
            0x0 => {
                if let Some(buf) = &mut text_buf {
                    buf.extend_from_slice(&payload);
                    if fin {
                        let done = text_buf.take().unwrap_or_default();
                        return Ok(WsFrame::Text(String::from_utf8_lossy(&done).into_owned()));
                    }
                } else {
                    return Ok(WsFrame::Other);
                }
            }
            _ => {
                if text_buf.is_none() {
                    return Ok(WsFrame::Other);
                }
            }
        }
    }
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

async fn handle_conn(
    stream: TcpStream,
    site: Rc<Site>,
    home: PathBuf,
    explicit_home: bool,
    workspace: String,
) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut req_line = String::new();
    if read_http_line(&mut reader, &mut req_line)
        .await
        .unwrap_or(0)
        == 0
    {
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
    let mut line = String::new();
    let mut headers = 0usize;
    loop {
        if headers >= 64 || read_http_line(&mut reader, &mut line).await.unwrap_or(0) == 0 {
            return;
        }
        headers += 1;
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
        // Browsers always send `Origin`; a page on another origin must not drive the agent.
        if !site.host(host.as_deref()) || !site.origin(origin.as_deref()) {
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
        // Nothing else is read or started before the first message proves to be the token.
        let first = tokio::time::timeout(TOKEN_WAIT, read_ws_frame(&mut reader, TOKEN_FRAME));
        match first.await {
            Ok(Ok(WsFrame::Text(t))) if same(&t, &site.token) => {
                run_ws(reader, write_half, home, explicit_home, workspace).await;
            }
            Ok(Ok(_)) => {
                drop(write_ws_frame(&mut write_half, 0x8, &BAD_TOKEN.to_be_bytes()).await);
                // Unread bytes would turn the close into a reset, and the page would miss its code.
                let (mut rest, mut sink) = (reader.take(PAGE_FRAME), tokio::io::sink());
                let drain = tokio::io::copy(&mut rest, &mut sink);
                drop(tokio::time::timeout(Duration::from_secs(1), drain).await);
            }
            // Too late, broken or too long: just closed, so a page that was only slow retries.
            Ok(Err(_)) | Err(_) => {}
        }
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

    let text = "text/plain; charset=utf-8";
    let (status, mime, bytes) = match body {
        _ if !site.host(host.as_deref()) => {
            let only = format!("This address is not served; open http://{}/", site.at);
            ("403 Forbidden", text, only.into_bytes())
        }
        Some(b) => ("200 OK", assets::mime(rel), b),
        None => ("404 Not Found", text, b"Not found".to_vec()),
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
        quiet: Default::default(),
        async_tx,
        gui,
        state_path,
        workspace,
        artifacts: crate::artifacts::Artifacts::source_only(home.clone()),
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
            frame = read_ws_frame(&mut reader, PAGE_FRAME) => match frame {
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
        let site = Rc::new(Site::new(addr.port())?);
        let url = site.url();
        writeln!(std::io::stdout(), "log10 GUI (browser): {url}").ok();
        std::io::stdout().flush().ok();
        // The same URL for when stdout is detached (a Windows start has no console). It holds the
        // launch token, so it is written like the Host's own discovery file: for this user only.
        if let Err(e) = state::write_atomic(&home.join("gui-web.url"), url.as_bytes()) {
            report(&format!("gui-web.url: {e}"));
        }
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let h = home.clone();
                    let ws = workspace.clone();
                    let site = Rc::clone(&site);
                    tokio::task::spawn_local(handle_conn(stream, site, h, explicit_home, ws));
                }
                Err(e) => report(&format!("accept: {e}")),
            }
        }
    })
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

    // Who is refused, end to end: tests/web.rs.
    #[test]
    fn the_authority_is_the_launch_urls_as_browsers_write_it() {
        let s = Site::new(10100).unwrap();
        assert_eq!(s.url(), format!("http://127.0.0.1:10100/#{}", s.token));
        assert!(s.host(Some("127.0.0.1:10100")) && !s.host(Some("127.0.0.1")));
        assert!(s.origin(Some("http://127.0.0.1:10100")) && !s.origin(None));
        let s = Site::new(80).unwrap();
        assert!(s.host(Some("127.0.0.1")) && s.origin(Some("http://127.0.0.1")));
        assert!(!s.host(None) && !s.origin(Some("127.0.0.1")));
    }

    #[test]
    fn secrets_compare_whole() {
        assert!(same("ab", "ab"));
        assert!(!same("ab", "aa") && !same("ab", "bb") && !same("ab", "abc") && !same("ab", ""));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn fragmented_ws_text_frame_is_reassembled_and_oversized_rejected() {
        // Two unmasked fragments: "hel" (FIN=0, opcode=1) + "lo" (FIN=1, opcode=0).
        let mut wire = Vec::new();
        wire.extend_from_slice(&[0x01, 3]);
        wire.extend_from_slice(b"hel");
        wire.extend_from_slice(&[0x80, 2]);
        wire.extend_from_slice(b"lo");
        let mut cursor = std::io::Cursor::new(wire);
        let frame = read_ws_frame(&mut cursor, 16).await.unwrap();
        assert!(matches!(frame, WsFrame::Text(ref s) if s == "hello"));

        // Fragmented total exceeding limit is rejected.
        let mut big = Vec::new();
        big.extend_from_slice(&[0x01, 4]);
        big.extend_from_slice(b"abcd");
        big.extend_from_slice(&[0x80, 4]);
        big.extend_from_slice(b"efgh");
        let mut cursor = std::io::Cursor::new(big);
        assert!(read_ws_frame(&mut cursor, 6).await.is_err());

        // Oversized HTTP line (> 8 KiB) is rejected.
        let huge = vec![b'a'; 9000];
        let mut rd = BufReader::new(std::io::Cursor::new(huge));
        let mut line = String::new();
        assert!(read_http_line(&mut rd, &mut line).await.is_err());
    }
}
