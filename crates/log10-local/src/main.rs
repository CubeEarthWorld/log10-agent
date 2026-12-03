//! `log10-local`: llama.cpp in a cell (extensions §6.4). It opens no listener: it connects to the
//! Host's pipe (Windows `LOG10_PROXY_PIPE`, Unix `LOG10_PROXY_SOCKET`) a few times and serves
//! HTTP/1.1 on each connection, so the Host's genai talks to it as a local OpenAI-compatible
//! server. Every request carries the token the Host gave at start (`LOG10_LOCAL_TOKEN`).
//!
//! Usage: `log10-local [--chat NAME=PATH]... [--embed NAME=PATH]...`. Models load on first use.
//! The process ends when the Host closes its stdin.

mod engine;
mod http;

use std::io::Write;

/// Connections kept open to the Host at once: requests beyond these wait for a free one.
const CONNECTIONS: usize = 4;

fn fail(msg: &str) -> ! {
    drop(writeln!(std::io::stderr(), "log10-local: {msg}"));
    std::process::exit(2)
}

fn main() {
    let mut slots = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let kind = match a.as_str() {
            "--chat" => engine::Kind::Chat,
            "--embed" => engine::Kind::Embed,
            _ => fail(&format!("unknown argument {a}")),
        };
        let spec = args.next().unwrap_or_default();
        let Some((name, path)) = spec.split_once('=') else {
            fail(&format!("{a} wants NAME=PATH"))
        };
        slots.push(engine::Slot {
            name: name.into(),
            kind,
            path: path.into(),
        });
    }
    let token = std::env::var("LOG10_LOCAL_TOKEN").unwrap_or_default();
    if token.len() < 16 {
        fail("LOG10_LOCAL_TOKEN is missing or short");
    }
    let jobs = engine::start(slots).unwrap_or_else(|e| fail(&e));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| fail(&e.to_string()));
    rt.block_on(async move {
        let state = std::rc::Rc::new(http::State { token, jobs });
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async move {
                for _ in 0..CONNECTIONS {
                    tokio::task::spawn_local(http::serve(state.clone()));
                }
                // The Host ends the engine by closing stdin (or by ending the cell).
                let mut stdin = tokio::io::stdin();
                let mut buf = [0u8; 64];
                while matches!(tokio::io::AsyncReadExt::read(&mut stdin, &mut buf).await, Ok(n) if n > 0) {}
            })
            .await;
    });
}
