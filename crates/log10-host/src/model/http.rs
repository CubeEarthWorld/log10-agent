//! HTTP/1.1 transport, error classification and the retry helper.

use super::{Decoder, Format, Item, Provider, classify};
use crate::error::{Error, ModelError};
use bytes::Bytes;
use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST, USER_AGENT};
use http::{HeaderName, HeaderValue};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

const CONNECT: Duration = Duration::from_secs(30);
const HEADERS: Duration = Duration::from_secs(120);
/// Longest silence tolerated between two chunks of a stream.
const IDLE: Duration = Duration::from_secs(120);

fn retryable(m: impl std::fmt::Display) -> Error {
    Error::Model(ModelError::Retryable(m.to_string()))
}

fn fatal(m: impl Into<String>) -> Error {
    Error::Model(ModelError::Fatal(m.into()))
}

/// The one place the rustls provider is chosen (RustCrypto: no ring/aws-lc/openssl). Reusable by
/// any other TLS client in the host.
pub fn client_config() -> Result<Arc<rustls::ClientConfig>, Error> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| fatal(format!("tls: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

struct Target {
    tls: bool,
    host: String,
    port: u16,
    path: String,
}

fn target(p: &Provider) -> Result<Target, Error> {
    let (tls, rest) = if let Some(r) = p.base_url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = p.base_url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(fatal("base_url must start with http:// or https://"));
    };
    let (auth, prefix) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = match auth.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().map_err(|_| fatal("bad port in base_url"))?),
        None => (auth, if tls { 443 } else { 80 }),
    };
    // The key goes in a header: in clear text only to this machine.
    let loopback = host == "localhost"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|a| a.is_loopback());
    if !tls && !loopback {
        return Err(fatal(
            "base_url must use https:// (http:// only for localhost or 127.x.x.x)",
        ));
    }
    let endpoint = match p.format {
        Format::Anthropic => "messages",
        Format::Chat => "chat/completions",
        Format::Responses => "responses",
    };
    let prefix = prefix.trim_matches('/');
    let sep = if prefix.is_empty() { "" } else { "/" };
    Ok(Target {
        tls,
        host: host.into(),
        port,
        path: format!("/{prefix}{sep}{endpoint}"),
    })
}

/// Sends `body` and returns once the first event arrived (or the attempt failed before it).
pub(super) async fn open(
    p: &Provider,
    tls: &Arc<rustls::ClientConfig>,
    body: Vec<u8>,
) -> Result<mpsc::Receiver<Item>, Error> {
    let t = target(p)?;
    let tcp = timeout(CONNECT, TcpStream::connect((t.host.as_str(), t.port)))
        .await
        .map_err(|_| retryable("connect timed out"))?
        .map_err(|e| retryable(format!("connect: {e}")))?;
    if t.tls {
        let name = rustls::pki_types::ServerName::try_from(t.host.clone())
            .map_err(|_| fatal("invalid host name"))?;
        let s = TlsConnector::from(tls.clone())
            .connect(name, tcp)
            .await
            .map_err(|e| retryable(format!("tls handshake: {e}")))?;
        exchange(s, p, &t, body).await
    } else {
        exchange(tcp, p, &t, body).await
    }
}

fn request(p: &Provider, t: &Target, body: Vec<u8>) -> Result<http::Request<Full<Bytes>>, Error> {
    let mut b = http::Request::builder()
        .method("POST")
        .uri(t.path.as_str())
        .header(HOST, format!("{}:{}", t.host, t.port))
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "text/event-stream")
        .header(USER_AGENT, "log10");
    if !p.api_key.is_empty() {
        let (name, value) = match p.format {
            Format::Anthropic => (HeaderName::from_static("x-api-key"), p.api_key.clone()),
            _ => (AUTHORIZATION, format!("Bearer {}", p.api_key)),
        };
        let mut v =
            HeaderValue::from_str(&value).map_err(|_| fatal("api key is not a valid header"))?;
        v.set_sensitive(true);
        b = b.header(name, v);
    }
    if p.format == Format::Anthropic {
        b = b.header("anthropic-version", "2023-06-01");
    }
    b.body(Full::new(Bytes::from(body)))
        .map_err(|e| fatal(format!("request: {e}")))
}

async fn exchange<I>(
    io: I,
    p: &Provider,
    t: &Target,
    body: Vec<u8>,
) -> Result<mpsc::Receiver<Item>, Error>
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let req = request(p, t, body)?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| retryable(format!("http handshake: {e}")))?;
    tokio::spawn(async move { drop(conn.await) });
    let resp = timeout(HEADERS, sender.send_request(req))
        .await
        .map_err(|_| retryable("timed out waiting for response headers"))?
        .map_err(|e| retryable(format!("send: {e}")))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        let retry_after = resp
            .headers()
            .get(http::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut text = Vec::new();
        let mut body = resp.into_body();
        while text.len() < 4096 {
            match timeout(IDLE, body.frame()).await {
                Ok(Some(Ok(f))) => text.extend(f.into_data().unwrap_or_default()),
                _ => break,
            }
        }
        let msg = redact(&text, p.api_key.as_bytes());
        return Err(classify(status, retry_after.as_deref(), SystemTime::now(), &msg).into());
    }
    let (tx, rx) = mpsc::channel(64);
    let (first_tx, first_rx) = oneshot::channel();
    tokio::spawn(pump(resp.into_body(), p.format, tx, first_tx));
    match first_rx.await {
        Ok(Ok(())) => Ok(rx),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(retryable("stream closed before the first event")),
    }
}

/// `body` as text with every run that holds 8 or more consecutive bytes of `key` (all of a
/// shorter key) replaced by `[redacted]`: a provider may echo the key, or part of it, back.
pub(super) fn redact(body: &[u8], key: &[u8]) -> String {
    let n = key.len().min(8);
    if n == 0 {
        return String::from_utf8_lossy(body).into_owned();
    }
    let parts: std::collections::HashSet<&[u8]> = key.windows(n).collect();
    let mut hide = vec![false; body.len()];
    for (i, w) in body.windows(n).enumerate() {
        if parts.contains(w) {
            hide.iter_mut().skip(i).take(n).for_each(|h| *h = true);
        }
    }
    let mut out = Vec::with_capacity(body.len());
    let mut was = false;
    for (b, h) in body.iter().zip(&hide) {
        match (*h, was) {
            (true, false) => out.extend_from_slice(b"[redacted]"),
            (true, true) => {}
            (false, _) => out.push(*b),
        }
        was = *h;
    }
    String::from_utf8_lossy(&out).into_owned()
}

type First = Option<oneshot::Sender<Result<(), ModelError>>>;

/// Delivers one item; the first outcome also answers `send`. False = stop pumping.
async fn emit(tx: &mpsc::Sender<Item>, first: &mut First, item: Item) -> bool {
    match (item, first.take()) {
        (Ok(ev), f) => {
            let sent = tx.send(Ok(ev)).await.is_ok();
            if let Some(f) = f {
                drop(f.send(Ok(())));
            }
            sent
        }
        (Err(e), Some(f)) => {
            drop(f.send(Err(e)));
            false
        }
        (Err(e), None) => {
            drop(tx.send(Err(e)).await);
            false
        }
    }
}

async fn pump(
    mut body: hyper::body::Incoming,
    format: Format,
    tx: mpsc::Sender<Item>,
    first: oneshot::Sender<Result<(), ModelError>>,
) {
    let mut first = Some(first);
    let mut dec = Decoder::new(format);
    loop {
        let (step, eof) = match timeout(IDLE, body.frame()).await {
            Err(_) => (
                Err(ModelError::Retryable("stream idle timeout".into())),
                false,
            ),
            Ok(Some(Ok(f))) => (f.into_data().map_or(Ok(vec![]), |d| dec.feed(&d)), false),
            Ok(Some(Err(e))) => (
                Err(ModelError::Retryable(format!("stream read: {e}"))),
                false,
            ),
            Ok(None) => (dec.finish(), true),
        };
        match step {
            Ok(events) => {
                for ev in events {
                    if !emit(&tx, &mut first, Ok(ev)).await {
                        return;
                    }
                }
                if eof || dec.is_done() {
                    return;
                }
            }
            Err(e) => {
                emit(&tx, &mut first, Err(e)).await;
                return;
            }
        }
    }
}
