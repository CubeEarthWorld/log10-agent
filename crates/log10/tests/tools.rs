//! Every built-in tool through the real `log10 exec` binary (host cell, scripted loopback model):
//! one call per model round, then the stored log is checked call by call. Covers what broke in
//! the field: reading a skill's directory, plugin skills, and that each tool returns a Result.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::print_stderr,
    reason = "integration test"
)]

use log10_host::store::{FsStore, Store};
use log10_proto::{Entry, Outcome, Seq, SessionId};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SESSION: &str = "tools-it";

/// Reads one HTTP request (head and Content-Length body).
fn request(s: &mut std::net::TcpStream) {
    let mut buf = Vec::new();
    let mut b = [0u8; 8192];
    loop {
        let n = s.read(&mut b).unwrap_or(0);
        buf.extend_from_slice(&b[..n]);
        let text = String::from_utf8_lossy(&buf).to_ascii_lowercase();
        if let Some(end) = text.find("\r\n\r\n") {
            let len = text
                .split("content-length: ")
                .nth(1)
                .and_then(|r| r.split("\r\n").next())
                .and_then(|n| n.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if n == 0 || buf.len() >= end + 4 + len {
                return;
            }
        } else if n == 0 {
            return;
        }
    }
}

fn sse(event: &Value) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\ndata: {event}\n\ndata: [DONE]\n\n"
    )
}

/// Round i calls `calls[i]` (as call id `c{i}`); after the last it answers "done".
fn model(calls: Vec<(&'static str, Value)>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for (i, s) in l.incoming().enumerate() {
            let Ok(mut s) = s else { return };
            request(&mut s);
            let reply = match calls.get(i) {
                Some((name, args)) => sse(&json!({"choices": [{"delta": {"tool_calls": [
                    {"index": 0, "id": format!("c{i}"), "function": {"name": name, "arguments": args.to_string()}}
                ]}, "finish_reason": "tool_calls"}]})),
                None => sse(
                    &json!({"choices": [{"delta": {"content": "done"}, "finish_reason": "stop"}]}),
                ),
            };
            s.write_all(reply.as_bytes()).ok();
        }
    });
    port
}

fn scratch() -> PathBuf {
    let d = std::env::temp_dir().join(format!("log10-tools-it-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

#[test]
fn every_builtin_tool_runs_through_exec() {
    let base = scratch();
    let (home, ws) = (base.join("home"), base.join("ws"));
    std::fs::create_dir_all(&ws).unwrap();
    put(
        &home.join("skills/demo/SKILL.md"),
        "---\nname: demo\ndescription: A demo skill\n---\nDEMO BODY",
    );
    // An installed, approved unit's skill.
    let files = std::collections::BTreeMap::from([
        ("extension.toml".to_owned(), b"id = \"acme\"\n".to_vec()),
        (
            "skills/plug/SKILL.md".to_owned(),
            b"---\ndescription: A plugin skill\n---\nPLUG BODY".to_vec(),
        ),
    ]);
    let (_, hash) = log10_host::ext::install_files(&home, &[], "test", &files, false).unwrap();
    log10_host::ext::approve(&home, &[], "acme", &hash, &|_| Ok(Default::default())).unwrap();
    put(&ws.join("skilldir/SKILL.md"), "in a folder");
    // The owner lets exec run in full mode (the default cap is normal).
    put(
        &home.join("settings.json"),
        r#"{"exec": {"mode": "full", "approver": "none"}}"#,
    );
    let calls: Vec<(&str, Value)> = vec![
        (
            "write",
            json!({"path": "a.txt", "content": "alpha beta\ngamma\n"}),
        ),
        ("read", json!({"path": "a.txt"})),
        // A directory is listed, not refused (the field log's "not a regular file").
        ("read", json!({"path": "skilldir"})),
        ("glob", json!({"pattern": "*.txt"})),
        ("grep", json!({"pattern": "beta"})),
        (
            "edit",
            json!({"path": "a.txt", "edits": [{"old_string": "gamma", "new_string": "delta"}]}),
        ),
        (
            "bash",
            json!({"command": "echo hello-bash", "timeout_s": 60}),
        ),
        ("demo", json!({})),
        ("plug", json!({})),
    ];
    // What each call's Result must contain.
    let expect = [
        "wrote a.txt",
        "alpha beta",
        "SKILL.md",
        "a.txt",
        "beta",
        "",
        "hello-bash",
        "DEMO BODY",
        "PLUG BODY",
    ];
    let port = model(calls);
    let (h, w) = (home.display().to_string(), ws.display().to_string());
    let mut child = Command::new(env!("CARGO_BIN_EXE_log10"))
        .args([
            "exec",
            "--json",
            "--cell",
            "host",
            "--mode",
            "full",
            "--home",
            &h,
            "--workspace",
            &w,
            "--session",
            SESSION,
            "--",
            "go",
        ])
        .envs([
            ("LOG10_PROVIDER", "openai-chat".to_owned()),
            ("LOG10_MODEL", "m".to_owned()),
            ("LOG10_BASE_URL", format!("http://127.0.0.1:{port}/v1")),
            ("LOG10_API_KEY_ENV", "TOOLS_IT_KEY".to_owned()),
            ("TOOLS_IT_KEY", "x".to_owned()),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(180) {
            child.kill().ok();
            panic!("exec hung");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let o = child.wait_with_output().unwrap();
    let (out, err) = (
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr),
    );
    assert_eq!(o.status.code(), Some(0), "{err}\n{out}");
    assert!(out.contains("turn_done"), "{out}");
    assert_eq!(
        std::fs::read_to_string(ws.join("a.txt")).unwrap(),
        "alpha beta\ndelta\n",
        "write then edit"
    );

    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let store = FsStore::open(home.join("store")).unwrap();
    let entries = rt
        .block_on(store.read(&SessionId(SESSION.into()), Seq(0)))
        .unwrap();
    for (i, want) in expect.iter().enumerate() {
        let id = format!("c{i}");
        let (status, body) = entries
            .iter()
            .find_map(|e| match e {
                Entry::Result {
                    call, status, body, ..
                } if call.0 == id => Some((*status, *body)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no Result for call {i}"));
        let text =
            String::from_utf8_lossy(&rt.block_on(store.get_blob(&body)).unwrap()).to_string();
        assert_eq!(status, Outcome::Ok, "call {i}: {text}");
        assert!(text.contains(want), "call {i} wanted {want:?}: {text}");
    }
    std::fs::remove_dir_all(&base).ok();
}
