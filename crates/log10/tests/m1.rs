//! M1 acceptance (workplan §3, §6): the real `log10 exec` binary runs its tools inside the
//! Windows OS cell of a trusted folder. One turn of a scripted model (a loopback openai-chat
//! server) writes a file and runs one command in the cell; the command shows that direct network
//! fails, that writing outside the folder fails, and that the egress carries an allowed host
//! through the gate. The log's chain verifies and the Result names the rule that allowed it.
//!
//! Mutates ACLs (trust, install) and creates an AppContainer profile; everything is undone at
//! the end. Run with `LOG10_CELL_IT=1 cargo test -p log10 --test m1 -- --ignored --nocapture`.
#![cfg(windows)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "integration test"
)]

use log10_host::store::{FsStore, Store};
use log10_proto::{Class, EXTERNAL, Entry, Labels, Pattern, Permit, Rule, Seq, SessionId};
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const SESSION: &str = "m1-it";

/// Undoes every piece of machine state the test creates, even when it fails.
struct Cleanup {
    home: PathBuf,
    ws: PathBuf,
    base: PathBuf,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        use log10_cell::windows;
        let r = [
            ("revoke", windows::revoke(&self.home, &self.ws)),
            ("uninstall", windows::uninstall(&self.home)),
            ("profile", windows::delete_session_profile(SESSION)),
        ];
        for (what, res) in r {
            if let Err(e) = res {
                eprintln!("CLEANUP {what}: {e}");
            }
        }
        if let Err(e) = std::fs::remove_dir_all(&self.base) {
            eprintln!("CLEANUP {}: {e}", self.base.display());
        }
    }
}

/// Reads one HTTP request (head and Content-Length body).
fn request(s: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut b = [0u8; 8192];
    loop {
        let n = s.read(&mut b).unwrap_or(0);
        buf.extend_from_slice(&b[..n]);
        let text = String::from_utf8_lossy(&buf).to_string();
        if let Some(end) = text.find("\r\n\r\n") {
            let len = text
                .to_ascii_lowercase()
                .split("content-length: ")
                .nth(1)
                .and_then(|r| r.split("\r\n").next())
                .and_then(|n| n.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if n == 0 || buf.len() >= end + 4 + len {
                return text;
            }
        } else if n == 0 {
            return text;
        }
    }
}

fn sse(events: &[serde_json::Value]) -> String {
    let mut body = String::new();
    for e in events {
        body.push_str(&format!("data: {e}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");
    format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{body}")
}

/// The scripted model: round 1 asks for `write` then `bash`, every later round says "done".
fn model(command: String, timeout_s: u64) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for (i, s) in l.incoming().enumerate() {
            let Ok(mut s) = s else { return };
            request(&mut s);
            let call = |n: usize, name: &str, args: serde_json::Value| json!({"index": n, "id": format!("c{n}"), "function": {"name": name, "arguments": args.to_string()}});
            let reply = if i == 0 {
                sse(&[json!({"choices": [{"delta": {"tool_calls": [
                    call(0, "write", json!({"path": "out.txt", "content": "written in the cell"})),
                    call(1, "bash", json!({"command": command, "timeout_s": timeout_s})),
                ]}, "finish_reason": "tool_calls"}]})])
            } else {
                sse(&[
                    json!({"choices": [{"delta": {"content": "done"}, "finish_reason": "stop"}]}),
                ])
            };
            s.write_all(reply.as_bytes()).ok();
        }
    });
    port
}

/// The "allowed host": a loopback HTTP server outside the cell.
fn upstream() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            request(&mut s);
            s.write_all(
                b"HTTP/1.1 200 OK\r\ncontent-length: 9\r\nconnection: close\r\n\r\negress-ok",
            )
            .ok();
        }
    });
    port
}

/// Runs `exe args` with `envs` added, killing it after `secs`.
fn run(exe: &Path, args: &[&str], envs: &[(&str, String)], secs: u64) -> std::process::Output {
    let mut c = Command::new(exe);
    c.args(args).envs(envs.iter().map(|(k, v)| (k, v)));
    let mut child = c
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        let late = start.elapsed() > Duration::from_secs(secs);
        if late {
            child.kill().ok();
        }
        assert!(!late, "log10 {args:?} timed out");
        std::thread::sleep(Duration::from_millis(100));
    }
    child.wait_with_output().unwrap()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
    }
}

#[test]
#[ignore = "mutates ACLs and creates an AppContainer profile; run with LOG10_CELL_IT=1"]
fn exec_runs_inside_the_cell_of_a_trusted_folder() {
    if std::env::var("LOG10_CELL_IT").as_deref() != Ok("1") {
        return;
    }
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join(r"..\..\m0\tools\bin");
    assert!(
        shipped.join("brush.exe").is_file(),
        "needs the M0 shell build in m0\\tools\\bin"
    );
    let up = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    // Under the profile: the inherited Medium label forces trust's Low label, the real case.
    let base = up.join("log10-m1-it");
    std::fs::remove_dir_all(&base).ok();
    let (home, ws, bin) = (base.join("home"), base.join("ws"), base.join("bin"));
    for d in [&home, &ws, &bin] {
        std::fs::create_dir_all(d).unwrap();
    }
    let _cleanup = Cleanup {
        home: home.clone(),
        ws: ws.clone(),
        base: base.clone(),
    };
    // log10 as installed: the binary with its `tools\` beside it.
    let exe = bin.join("log10.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_log10"), &exe).unwrap();
    copy_dir(&shipped, &bin.join("tools"));

    // An untrusted folder is refused, never run unconfined.
    let run = |args: &[&str], envs: &[(&str, String)]| run(&exe, args, envs, 300);
    let up_port = upstream();
    let command = format!(
        "cat out.txt; echo; \
         (curl -s -m 5 --noproxy '*' http://127.0.0.1:{up_port}/ && echo direct=open) || echo direct=blocked; \
         echo proxy=$HTTPS_PROXY; curl -sS -m 30 --noproxy '' -p -x \"$HTTPS_PROXY\" http://localhost:{up_port}/ 2>&1; echo; \
         (echo x > ../outside.txt && echo outside=written) || echo outside=refused"
    );
    let m_port = model(command, 120);
    let h = home.display().to_string();
    let w = ws.display().to_string();
    let envs = [
        ("LOG10_PROVIDER", "openai-chat".to_owned()),
        ("LOG10_MODEL", "m".to_owned()),
        ("LOG10_BASE_URL", format!("http://127.0.0.1:{m_port}/v1")),
        ("LOG10_API_KEY_ENV", "M1_FAKE_KEY".to_owned()),
        ("M1_FAKE_KEY", "x".to_owned()),
        ("LOG10_EGRESS_TEST_LOOPBACK", "1".to_owned()),
    ];
    let exec = [
        "exec",
        "--json",
        "--home",
        &h,
        "--workspace",
        &w,
        "--session",
        SESSION,
        "--",
        "go",
    ];
    let o = run(&exec, &envs);
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert_eq!(o.status.code(), Some(1), "untrusted must refuse: {err}");
    assert!(err.contains("not trusted"), "{err}");
    assert!(!ws.join("out.txt").exists());

    let t = Instant::now();
    let o = run(&["trust", "--home", &h, "--own", &w], &[]);
    println!(
        "trust ({:?}): {}{}",
        t.elapsed(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(o.status.success());
    let o = run(&["doctor", "--home", &h], &[]);
    let doc = String::from_utf8_lossy(&o.stdout).to_string();
    println!("doctor: {doc}");
    assert!(doc.contains(&format!("trusted: {w} (own files)")), "{doc}");
    assert!(
        doc.contains("cell may run:") && doc.contains("cell shell: bash"),
        "{doc}"
    );
    // The Operator's rule: the egress may reach `localhost` (also once the session is external).
    let rule = Rule {
        tool: Pattern::Exact("egress".into()),
        target: Pattern::Exact("net:localhost".into()),
        class: Class::Read,
        args: Vec::new(),
        labels: Labels::of(&[EXTERNAL]),
        roles: Vec::new(),
        value: Permit::Allow,
    };
    let settings = json!({"rules": [rule]});
    std::fs::write(home.join("settings.json"), settings.to_string()).unwrap();

    let t = Instant::now();
    let o = run(&exec, &envs);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    println!(
        "exec ({:?}): exit {:?}\nstderr: {err}",
        t.elapsed(),
        o.status.code()
    );
    assert_eq!(o.status.code(), Some(0), "{err}\n{out}");
    assert_eq!(
        std::fs::read_to_string(ws.join("out.txt")).unwrap(),
        "written in the cell"
    );
    assert!(
        !base.join("outside.txt").exists(),
        "the cell wrote outside its folder"
    );

    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let store = FsStore::open(home.join("store")).unwrap();
    // `read` checks every entry against its stored chain link.
    let entries = rt
        .block_on(store.read(&SessionId(SESSION.into()), Seq(0)))
        .unwrap();
    let mut bash = None;
    for e in &entries {
        if let Entry::Result {
            call,
            body,
            labels,
            rules,
            ..
        } = e
            && call.0 == "c1"
        {
            let text = rt.block_on(store.get_blob(body)).unwrap();
            bash = Some((
                String::from_utf8_lossy(&text).to_string(),
                labels.clone(),
                rules.clone(),
            ));
        }
    }
    let (text, labels, rules) = bash.expect("the bash Result");
    println!("bash result:\n{text}\nlabels {labels:?} rules {rules:?}");
    assert!(text.contains("written in the cell"), "{text}");
    assert!(
        text.contains("direct=blocked"),
        "direct network was open: {text}"
    );
    assert!(
        text.contains("egress-ok"),
        "the egress did not carry it: {text}"
    );
    assert!(text.contains("outside=refused"), "{text}");
    assert!(
        labels.0.iter().any(|l| l.0 == EXTERNAL),
        "relayed traffic must be external"
    );
    assert!(
        !rules.is_empty(),
        "the rule that allowed the egress is not logged"
    );
    // doctor undoes everything trust and install recorded.
    let o = run(&["doctor", "--home", &h, "--uninstall"], &[]);
    let doc = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(o.status.success() && doc.contains("uninstalled"), "{doc}");
    assert!(
        !doc.contains("trusted: ") && !doc.contains("cell may run:"),
        "{doc}"
    );
}

/// Once, by hand: real package registries through the egress from inside the cell, for a
/// folder trusted as "from outside". Prints each tool's exit; asserts only the external label.
/// Run with `LOG10_NET_IT=1 cargo test -p log10 --test m1 net -- --ignored --nocapture`.
#[test]
#[ignore = "real network, ACLs, toolchain grants (minutes); run with LOG10_NET_IT=1"]
fn net_registries_work_through_the_egress() {
    if std::env::var("LOG10_NET_IT").as_deref() != Ok("1") {
        return;
    }
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join(r"..\..\m0\tools\bin");
    let up = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    let base = up.join("log10-net-it");
    std::fs::remove_dir_all(&base).ok();
    let (home, ws, bin) = (base.join("home"), base.join("ws"), base.join("bin"));
    for d in [&home, &ws.join("src"), &bin] {
        std::fs::create_dir_all(d).unwrap();
    }
    let _cleanup = Cleanup {
        home: home.clone(),
        ws: ws.clone(),
        base: base.clone(),
    };
    let exe = bin.join("log10.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_log10"), &exe).unwrap();
    copy_dir(&shipped, &bin.join("tools"));
    std::fs::write(
        ws.join("Cargo.toml"),
        "[package]\nname = \"net-it\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nitoa = \"1\"\n",
    )
    .unwrap();
    std::fs::write(ws.join("src").join("lib.rs"), "").unwrap();
    let (h, w) = (home.display().to_string(), ws.display().to_string());
    let python = up.join(r"AppData\Local\Programs\Python\Python312");
    let mut trust = vec!["trust", "--home", &h, "--external"];
    let tc: Vec<String> = [up.join(".rustup"), up.join(r".cargo\bin"), python.clone()]
        .iter()
        .filter(|p| p.is_dir())
        .map(|p| p.display().to_string())
        .collect();
    for t in &tc {
        trust.extend(["--toolchain", t.as_str()]);
    }
    trust.push(&w);
    let t = Instant::now();
    let o = run(&exe, &trust, &[], 1800);
    println!(
        "trust ({:?}): {}{}",
        t.elapsed(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(o.status.success());
    let hosts = [
        "index.crates.io",
        "static.crates.io",
        "github.com",
        "pypi.org",
        "files.pythonhosted.org",
        "registry.npmjs.org",
    ];
    let rules: Vec<Rule> = hosts
        .iter()
        .map(|host| Rule {
            tool: Pattern::Exact("egress".into()),
            target: Pattern::Exact(format!("net:{host}")),
            class: Class::Read,
            args: Vec::new(),
            labels: Labels::of(&[EXTERNAL]),
            roles: Vec::new(),
            value: Permit::Allow,
        })
        .collect();
    std::fs::write(
        home.join("settings.json"),
        json!({"rules": rules}).to_string(),
    )
    .unwrap();
    let py = python.join("python.exe").display().to_string();
    let command = format!(
        "cargo fetch > o1 2>&1; echo cargo=$?; tail -n 3 o1; \
         git ls-remote https://github.com/octocat/Hello-World HEAD > o2 2>&1; echo git=$?; tail -n 2 o2; \
         \"{py}\" -m pip download --no-deps --no-cache-dir -d dl six==1.16.0 > o3 2>&1; echo pip=$?; tail -n 2 o3; \
         node \"C:\\Program Files\\nodejs\\node_modules\\npm\\bin\\npm-cli.js\" view left-pad version > o4 2>&1; echo npm=$?; tail -n 2 o4"
    );
    let m_port = model(command, 900);
    let envs = [
        ("LOG10_PROVIDER", "openai-chat".to_owned()),
        ("LOG10_MODEL", "m".to_owned()),
        ("LOG10_BASE_URL", format!("http://127.0.0.1:{m_port}/v1")),
        ("LOG10_API_KEY_ENV", "M1_FAKE_KEY".to_owned()),
        ("M1_FAKE_KEY", "x".to_owned()),
    ];
    let exec = [
        "exec",
        "--json",
        "--home",
        &h,
        "--workspace",
        &w,
        "--session",
        SESSION,
        "--",
        "go",
    ];
    let t = Instant::now();
    let o = run(&exe, &exec, &envs, 1200);
    println!(
        "exec ({:?}): exit {:?} {}",
        t.elapsed(),
        o.status.code(),
        String::from_utf8_lossy(&o.stderr)
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let store = FsStore::open(home.join("store")).unwrap();
    let entries = rt
        .block_on(store.read(&SessionId(SESSION.into()), Seq(0)))
        .unwrap();
    for e in &entries {
        if let Entry::Result { call, body, .. } = e
            && call.0 == "c1"
        {
            let text = rt.block_on(store.get_blob(body)).unwrap();
            println!("bash result:\n{}", String::from_utf8_lossy(&text));
        }
    }
    // A folder from outside: the session is external before any tool ran.
    let first_external = entries.iter().position(|e| match e {
        Entry::Said { labels, .. } | Entry::Result { labels, .. } => {
            labels.0.iter().any(|l| l.0 == EXTERNAL)
        }
        _ => false,
    });
    let first_result = entries
        .iter()
        .position(|e| matches!(e, Entry::Result { .. }));
    assert!(
        first_external < first_result && first_external.is_some(),
        "{entries:?}"
    );
}
