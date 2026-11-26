//! Retry with backoff, and the app-supplied timer it sleeps on. Portable: no runtime needed.

use crate::error::{Error, ModelError};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_ATTEMPTS: u32 = 3;
const WAIT_CAP: Duration = Duration::from_secs(120);

/// The host's timer: resolves after the given duration. A host without tokio's timer (wasm, an app
/// that polls the session itself) supplies its own.
pub type Sleep = Rc<dyn Fn(Duration) -> LocalBoxFuture<'static, ()>>;

/// `Sleep` on tokio's timer (needs a tokio runtime with time enabled).
pub fn tokio_sleep() -> Sleep {
    Rc::new(|d| Box::pin(tokio::time::sleep(d)))
}

/// `f`, or `None` if `d` passes first.
pub async fn within<F: Future>(sleep: &Sleep, d: Duration, f: F) -> Option<F::Output> {
    tokio::select! {
        o = f => Some(o),
        () = sleep(d) => None,
    }
}

/// HTTP status -> retry class. `now` is only used for an HTTP-date `Retry-After`.
pub fn classify(status: u16, retry_after: Option<&str>, now: SystemTime, body: &str) -> ModelError {
    let mut snippet: String = body.chars().take(300).collect();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body)
        && let Some(raw) = v
            .pointer("/error/metadata/raw")
            .and_then(serde_json::Value::as_str)
        && !raw.trim().is_empty()
        && !snippet.contains(raw)
    {
        let cut: String = raw.chars().take(200).collect();
        snippet.push_str(&format!(" [raw: {cut}]"));
    }
    let after = retry_after.and_then(|v| parse_retry_after(v, now));
    match status {
        429 | 503 | 529 => ModelError::RateLimited { retry_after: after },
        // 408 and every 5xx but "not implemented" / "version not supported" are transient
        // (gateways answer 520-524 for a failed origin).
        408 | 500 | 502 | 504 | 506..=599 => {
            ModelError::Retryable(format!("http {status}: {snippet}"))
        }
        400 | 413 | 422 if is_context_length(body) => ModelError::ContextLength(snippet),
        _ => ModelError::Fatal(format!("http {status}: {snippet}")),
    }
}

/// Provider wording for "the prompt does not fit" (Anthropic, OpenAI, DeepSeek and compatibles).
pub(super) fn is_context_length(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    [
        "context_length",
        "context length",
        "context window",
        "prompt is too long",
        "maximum context",
        "too many tokens",
    ]
    .iter()
    .any(|k| t.contains(k))
        || (t.contains("exceed") && t.contains("token"))
}

/// `Retry-After`: delta-seconds or an IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`).
pub fn parse_retry_after(v: &str, now: SystemTime) -> Option<Duration> {
    let v = v.trim();
    if let Ok(s) = v.parse::<u64>() {
        return Some(Duration::from_secs(s));
    }
    let mut it = v.split_whitespace().skip(1);
    let day: i64 = it.next()?.parse().ok()?;
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mon = it.next()?;
    let month = i64::try_from(months.iter().position(|m| *m == mon)?).ok()? + 1;
    let year: i64 = it.next()?.parse().ok()?;
    let mut hms = it.next()?.split(':').map(|x| x.parse::<i64>());
    let (h, m, s) = (hms.next()?.ok()?, hms.next()?.ok()?, hms.next()?.ok()?);
    // days since 1970-01-01 (civil-from-days inverse)
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let at = days * 86_400 + h * 3600 + m * 60 + s;
    let now = i64::try_from(now.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()?;
    Some(Duration::from_secs(u64::try_from(at - now).unwrap_or(0)))
}

/// How long to wait before retry `attempt` (0-based) of `err`, or `None` to give up. Jitter comes
/// from `seed` (no global RNG); `waited` is the total slept so far.
pub fn backoff(attempt: u32, seed: u64, err: &ModelError, waited: Duration) -> Option<Duration> {
    let delay = match err {
        ModelError::Fatal(_) | ModelError::ContextLength(_) => return None,
        ModelError::RateLimited {
            retry_after: Some(d),
        } => *d,
        _ => {
            let mut z = seed.wrapping_add(u64::from(attempt).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            let jitter = Duration::from_millis((z ^ (z >> 31)) % 500);
            Duration::from_secs(1u64 << attempt.min(6)) + jitter
        }
    };
    (waited + delay <= WAIT_CAP).then_some(delay)
}

/// Runs `op` up to 3 times, sleeping per `backoff`; only `ModelError` failures are retried.
pub async fn with_retry<T, F, Fut>(seed: u64, sleep: &Sleep, mut op: F) -> Result<T, Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, Error>>,
{
    let (mut attempt, mut waited) = (0, Duration::ZERO);
    loop {
        match op().await {
            Err(Error::Model(e)) if attempt + 1 < MAX_ATTEMPTS => {
                let Some(d) = backoff(attempt, seed, &e, waited) else {
                    return Err(Error::Model(e));
                };
                sleep(d).await;
                waited += d;
                attempt += 1;
            }
            r => return r,
        }
    }
}
