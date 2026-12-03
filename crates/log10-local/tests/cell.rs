//! P12's first test (extensions §6.4): the engine runs in a cell that may only read its folder,
//! and the Host reaches it over the Host's own pipe; no loopback, no network. No model weights
//! are needed: llama.cpp starts, a request with the right token is answered, a wrong token and
//! an unknown model are refused.
//!
//! Creates and deletes an AppContainer profile and a read-only grant on a temporary folder;
//! nothing machine-wide. Run with:
//! `LOG10_LOCAL_EXE=<path to log10-local.exe> cargo test -p log10-local --test cell -- --ignored`
#![cfg(windows)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stdout,
    reason = "tests"
)]

use log10_cell::windows::{
    CellSpec, delete_session_profile, egress_pipe, enter, revoke, trust_read,
};
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::NamedPipeServer;

const SESSION: &str = "p12engine";
const TOKEN: &str = "0123456789abcdef0123456789abcdef";

struct Cleanup(PathBuf, PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        println!("cleanup: revoke {:?}", revoke(&self.0, &self.1));
        println!("cleanup: profile {:?}", delete_session_profile(SESSION));
    }
}

/// Sends one request on `pipe` and reads the response: the engine closes the connection after
/// it (one request per connection), then connects again.
async fn ask(mut pipe: NamedPipeServer, req: &str) -> String {
    pipe.write_all(req.as_bytes()).await.unwrap();
    let mut got = Vec::new();
    pipe.read_to_end(&mut got).await.unwrap();
    String::from_utf8_lossy(&got).into_owned()
}

/// The engine's next connection to the Host's pipe.
async fn next() -> NamedPipeServer {
    let pipe = egress_pipe(SESSION, false).unwrap();
    let c = tokio::time::timeout(std::time::Duration::from_secs(10), pipe.connect()).await;
    assert!(
        matches!(c, Ok(Ok(()))),
        "the engine did not connect again: {c:?}"
    );
    pipe
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "creates an AppContainer profile; needs LOG10_LOCAL_EXE"]
async fn the_engine_answers_over_the_hosts_pipe_from_a_read_only_cell() {
    let exe = PathBuf::from(std::env::var_os("LOG10_LOCAL_EXE").expect("LOG10_LOCAL_EXE"));
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let (home, models) = (tmp.path().join("home"), tmp.path().join("models"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&models).unwrap();
    // The engine ships beside log10; here it sits in the folder the cell may read.
    std::fs::copy(&exe, models.join("log10-local.exe")).unwrap();
    let _guard = Cleanup(home.clone(), models.clone());
    trust_read(&home, &models).unwrap();

    let pipe = egress_pipe(SESSION, true).unwrap();
    let spec = CellSpec {
        home,
        session: SESSION.into(),
        workspace: models.clone(),
        read_only: true,
        proxy: true,
        memory_bytes: Some(1 << 30),
        max_processes: Some(1),
        env: vec![("LOG10_LOCAL_TOKEN".into(), TOKEN.into())],
        argv: vec![
            models.join("log10-local.exe").into(),
            "--embed".into(),
            format!("e={}", models.join("absent.gguf").display()).into(),
        ],
    };
    let (mut cell, report) = enter(&spec).unwrap();
    println!("cell: {report:?}");
    let connected = tokio::time::timeout(std::time::Duration::from_secs(30), pipe.connect()).await;
    assert!(
        matches!(connected, Ok(Ok(()))),
        "the engine never connected: {connected:?}"
    );
    let peer = log10_cell::ipc::peer_process(&pipe).unwrap();
    assert_eq!(
        peer.pid,
        cell.id(),
        "the pipe's other end is the engine in the cell"
    );

    let get = |token: &str| {
        format!("GET /health HTTP/1.1\r\nhost: local\r\nauthorization: Bearer {token}\r\n\r\n")
    };
    let ok = ask(pipe, &get(TOKEN)).await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    let bad = ask(next().await, &get("wrong-token-wrong-token")).await;
    assert!(bad.starts_with("HTTP/1.1 401"), "{bad}");
    let body = r#"{"model":"e","input":["x"]}"#;
    let embed = format!(
        "POST /v1/embeddings HTTP/1.1\r\nhost: local\r\nauthorization: Bearer {TOKEN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let missing = ask(next().await, &embed).await;
    assert!(
        missing.starts_with("HTTP/1.1 400") && missing.contains("missing"),
        "{missing}"
    );

    drop(cell.stdin.take()); // the Host ends the engine by closing stdin
    let code = tokio::task::spawn_blocking(move || cell.wait())
        .await
        .unwrap();
    println!("engine exit: {code:?}");
    assert_eq!(code.unwrap(), 0);
}
