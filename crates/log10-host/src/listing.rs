//! A connection's model list, asked of its server (moved from the GUI shell, which no longer
//! reads keys: extensions.md §5.1). Pure HTTP and parsing; the key comes from the caller.

use crate::config::{Connection, NO_KEY, format_of};
use crate::db::CatalogModel;
use bytes::Bytes;
use http::header::{AUTHORIZATION, HOST, USER_AGENT};
use http::{HeaderName, HeaderValue};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

const CONNECT_REMOTE: Duration = Duration::from_secs(8);
const CONNECT_LOCAL: Duration = Duration::from_secs(2);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
const BODY_LIMIT: usize = 8 * 1024 * 1024;
const ERROR_SNIPPET: usize = 4096;

/// The models of `row`, asked with `key` (`None`: none stored). Errors never hold the key.
pub async fn models(row: &Connection, key: Option<&str>) -> Result<Vec<CatalogModel>, String> {
    if row.base_url.trim().is_empty() {
        return Err("接続先 URL が未設定です".into());
    }
    let format = format_of(&row.adapter).unwrap_or("chat");
    let target = parse_target(format, &row.base_url, None)?;
    let needs_key = row.key != NO_KEY && !is_public_catalog(&target.host);
    if key.is_none() && needs_key && !is_loopback_host(&target.host) {
        return Err("API キーが未設定です".into());
    }
    let tls = crate::model::client_config().map_err(|e| e.to_string())?;
    query_provider(&target, format, &row.base_url, key.unwrap_or(""), &tls).await
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    h.eq_ignore_ascii_case("localhost")
        || h == "::1"
        || h.parse::<std::net::Ipv4Addr>()
            .is_ok_and(|a| a.is_loopback())
}

fn is_public_catalog(host: &str) -> bool {
    host.eq_ignore_ascii_case("openrouter.ai") || host.eq_ignore_ascii_case("opencode.ai")
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    tls: bool,
    host: String,
    connect_host: String,
    port: u16,
    path: String,
    host_header: String,
}

fn parse_target(format: &str, base_url: &str, custom_path: Option<&str>) -> Result<Target, String> {
    let trimmed = base_url.trim();
    let (tls, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("URL は https:// または http:// で始めてください".into());
    };
    let (auth, prefix) = rest.split_once('/').unwrap_or((rest, ""));
    let (raw_host, port) = if let Some(bracketed) = auth.strip_prefix('[') {
        if let Some((inside, after)) = bracketed.split_once(']') {
            let p = match after.strip_prefix(':') {
                Some(ps) => ps
                    .parse()
                    .map_err(|_| "URL のポート番号が不正です".to_owned())?,
                None => {
                    if tls {
                        443
                    } else {
                        80
                    }
                }
            };
            (format!("[{inside}]"), p)
        } else {
            return Err("URL のホストが不正です".into());
        }
    } else if let Some((h, p)) = auth.rsplit_once(':') {
        let port = p
            .parse()
            .map_err(|_| "URL のポート番号が不正です".to_owned())?;
        (h.to_owned(), port)
    } else {
        (auth.to_owned(), if tls { 443 } else { 80 })
    };
    let connect_host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    if connect_host.is_empty() {
        return Err("URL にホストがありません".into());
    }
    if !tls && !is_loopback_host(&raw_host) {
        return Err("外部接続は https:// のみ対応しています（localhost のみ http:// 可）".into());
    }
    let path = if let Some(p) = custom_path {
        p.to_owned()
    } else {
        let prefix = prefix.trim_matches('/');
        if format == "anthropic" && prefix.is_empty() {
            "/v1/models".to_owned()
        } else if prefix.is_empty() {
            "/models".to_owned()
        } else {
            format!("/{prefix}/models")
        }
    };
    let default_port = if tls { 443 } else { 80 };
    let host_header = if port == default_port {
        raw_host.clone()
    } else {
        format!("{raw_host}:{port}")
    };
    Ok(Target {
        tls,
        host: raw_host,
        connect_host,
        port,
        path,
        host_header,
    })
}

async fn query_provider(
    target: &Target,
    format: &str,
    base_url: &str,
    api_key: &str,
    tls: &Arc<rustls::ClientConfig>,
) -> Result<Vec<CatalogModel>, String> {
    match http_get(target, format, api_key, tls).await {
        Ok((200..=299, bytes)) => parse_models_json(&target.connect_host, &bytes),
        Ok((404 | 405, _))
            if target.connect_host.eq_ignore_ascii_case("perplexity.ai")
                || target.connect_host.ends_with(".perplexity.ai") =>
        {
            Ok(perplexity_models())
        }
        Ok((404, _)) if is_loopback_host(&target.host) && target.port == 11434 => {
            let tags = parse_target(format, base_url, Some("/api/tags"))?;
            let (status, bytes) = http_get(&tags, format, api_key, tls).await?;
            if (200..=299).contains(&status) {
                parse_models_json(&tags.connect_host, &bytes)
            } else {
                Err(format_http_error(status, &bytes, api_key))
            }
        }
        Ok((status, bytes)) => Err(format_http_error(status, &bytes, api_key)),
        Err(e) => Err(e),
    }
}

fn format_http_error(status: u16, bytes: &[u8], api_key: &str) -> String {
    let snippet = redact(bytes, api_key.as_bytes());
    let short: String = snippet.chars().take(180).collect();
    if short.trim().is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {}", short.trim())
    }
}

async fn http_get(
    t: &Target,
    format: &str,
    api_key: &str,
    tls: &Arc<rustls::ClientConfig>,
) -> Result<(u16, Vec<u8>), String> {
    let connect_timeout = if is_loopback_host(&t.host) {
        CONNECT_LOCAL
    } else {
        CONNECT_REMOTE
    };
    let tcp = timeout(
        connect_timeout,
        TcpStream::connect((t.connect_host.as_str(), t.port)),
    )
    .await
    .map_err(|_| "接続がタイムアウトしました".to_owned())?
    .map_err(|e| format!("接続できません: {e}"))?;
    if t.tls {
        let name = rustls::pki_types::ServerName::try_from(t.connect_host.clone())
            .map_err(|_| "ホスト名が不正です".to_owned())?;
        let stream = timeout(
            connect_timeout,
            TlsConnector::from(Arc::clone(tls)).connect(name, tcp),
        )
        .await
        .map_err(|_| "TLS 接続がタイムアウトしました".to_owned())?
        .map_err(|e| format!("TLS エラー: {e}"))?;
        exchange(stream, t, format, api_key).await
    } else {
        exchange(tcp, t, format, api_key).await
    }
}

async fn exchange<I>(
    io: I,
    t: &Target,
    format: &str,
    api_key: &str,
) -> Result<(u16, Vec<u8>), String>
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| format!("HTTP ハンドシェイク失敗: {e}"))?;
    tokio::spawn(async move {
        drop(conn.await);
    });
    let mut b = http::Request::builder()
        .method("GET")
        .uri(t.path.as_str())
        .header(HOST, t.host_header.as_str())
        .header(USER_AGENT, "log10");
    if !api_key.is_empty() {
        let (name, value) = match format {
            "anthropic" => (HeaderName::from_static("x-api-key"), api_key.to_owned()),
            _ => (AUTHORIZATION, format!("Bearer {api_key}")),
        };
        let mut v = HeaderValue::from_str(&value)
            .map_err(|_| "API キーに不正な文字が含まれます".to_owned())?;
        v.set_sensitive(true);
        b = b.header(name, v);
    }
    if format == "anthropic" {
        b = b.header("anthropic-version", "2023-06-01");
    }
    let req = b
        .body(Full::new(Bytes::new()))
        .map_err(|e| format!("リクエスト構築エラー: {e}"))?;
    let resp = timeout(RESPONSE_TIMEOUT, sender.send_request(req))
        .await
        .map_err(|_| "応答待ちがタイムアウトしました".to_owned())?
        .map_err(|e| format!("送信エラー: {e}"))?;
    let status = resp.status().as_u16();
    let limit = if (200..300).contains(&status) {
        BODY_LIMIT
    } else {
        ERROR_SNIPPET
    };
    let mut out = Vec::new();
    let mut body = resp.into_body();
    while out.len() < limit {
        match timeout(RESPONSE_TIMEOUT, body.frame()).await {
            Ok(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data() {
                    let take = data.len().min(limit - out.len());
                    if let Some(slice) = data.get(..take) {
                        out.extend_from_slice(slice);
                    }
                }
            }
            Ok(Some(Err(e))) => return Err(format!("受信エラー: {e}")),
            Ok(None) => break,
            Err(_) => return Err("本文の受信がタイムアウトしました".to_owned()),
        }
    }
    Ok((status, out))
}

/// Replaces any 8+-byte substring of `key` in `body` with `[redacted]`.
pub fn redact(body: &[u8], key: &[u8]) -> String {
    let n = key.len().min(8);
    if n == 0 {
        return String::from_utf8_lossy(body).into_owned();
    }
    let parts: HashSet<&[u8]> = key.windows(n).collect();
    let mut hide = vec![false; body.len()];
    for (i, w) in body.windows(n).enumerate() {
        if parts.contains(w) {
            for h in hide.iter_mut().skip(i).take(n) {
                *h = true;
            }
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

fn perplexity_models() -> Vec<CatalogModel> {
    [
        ("sonar-pro", "Sonar Pro", 200_000, false),
        ("sonar", "Sonar", 128_000, false),
        ("sonar-reasoning-pro", "Sonar Reasoning Pro", 128_000, true),
        ("sonar-reasoning", "Sonar Reasoning", 128_000, true),
        ("sonar-deep-research", "Sonar Deep Research", 128_000, true),
    ]
    .into_iter()
    .map(|(id, label, window, reasoning)| CatalogModel {
        id: id.into(),
        label: Some(label.into()),
        context_window: Some(window),
        max_output: None,
        vision: false,
        reasoning,
    })
    .collect()
}

fn is_non_chat(id: &str, v: &Value) -> bool {
    if let Some(ty) = v.get("type").and_then(Value::as_str) {
        let lower_ty = ty.to_ascii_lowercase();
        if matches!(
            lower_ty.as_str(),
            "embedding"
                | "embeddings"
                | "rerank"
                | "moderation"
                | "image"
                | "audio"
                | "tts"
                | "asr"
                | "transcribe"
        ) {
            return true;
        }
    }
    if v.pointer("/capabilities/completion_chat")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return true;
    }
    if let Some(outputs) = v
        .pointer("/architecture/output_modalities")
        .and_then(Value::as_array)
        && !outputs.is_empty()
        && !outputs.iter().any(|x| x.as_str() == Some("text"))
    {
        return true;
    }
    if let Some(methods) = v
        .get("supportedGenerationMethods")
        .and_then(Value::as_array)
        && !methods.is_empty()
        && !methods
            .iter()
            .any(|x| x.as_str().is_some_and(|s| s.contains("generateContent")))
    {
        return true;
    }
    let lower = id.to_ascii_lowercase();
    if lower == "aqa" {
        return true;
    }
    const SKIP_SUBSTRS: &[&str] = &[
        "embedding",
        "-embed",
        "embed-",
        "whisper",
        "tts-",
        "-tts",
        "dall-e",
        "gpt-image",
        "imagen-",
        "veo-",
        "moderation",
        "rerank",
        "babbage",
        "davinci",
        "canary-tts",
        "playai-tts",
        "orpheus",
        "text-aqa",
    ];
    SKIP_SUBSTRS.iter().any(|pat| lower.contains(pat))
}

fn first_pos_u64(v: &Value, ptrs: &[&str]) -> Option<u64> {
    ptrs.iter()
        .filter_map(|p| v.pointer(p).and_then(Value::as_u64))
        .find(|n| *n > 0)
}

fn apply_family_defaults(m: &mut CatalogModel) {
    let lower = m.id.to_ascii_lowercase();
    let short = lower.rsplit('/').next().unwrap_or(lower.as_str());
    let (win, vis, reas) = if short.starts_with("claude-") {
        let w = Some(200_000);
        let r = short.contains("3-7")
            || short.contains("sonnet-4")
            || short.contains("opus-4")
            || short.contains("haiku-4")
            || short.contains("5-");
        (w, true, r)
    } else if short.starts_with("gpt-5") {
        (Some(400_000), true, true)
    } else if short.starts_with("gpt-4.1") {
        (Some(1_047_576), true, false)
    } else if short.starts_with("gpt-4o") || short.starts_with("chatgpt-4o") {
        (Some(128_000), true, false)
    } else if short.starts_with("o1") || short.starts_with("o3") || short.starts_with("o4") {
        let v = !short.contains("o1-mini")
            && !short.contains("o1-preview")
            && !short.contains("o3-mini");
        (Some(200_000), v, true)
    } else if short.starts_with("gemini-2.5") || short.starts_with("gemini-3") {
        (Some(1_048_576), true, true)
    } else if short.starts_with("gemini-2.0") || short.starts_with("gemini-1.5") {
        (Some(1_048_576), true, false)
    } else if short.starts_with("deepseek-reasoner") || short.contains("deepseek-r1") {
        (Some(128_000), false, true)
    } else if short.starts_with("deepseek-") {
        (Some(128_000), false, false)
    } else if short.starts_with("grok-4") {
        (Some(256_000), true, true)
    } else if short.starts_with("grok-3") {
        (Some(131_072), false, short.contains("mini"))
    } else {
        (None, false, false)
    };
    if m.context_window.is_none() {
        m.context_window = win;
    }
    if vis {
        m.vision = true;
    }
    if reas {
        m.reasoning = true;
    }
}

pub fn parse_models_json(host: &str, bytes: &[u8]) -> Result<Vec<CatalogModel>, String> {
    let val: Value =
        serde_json::from_slice(bytes).map_err(|e| format!("モデル一覧 JSON を読めません: {e}"))?;
    let items: &[Value] = if let Some(arr) = val.as_array() {
        arr
    } else if let Some(arr) = val.get("data").and_then(Value::as_array) {
        arr
    } else if let Some(arr) = val.get("models").and_then(Value::as_array) {
        arr
    } else {
        return Err("モデル一覧の形式が不明です".into());
    };
    let strip_gemini = host.contains("googleapis.com");
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for v in items {
        let Some(raw_id) = v
            .get("id")
            .or_else(|| v.get("name"))
            .or_else(|| v.get("model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let id = if strip_gemini {
            raw_id.strip_prefix("models/").unwrap_or(raw_id).to_owned()
        } else {
            raw_id.to_owned()
        };
        if id.is_empty() || is_non_chat(&id, v) || !seen.insert(id.clone()) {
            continue;
        }
        let label = v
            .get("display_name")
            .or_else(|| v.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != id && (!strip_gemini || *s != raw_id))
            .map(str::to_owned);
        let context_window = first_pos_u64(
            v,
            &[
                "/context_length",
                "/context_window",
                "/max_context_length",
                "/input_token_limit",
                "/max_input_tokens",
                "/top_provider/context_length",
                "/details/context_length",
            ],
        );
        let max_output = first_pos_u64(
            v,
            &[
                "/max_completion_tokens",
                "/output_token_limit",
                "/max_output_tokens",
                "/top_provider/max_completion_tokens",
            ],
        )
        .and_then(|n| u32::try_from(n).ok());
        let vision = v
            .pointer("/architecture/input_modalities")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("image")))
            || v.pointer("/capabilities/vision").and_then(Value::as_bool) == Some(true)
            || v.get("supports_image_input").and_then(Value::as_bool) == Some(true)
            || v.get("capabilities")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("vision")));
        let reasoning = v
            .get("supported_parameters")
            .and_then(Value::as_array)
            .is_some_and(|a| {
                a.iter().any(|x| {
                    matches!(
                        x.as_str(),
                        Some("reasoning" | "include_reasoning" | "thinking")
                    )
                })
            })
            || v.pointer("/capabilities/thinking").and_then(Value::as_bool) == Some(true)
            || v.get("thinking").and_then(Value::as_bool) == Some(true);
        let mut model = CatalogModel {
            id,
            label,
            context_window,
            max_output,
            vision,
            reasoning,
        };
        apply_family_defaults(&mut model);
        out.push(model);
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn target_paths_handle_anthropic_openai_and_loopback() {
        let ant = parse_target("anthropic", "https://api.anthropic.com", None).unwrap();
        assert_eq!(ant.path, "/v1/models");
        assert_eq!(ant.host_header, "api.anthropic.com");
        let ant_v1 = parse_target("anthropic", "https://api.anthropic.com/v1", None).unwrap();
        assert_eq!(ant_v1.path, "/v1/models");
        let openrouter = parse_target("chat", "https://openrouter.ai/api/v1/", None).unwrap();
        assert_eq!(openrouter.path, "/api/v1/models");
        let ollama = parse_target("chat", "http://localhost:11434/v1", None).unwrap();
        assert_eq!(
            (ollama.tls, ollama.port, ollama.path.as_str()),
            (false, 11434, "/v1/models")
        );
        assert!(parse_target("chat", "http://example.com/v1", None).is_err());
    }

    #[test]
    fn parses_openai_anthropic_gemini_openrouter_and_together_formats() {
        // OpenAI data array + non-chat filtering + family defaults
        let openai = br#"{"data":[{"id":"gpt-4o"},{"id":"text-embedding-3-large"},{"id":"whisper-1"},{"id":"o3-mini"}]}"#;
        let m = parse_models_json("api.openai.com", openai).unwrap();
        let ids: Vec<_> = m.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, ["gpt-4o", "o3-mini"]);
        assert_eq!(m[0].context_window, Some(128_000));
        assert!(m[0].vision);
        assert!(!m[1].vision && m[1].reasoning);

        // Anthropic
        let ant =
            br#"{"data":[{"id":"claude-sonnet-4-20250514","display_name":"Claude Sonnet 4"}]}"#;
        let m = parse_models_json("api.anthropic.com", ant).unwrap();
        assert_eq!(m[0].id, "claude-sonnet-4-20250514");
        assert_eq!(m[0].label.as_deref(), Some("Claude Sonnet 4"));
        assert_eq!(m[0].context_window, Some(200_000));
        assert!(m[0].vision && m[0].reasoning);

        // Gemini OpenAI compat (`models/` stripped)
        let gem =
            br#"{"data":[{"id":"models/gemini-2.5-pro"},{"id":"models/text-embedding-004"}]}"#;
        let m = parse_models_json("generativelanguage.googleapis.com", gem).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].id, "gemini-2.5-pro");
        assert_eq!(m[0].context_window, Some(1_048_576));
        assert!(m[0].vision && m[0].reasoning);

        // OpenRouter capabilities + non-chat image-output filter
        let or = br#"{"data":[
            {"id":"anthropic/claude-3.7-sonnet","name":"Claude 3.7","context_length":200000,"top_provider":{"max_completion_tokens":8192},"architecture":{"input_modalities":["text","image"],"output_modalities":["text"]},"supported_parameters":["reasoning"]},
            {"id":"foo/image-gen","architecture":{"output_modalities":["image"]}}
        ]}"#;
        let m = parse_models_json("openrouter.ai", or).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].max_output, Some(8192));
        assert!(m[0].vision && m[0].reasoning);

        // Together top-level array + type filter
        let tog = br#"[{"id":"meta-llama/Llama-3.3-70B-Instruct-Turbo","type":"chat","context_length":131072},{"id":"BAAI/bge-large","type":"embedding"}]"#;
        let m = parse_models_json("api.together.xyz", tog).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].context_window, Some(131_072));
    }

    #[test]
    fn redact_hides_api_key_substrings() {
        let key = b"sk-secret-value-999";
        let out = redact(b"invalid key sk-secret-value-999 in header", key);
        assert!(!out.contains("sk-secret"));
        assert!(out.contains("[redacted]"));
    }
}
