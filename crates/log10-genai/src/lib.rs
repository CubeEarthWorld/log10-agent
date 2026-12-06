//! log10 on [genai](https://crates.io/crates/genai) 0.7.6 (extensions §6.1).
//!
//! Without the `host` feature only the Host-free parts build (proto, kernel and genai), as
//! zenist_todo uses them (§8.1). With it: `GenaiEmbed`, `GenaiModel`, and `local::LocalEngine`.

pub mod catalog;
pub mod convert;
pub mod providers;
pub mod space;

#[cfg(feature = "host")]
pub mod chat;
#[cfg(feature = "host")]
pub mod embed;
#[cfg(feature = "host")]
pub mod local;

#[cfg(feature = "host")]
pub use chat::GenaiModel;
#[cfg(feature = "host")]
pub use embed::{Connection, GenaiEmbed};
/// [`Connection::adapter`]'s type, so a caller needs no genai of its own.
#[cfg(feature = "host")]
pub use genai::adapter::AdapterKind;

#[cfg(feature = "host")]
use log10_host::{Error, ModelError};

/// Our reqwest client: rustls with the Host's provider (RustCrypto, webpki roots), so no TLS
/// stack comes in through genai or reqwest.
#[cfg(feature = "host")]
fn http() -> Result<reqwest::Client, Error> {
    let tls = (*log10_host::model::client_config()?).clone();
    reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| Error::Config(format!("http client: {e}")))
}

#[cfg(feature = "host")]
fn client() -> Result<genai::Client, Error> {
    genai::Client::builder()
        .with_reqwest(http()?)
        .build()
        .map_err(|e| Error::Config(format!("genai client: {e}")))
}

/// genai joins paths onto its endpoint, which must end in `/` or it drops the last segment.
#[cfg(feature = "host")]
fn endpoint(base_url: &str) -> String {
    format!("{}/", base_url.trim_end_matches('/'))
}

/// A genai failure in the Host's classes: an HTTP status is classified as the own wire does
/// (`retry-after` included); no response (connect, reset) is retryable; anything else (a body
/// that does not parse) is fatal. The key is cut out of the message, as the provider may echo it.
#[cfg(feature = "host")]
fn model_error(err: &genai::Error, key: &str) -> Error {
    let msg = log10_host::model::redact(err.to_string().as_bytes(), key.as_bytes());
    let e = match (err.status(), err) {
        (Some(status), _) => {
            let after = err
                .headers()
                .and_then(|h| h.get("retry-after"))
                .and_then(|v| v.to_str().ok());
            log10_host::model::classify(status.as_u16(), after, std::time::SystemTime::now(), &msg)
        }
        (
            None,
            genai::Error::WebModelCall {
                webc_error: genai::webc::Error::Reqwest(_),
                ..
            },
        ) => ModelError::Retryable(msg),
        _ => ModelError::Fatal(msg),
    };
    Error::Model(e)
}

#[cfg(all(test, feature = "host"))]
mod gates;
#[cfg(all(test, feature = "host"))]
mod tests;
