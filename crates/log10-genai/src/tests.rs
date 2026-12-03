#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "tests"
)]

use crate::{Connection, GenaiEmbed};
use genai::adapter::AdapterKind;
use log10_host::embed::{Embed, EmbedKind};
use log10_host::model::Table;
use log10_host::{Error, ModelError};
use log10_proto::{Label, Labels};
use serde_json::{Value, json};
use std::io::{Read, Write};

/// One-shot HTTP server: answers `status` with `body` (JSON unless `extra` names a type),
/// returns what it was sent.
pub(crate) fn serve(
    status: &str,
    extra: &str,
    body: String,
) -> (String, std::thread::JoinHandle<String>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    let kind = if extra.contains("content-type") {
        ""
    } else {
        "content-type: application/json\r\n"
    };
    let head = format!(
        "HTTP/1.1 {status}\r\n{kind}{extra}content-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let h = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let (mut buf, mut tmp) = (Vec::new(), [0u8; 8192]);
        loop {
            let n = s.read(&mut tmp).unwrap();
            buf.extend_from_slice(&tmp[..n]);
            let text = String::from_utf8_lossy(&buf).into_owned();
            if let Some((h, b)) = text.split_once("\r\n\r\n") {
                let len = h
                    .to_lowercase()
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: ").map(str::to_owned))
                    .map_or(0, |v| v.trim().parse().unwrap());
                if b.len() >= len {
                    s.write_all(format!("{head}{body}").as_bytes()).unwrap();
                    return text;
                }
            }
            assert!(n > 0);
        }
    });
    (url, h)
}

fn table() -> Table {
    // One folder per call: tests run in parallel and each removes its own.
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("log10-genai-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("models.toml"),
        "[embed.cut]\ndimension = 2\nnative = 3\nnormalize = true\nquery_prefix = \"q: \"\ndocument_prefix = \"d: \"\nlabels = [\"team\"]\n",
    )
    .unwrap();
    let t = Table::load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    t
}

fn embedder(url: &str) -> GenaiEmbed {
    let conn = Connection {
        name: "local".into(),
        adapter: AdapterKind::OpenAI,
        base_url: url.into(),
        key: "sekret-key-123".into(),
    };
    let restricted = vec![Label("team".into()), Label("hr".into())];
    GenaiEmbed::new(restricted)
        .unwrap()
        .with_model(&table(), &conn, "cut", Some("w1"))
        .unwrap()
}

fn answer(data: Value) -> String {
    json!({"object": "list", "model": "cut", "data": data,
        "usage": {"prompt_tokens": 2, "total_tokens": 2}})
    .to_string()
}

#[tokio::test(flavor = "current_thread")]
async fn vectors_come_back_in_text_order_cut_and_normalised() {
    // The server answers out of order; each vector is 3 long and the row keeps 2.
    let data = json!([{"index": 1, "embedding": [0.0, 2.0, 7.0]},
        {"index": 0, "embedding": [3.0, 4.0, 7.0]}]);
    let (url, sent) = serve("200 OK", "", answer(data));
    let e = embedder(&url);
    let texts = vec!["a".to_string(), "b".to_string()];
    let labels = Labels::of(&["team", "external"]);
    let id = e.models()[0].id.clone();
    assert_eq!(id, "local/cut");
    let v = e
        .embed(&id, EmbedKind::Query, &labels, &texts)
        .await
        .unwrap();
    assert_eq!(v, vec![vec![0.6, 0.8], vec![0.0, 1.0]]);
    let req = sent.join().unwrap();
    assert!(req.contains(r#""input":["q: a","q: b"]"#), "{req}");
    assert!(req.contains("POST /v1/embeddings"), "{req}");
    assert!(!req.contains("dimensions"), "the cut is done here: {req}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_restricted_label_the_row_does_not_list_is_refused_before_sending() {
    let e = embedder("http://127.0.0.1:9/v1");
    let id = e.models()[0].id.clone();
    for l in ["hr", log10_proto::PRIVATE] {
        let r = e
            .embed(&id, EmbedKind::Document, &Labels::of(&[l]), &["x".into()])
            .await;
        assert!(matches!(r, Err(Error::Refused(_))), "{l}: {r:?}");
    }
    let none = e
        .embed(&id, EmbedKind::Document, &Labels::default(), &[])
        .await;
    assert_eq!(none.unwrap(), Vec::<Vec<f32>>::new());
}

#[tokio::test(flavor = "current_thread")]
async fn a_short_or_malformed_answer_is_an_error() {
    let cases = [
        json!([{"index": 0, "embedding": [1.0, 0.0, 0.0]}]),
        json!([{"index": 0, "embedding": [1.0, 0.0, 0.0]}, {"index": 0, "embedding": [1.0, 0.0, 0.0]}]),
        json!([{"index": 0, "embedding": [1.0, 0.0]}, {"index": 1, "embedding": [1.0, 0.0]}]),
    ];
    for data in cases {
        let (url, sent) = serve("200 OK", "", answer(data.clone()));
        let r = embedder(&url)
            .embed(
                "local/cut",
                EmbedKind::Document,
                &Labels::default(),
                &["a".into(), "b".into()],
            )
            .await;
        assert!(
            matches!(r, Err(Error::Model(ModelError::Fatal(_)))),
            "{data}: {r:?}"
        );
        let req = sent.join().unwrap();
        assert!(req.contains(r#""input":["d: a","d: b"]"#), "{req}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn http_errors_are_classified_and_never_show_the_key() {
    let body = r#"{"error":{"message":"bad key sekret-key-123"}}"#.to_string();
    let (url, sent) = serve("429 Too Many Requests", "retry-after: 7\r\n", body.clone());
    let r = embedder(&url)
        .embed(
            "local/cut",
            EmbedKind::Query,
            &Labels::default(),
            &["a".into()],
        )
        .await;
    sent.join().unwrap();
    let Err(Error::Model(ModelError::RateLimited { retry_after })) = r else {
        panic!("{r:?}")
    };
    assert_eq!(retry_after.map(|d| d.as_secs()), Some(7));
    let (url, sent) = serve("401 Unauthorized", "", body);
    let r = embedder(&url)
        .embed(
            "local/cut",
            EmbedKind::Query,
            &Labels::default(),
            &["a".into()],
        )
        .await;
    let req = sent.join().unwrap();
    assert!(
        req.contains("authorization: Bearer sekret-key-123")
            || req.contains("Authorization: Bearer"),
        "{req}"
    );
    let Err(Error::Model(ModelError::Fatal(m))) = r else {
        panic!("{r:?}")
    };
    assert!(!m.contains("sekret-key-123"), "{m}");
    // Nothing listening: no response at all is retryable.
    let r = embedder("http://127.0.0.1:9/v1")
        .embed(
            "local/cut",
            EmbedKind::Query,
            &Labels::default(),
            &["a".into()],
        )
        .await;
    assert!(
        matches!(r, Err(Error::Model(ModelError::Retryable(_)))),
        "{r:?}"
    );
}

#[test]
fn a_model_without_a_row_or_a_bad_connection_name_is_refused() {
    let conn = |name: &str| Connection {
        name: name.into(),
        adapter: AdapterKind::OpenAI,
        base_url: "http://127.0.0.1:9".into(),
        key: String::new(),
    };
    let e = || GenaiEmbed::new(Vec::new()).unwrap();
    assert!(
        e().with_model(&table(), &conn("a"), "unknown", None)
            .is_err()
    );
    assert!(e().with_model(&table(), &conn("a/b"), "cut", None).is_err());
    assert!(e().with_model(&table(), &conn(""), "cut", None).is_err());
    // The shipped table has the local default's row with both prefixes.
    let builtin = Table::builtin();
    let row = builtin.embedding("embeddinggemma-2").unwrap();
    assert_eq!(
        (row.dimension, row.query_prefix.as_str()),
        (768, "task: search result | query: ")
    );
    assert_eq!(row.document_prefix, "title: none | text: ");
}

mod local {
    use super::serve;
    use crate::catalog::Entry;
    use crate::local::{add_slot, download, slots};

    fn sha(data: &[u8]) -> String {
        use sha2::Digest;
        sha2::Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn entry(data: &[u8], hash: &str) -> Entry {
        Entry {
            filename: "m.gguf".into(),
            path: "M/m.gguf".into(),
            size: data.len() as u64,
            sha256: hash.into(),
            embed: true,
        }
    }

    fn home() -> tempfile_dir::Dir {
        tempfile_dir::Dir::new()
    }

    /// A temporary home under the system temp folder, removed on drop.
    mod tempfile_dir {
        pub struct Dir(pub std::path::PathBuf);
        impl Dir {
            pub fn new() -> Self {
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let p = std::env::temp_dir()
                    .join(format!("log10-genai-local-{}-{n}", std::process::id()));
                std::fs::create_dir_all(p.join("models")).unwrap();
                Self(p)
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                drop(std::fs::remove_dir_all(&self.0));
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_download_is_kept_only_with_the_manifests_size_and_hash() {
        let data = b"hello world";
        let h = home();
        let (url, sent) = serve(
            "200 OK",
            "content-type: application/octet-stream\r\n",
            String::from_utf8_lossy(data).into(),
        );
        let mut seen = 0;
        let p = download(
            &h.0,
            &entry(data, &sha(data)),
            &format!("{url}/M/m.gguf"),
            |n, _| seen = n,
        )
        .await
        .unwrap();
        sent.join().unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), data);
        assert_eq!(seen, data.len() as u64);
        // A wrong hash: nothing is kept, not even the part.
        let bad = home();
        let (url, sent) = serve(
            "200 OK",
            "content-type: application/octet-stream\r\n",
            "hello world".into(),
        );
        let e = download(&bad.0, &entry(data, &sha(b"other")), &url, |_, _| {}).await;
        sent.join().unwrap();
        assert!(e.is_err());
        assert!(
            std::fs::read_dir(bad.0.join("models"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_download_resumes_from_its_part() {
        let data = b"hello world";
        let h = home();
        std::fs::write(h.0.join("models/m.gguf.part"), b"hello ").unwrap();
        let (url, sent) = serve(
            "206 Partial Content",
            "content-type: application/octet-stream\r\n",
            "world".into(),
        );
        let p = download(&h.0, &entry(data, &sha(data)), &url, |_, _| {})
            .await
            .unwrap();
        let req = sent.join().unwrap().to_lowercase();
        assert!(req.contains("range: bytes=6-"), "{req}");
        assert_eq!(std::fs::read(p).unwrap(), data);
        // A server that ignores the range sends it all again: the part starts over.
        let h = home();
        std::fs::write(h.0.join("models/m.gguf.part"), b"junk!!").unwrap();
        let (url, sent) = serve(
            "200 OK",
            "content-type: application/octet-stream\r\n",
            "hello world".into(),
        );
        let p = download(&h.0, &entry(data, &sha(data)), &url, |_, _| {})
            .await
            .unwrap();
        sent.join().unwrap();
        assert_eq!(std::fs::read(p).unwrap(), data);
    }

    #[test]
    fn slots_are_hashed_named_and_replaced() {
        let h = home();
        assert!(slots(&h.0).unwrap().is_empty());
        std::fs::write(h.0.join("models/e.gguf"), b"abc").unwrap();
        let row = add_slot(&h.0, "embeddinggemma-2", true, "e.gguf").unwrap();
        assert_eq!(row.sha256, sha(b"abc"));
        add_slot(&h.0, "embeddinggemma-2", true, "e.gguf").unwrap();
        let s = slots(&h.0).unwrap();
        assert_eq!(s.len(), 1);
        assert!(s[0].embed && s[0].file.ends_with("e.gguf"));
        for (name, file) in [
            ("a=b", "e.gguf"),
            ("a", "../e.gguf"),
            ("a", "x\\e.gguf"),
            ("", "e.gguf"),
        ] {
            assert!(add_slot(&h.0, name, false, file).is_err(), "{name} {file}");
        }
        assert!(add_slot(&h.0, "missing", false, "absent.gguf").is_err());
    }

    /// The whole local path without weights: genai -> the Host's relay -> the pipe -> the engine
    /// in its read-only cell. Run with LOG10_LOCAL_EXE set (see log10-local's cell test).
    #[cfg(windows)]
    #[tokio::test(flavor = "current_thread")]
    #[ignore = "starts the engine in an AppContainer; needs LOG10_LOCAL_EXE"]
    async fn genai_reaches_the_engine_in_its_cell() {
        use crate::{Connection, GenaiEmbed};
        use log10_host::embed::{Embed, EmbedKind};
        let exe = std::path::PathBuf::from(std::env::var_os("LOG10_LOCAL_EXE").unwrap());
        let h = tempfile_dir::Dir(
            std::env::current_dir()
                .unwrap()
                .join(format!("target-local-it-{}", std::process::id())),
        );
        std::fs::create_dir_all(h.0.join("models")).unwrap();
        let slot = crate::local::Slot {
            name: "embeddinggemma-2".into(),
            embed: true,
            file: h.0.join("models/absent.gguf"),
            sha256: String::new(),
        };
        let engine = crate::local::LocalEngine::start(
            &h.0,
            &exe,
            "p12genai",
            &[slot],
            std::time::Duration::from_secs(1),
        )
        .await
        .unwrap();
        let conn = Connection {
            name: "local".into(),
            adapter: genai::adapter::AdapterKind::OpenAI,
            base_url: engine.base_url.clone(),
            key: engine.token.clone(),
        };
        let e = GenaiEmbed::new(Vec::new())
            .unwrap()
            .with_model(
                &log10_host::model::Table::builtin(),
                &conn,
                "embeddinggemma-2",
                Some("weights"),
            )
            .unwrap();
        let r = e
            .embed(
                "local/embeddinggemma-2",
                EmbedKind::Query,
                &log10_proto::Labels::default(),
                &["x".into()],
            )
            .await;
        let msg = format!("{r:?}");
        assert!(msg.contains("missing"), "the engine answered: {msg}");
        // Idle for longer than its 1 s: the engine stops; the next request starts it again.
        assert!(engine.running());
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        assert!(!engine.running(), "the engine stops when idle");
        // Without the token the engine refuses.
        let bad = Connection {
            key: "wrong".into(),
            ..conn
        };
        let e = GenaiEmbed::new(Vec::new())
            .unwrap()
            .with_model(
                &log10_host::model::Table::builtin(),
                &bad,
                "embeddinggemma-2",
                None,
            )
            .unwrap();
        let r = e
            .embed(
                "local/embeddinggemma-2",
                EmbedKind::Query,
                &log10_proto::Labels::default(),
                &["x".into()],
            )
            .await;
        assert!(format!("{r:?}").contains("bad token"), "{r:?}");
        assert!(engine.running(), "a request started it again");
        drop(engine);
        drop(log10_cell::windows::revoke(&h.0, &h.0.join("models")));
        drop(log10_cell::windows::delete_session_profile("p12genai"));
    }

    /// Downloads every model the R2 manifest lists into `$LOG10_MODELS_TEST/models`, checked
    /// against the manifest's size and sha256. About 1.4 GB: run only with the owner's approval.
    #[tokio::test(flavor = "current_thread")]
    #[ignore = "downloads the R2 models; needs LOG10_MODELS_TEST"]
    async fn download_the_r2_models() {
        let home = std::path::PathBuf::from(std::env::var_os("LOG10_MODELS_TEST").unwrap());
        let url = format!("{}/{}", crate::catalog::BASE_URL, crate::catalog::MANIFEST);
        let text = crate::http()
            .unwrap()
            .get(url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let entries = crate::catalog::parse_all(&text).unwrap();
        for e in &entries {
            println!("{} {} bytes, sha256 {}", e.filename, e.size, e.sha256);
            let p = download(&home, e, &e.url(), |_, _| {}).await.unwrap();
            println!("  kept {}", p.display());
        }
        assert!(entries.iter().any(|e| e.embed) && entries.iter().any(|e| !e.embed));
    }

    /// P12's acceptance on real weights: in the read-only cell, over the pipe, the embedding model
    /// answers with the row's prefixes (query and document differ), cut and normalised, and the
    /// chat model streams an answer. Needs LOG10_MODELS_TEST (after the download) and
    /// LOG10_LOCAL_EXE.
    #[cfg(windows)]
    #[tokio::test(flavor = "current_thread")]
    #[ignore = "runs the R2 models in an AppContainer; needs LOG10_MODELS_TEST and LOG10_LOCAL_EXE"]
    async fn the_local_models_answer_from_their_cell() {
        use crate::{Connection, GenaiEmbed, GenaiModel};
        use log10_host::embed::{Embed, EmbedKind};
        use log10_host::model::{Event, Format, Model, Provider, Settings};
        use log10_kernel::project::{Message, Part, Request, Role};
        let exe = std::path::PathBuf::from(std::env::var_os("LOG10_LOCAL_EXE").unwrap());
        let home = std::path::PathBuf::from(std::env::var_os("LOG10_MODELS_TEST").unwrap());
        let models = home.join("models");
        let slot = |name: &str, embed: bool, file: &str| crate::local::Slot {
            name: name.into(),
            embed,
            file: models.join(file),
            sha256: String::new(),
        };
        let gemma = "embeddinggemma-2-UD-Q4_K_XL.gguf";
        let slots = [
            slot("embeddinggemma-2", true, gemma),
            slot("embeddinggemma-2-256", true, gemma),
            slot("lfm3-1.7b", false, "LFM3-1.7B-Q5_K_M.gguf"),
        ];
        // A Matryoshka cut of the same model: its own row, so its own vector space.
        std::fs::write(
            home.join("models.toml"),
            "[embed.\"embeddinggemma-2-256\"]\ndimension = 256\nnative = 768\nnormalize = true\nquery_prefix = \"task: search result | query: \"\ndocument_prefix = \"title: none | text: \"\n",
        )
        .unwrap();
        let table = log10_host::model::Table::load(&home).unwrap();
        let engine = crate::local::LocalEngine::start(
            &home,
            &exe,
            "p12models",
            &slots,
            std::time::Duration::from_secs(60),
        )
        .await
        .unwrap();
        let conn = Connection {
            name: "local".into(),
            adapter: genai::adapter::AdapterKind::OpenAI,
            base_url: engine.base_url.clone(),
            key: engine.token.clone(),
        };
        let e = GenaiEmbed::new(Vec::new())
            .unwrap()
            .with_model(&table, &conn, "embeddinggemma-2", Some("w"))
            .unwrap()
            .with_model(&table, &conn, "embeddinggemma-2-256", Some("w"))
            .unwrap();
        let none = log10_proto::Labels::default();
        let docs: Vec<String> = [
            "A cat sleeps on the sofa.",
            "Stock markets fell sharply today.",
        ]
        .map(String::from)
        .to_vec();
        let q = vec!["Where is the cat?".to_string()];
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        for (id, dim) in [
            ("local/embeddinggemma-2", 768),
            ("local/embeddinggemma-2-256", 256),
        ] {
            let d = e
                .embed(id, EmbedKind::Document, &none, &docs)
                .await
                .unwrap();
            let qv = e.embed(id, EmbedKind::Query, &none, &q).await.unwrap();
            let same = e.embed(id, EmbedKind::Document, &none, &q).await.unwrap();
            assert_eq!((d.len(), d[0].len(), qv[0].len()), (2, dim, dim), "{id}");
            assert!(
                (dot(&qv[0], &qv[0]) - 1.0).abs() < 1e-3,
                "{id}: not normalised"
            );
            let (cat, stocks) = (dot(&qv[0], &d[0]), dot(&qv[0], &d[1]));
            println!(
                "{id}: cat {cat:.3}, stocks {stocks:.3}, prefix changes the vector by {:.3}",
                1.0 - dot(&qv[0], &same[0])
            );
            assert!(cat > stocks, "{id}: the query is nearer the cat");
            assert!(
                dot(&qv[0], &same[0]) < 0.9999,
                "{id}: query and document prefixes differ"
            );
        }
        let p = Provider::new(Format::Chat, &engine.base_url, &engine.token, "lfm3-1.7b");
        let m = GenaiModel::new(p).unwrap();
        let req = Request {
            system: "You answer in one short sentence.".into(),
            tools: vec![],
            messages: vec![Message {
                role: Role::User,
                from: None,
                parts: vec![Part::Text("What is the capital of France?".into())],
            }],
        };
        let set = Settings {
            model: "lfm3-1.7b".into(),
            effort: None,
            max_output: Some(64),
            provider: None,
            session: None,
        };
        let mut rx = m.send(&req, &set, &|_| None).await.unwrap();
        let (mut text, mut stop) = (String::new(), None);
        while let Some(i) = rx.recv().await {
            match i.unwrap() {
                Event::Text(t) => text.push_str(&t),
                Event::Stop(s) => stop = Some(s),
                _ => {}
            }
        }
        println!("lfm3: {text:?} {stop:?}");
        assert!(text.to_lowercase().contains("paris"), "{text}");
        assert!(stop.is_some());
        drop(engine);
        drop(log10_cell::windows::revoke(&home, &models));
        drop(log10_cell::windows::delete_session_profile("p12models"));
        drop(std::fs::remove_file(home.join("models.toml")));
    }
}
