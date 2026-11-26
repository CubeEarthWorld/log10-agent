//! C4 acceptance: the in-cell relay (started by `exec::serve_stdio` from `LOG10_PROXY_PIPE`)
//! carries `cargo fetch` and `git ls-remote` through the host's async egress pipe, from a
//! real AppContainer, and that the cell's memory cap is enforced and reported. Run with
//! LOG10_CELL_IT=1; needs network and the Rust toolchain.
#![cfg(windows)]
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "integration test diagnostics; the helpers are not #[test] functions"
)]

use log10_cell::exec::Client;
use log10_cell::windows::{
    self, CellSpec, delete_session_profile, egress_pipe, install, revoke, trust, uninstall,
};
use serde_json::json;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::watch;

const SESSION: &str = "relay-it";
/// The cell's memory cap (whole Job, and each command through the executor).
const MEMORY: u64 = 1 << 30;

struct Cleanup {
    home: PathBuf,
    ws: PathBuf,
    dir: PathBuf,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Err(e) = revoke(&self.home, &self.ws) {
            eprintln!("CLEANUP revoke: {e}");
        }
        if let Err(e) = uninstall(&self.home) {
            eprintln!("CLEANUP uninstall: {e}");
        }
        if let Err(e) = delete_session_profile(SESSION) {
            eprintln!("CLEANUP profile: {e}");
        }
        let _ignored = std::fs::remove_dir_all(&self.dir);
    }
}

/// Minimal host egress for the test: one CONNECT per pipe connection, no rules (C3 owns
/// the real proxy). Reads the head, dials the target, then copies both ways.
async fn proxy(mut server: NamedPipeServer, session: String) {
    loop {
        if server.connect().await.is_err() {
            return;
        }
        let next = match egress_pipe(&session, false) {
            Ok(n) => n,
            Err(_) => return,
        };
        let mut c = std::mem::replace(&mut server, next);
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut b = [0u8; 1024];
            let end = loop {
                let n = c.read(&mut b).await.unwrap_or(0);
                if n == 0 || buf.len() > 8192 {
                    return;
                }
                buf.extend_from_slice(b.get(..n).unwrap_or_default());
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break p + 4;
                }
            };
            let head = String::from_utf8_lossy(buf.get(..end).unwrap_or_default()).into_owned();
            let line = head.lines().next().unwrap_or_default().to_owned();
            let parts: Vec<&str> = line.split(' ').collect();
            let target = match parts.as_slice() {
                ["CONNECT", t, _] => (*t).to_owned(),
                _ => {
                    c.write_all(b"HTTP/1.1 405 CONNECT only\r\n\r\n").await.ok();
                    return;
                }
            };
            match TcpStream::connect(&target).await {
                Ok(mut tcp) => {
                    c.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await
                        .ok();
                    tcp.write_all(buf.get(end..).unwrap_or_default()).await.ok();
                    tokio::io::copy_bidirectional(&mut c, &mut tcp).await.ok();
                }
                Err(_) => {
                    c.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await.ok();
                }
            }
        });
    }
}

#[tokio::test]
#[ignore = "real AppContainer, ACLs and network; run with LOG10_CELL_IT=1"]
async fn relay_carries_cargo_and_git() {
    if std::env::var("LOG10_CELL_IT").as_deref() != Ok("1") {
        return;
    }
    let r = tokio::time::timeout(Duration::from_secs(300), run()).await;
    assert!(r.is_ok(), "the relay test timed out");
    r.expect("timeout").expect("relay test");
}

async fn run() -> Result<(), String> {
    let up = PathBuf::from(std::env::var_os("USERPROFILE").ok_or("USERPROFILE")?);
    let base = up.join("log10-relay-it");
    let _ignored = std::fs::remove_dir_all(&base);
    let (home, ws) = (base.join("home"), base.join("ws"));
    std::fs::create_dir_all(ws.join("src")).map_err(|e| e.to_string())?;
    // A tiny project: one small crate, so the fetch is a few requests.
    std::fs::write(
        ws.join("Cargo.toml"),
        "[package]\nname = \"relay-it\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nitoa = \"1\"\n",
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(ws.join("src").join("lib.rs"), "").map_err(|e| e.to_string())?;
    let guard = Cleanup {
        home: home.clone(),
        ws: ws.clone(),
        dir: base.clone(),
    };

    let tools = vec![up.join(".rustup"), up.join(r".cargo\bin")];
    install(&home, &tools).map_err(|e| format!("install: {e}"))?;
    let rep = trust(&home, &ws).map_err(|e| format!("trust: {e}"))?;
    println!("trust: granted={:?} labeled={}", rep.granted, rep.labeled);

    let server = egress_pipe(SESSION, true).map_err(|e| format!("pipe: {e}"))?;
    tokio::spawn(proxy(server, SESSION.into()));

    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let path = std::env::join_paths([
        up.join(r".cargo\bin"),
        PathBuf::from(r"C:\Program Files\Git\cmd"),
        PathBuf::from(&root).join("System32"),
        PathBuf::from(&root).join(r"System32\WindowsPowerShell\v1.0"),
    ])
    .map_err(|e| e.to_string())?;
    let spec = CellSpec {
        home: home.clone(),
        session: SESSION.into(),
        workspace: ws.clone(),
        env: vec![
            ("PATH".into(), path),
            ("RUSTUP_HOME".into(), up.join(".rustup").into()),
            (log10_cell::MEMORY_ENV.into(), MEMORY.to_string().into()),
        ],
        proxy: true,
        memory_bytes: Some(MEMORY),
        argv: vec![env!("CARGO_BIN_EXE_cell-exec").into()],
        ..CellSpec::default()
    };
    let t = std::time::Instant::now();
    let (mut child, report) = windows::enter(&spec).map_err(|e| format!("enter: {e}"))?;
    println!("enter: {:?} report={report:?}", t.elapsed());

    let out = tokio::fs::File::from_std(child.stdout.take().ok_or("stdout")?);
    let inn = tokio::fs::File::from_std(child.stdin.take().ok_or("stdin")?);
    let client = Client::new(out, inn);
    let never = watch::channel(false).1;

    let fetch = client
        .run(
            "bash",
            json!({"command": "cargo fetch", "timeout_s": 240}),
            never.clone(),
        )
        .await;
    println!("cargo fetch: exit={:?} model={:?}", fetch.exit, fetch.model);
    let fetch_ok = fetch.exit == Some(0);

    let ls = client
        .run(
            "bash",
            json!({"command": "git ls-remote https://github.com/octocat/Hello-World HEAD", "timeout_s": 120}),
            never.clone(),
        )
        .await;
    println!("git ls-remote: exit={:?} model={:?}", ls.exit, ls.model);
    let git_ok = ls.exit == Some(0) && ls.model.contains("HEAD");

    // PowerShell's pure .NET calls work even where its FileSystem drives cannot initialize;
    // a script file avoids cmd's quoting rules.
    std::fs::write(
        ws.join("probe.ps1"),
        "try { (New-Object Net.Sockets.TcpClient).Connect('1.1.1.1',443); 'CONNECTED' } catch { 'BLOCKED' }\n",
    )
    .map_err(|e| e.to_string())?;
    let direct = client
        .run(
            "bash",
            json!({"command": "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File probe.ps1"}),
            never.clone(),
        )
        .await;
    println!("direct tcp: {:?}", direct.model);
    let blocked = direct.model.contains("BLOCKED");

    // The cell's memory cap: an allocation past it fails and the result says so.
    std::fs::write(
        ws.join("alloc.ps1"),
        "$x = New-Object byte[] (2GB - 64); if ($x) { 'ALLOC' + 'ATED' }\n",
    )
    .map_err(|e| e.to_string())?;
    let alloc = client
        .run(
            "bash",
            json!({"command": "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File alloc.ps1"}),
            never.clone(),
        )
        .await;
    println!("over the memory cap: {:?}", alloc.model);
    let capped =
        alloc.model.contains("memory limit 1024 MiB") && !alloc.model.contains("ALLOCATED");

    // Close the request stream: the executor finishes and exits; the job then closes.
    drop(client);
    let mut code = None;
    for _ in 0..100 {
        code = child.try_wait().map_err(|e| e.to_string())?;
        if code.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("executor exit: {code:?}");
    drop(child);
    drop(guard);

    if !fetch_ok {
        return Err(format!("cargo fetch failed: {}", fetch.model));
    }
    if !git_ok {
        return Err(format!("git ls-remote failed: {}", ls.model));
    }
    if !blocked {
        return Err(format!("direct TCP was not blocked: {}", direct.model));
    }
    if !capped {
        return Err(format!("the memory cap was not reported: {}", alloc.model));
    }
    Ok(())
}
