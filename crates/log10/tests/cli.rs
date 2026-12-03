//! Runs the real binary: usage, the roles, doctor, and the cell executor's JSONL protocol.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn bin() -> Command {
    bin_exe(std::path::Path::new(env!("CARGO_BIN_EXE_log10")))
}

/// The test binary at an explicit path, with the same environment.
fn bin_exe(exe: &std::path::Path) -> Command {
    let mut c = Command::new(exe);
    c.env("LOG10_PROVIDER", "openai-chat")
        .env("LOG10_BASE_URL", "http://127.0.0.1:1")
        .env("LOG10_MODEL", "m")
        .env_remove("OPENAI_API_KEY")
        .env_remove("LOG10_EFFORT");
    c
}

/// Runs a command to its end, but never longer than a minute: a test must not hang the run.
trait Timed {
    fn timed(&mut self) -> std::process::Output;
}

impl Timed for Command {
    fn timed(&mut self) -> std::process::Output {
        let child = self
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let id = child.id();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(child.wait_with_output()).ok());
        let r = rx.recv_timeout(std::time::Duration::from_secs(60));
        if r.is_err() {
            kill(id);
        }
        r.expect("the command did not finish in 60s").unwrap()
    }
}

fn kill(pid: u32) {
    #[cfg(windows)]
    let mut k = Command::new("taskkill");
    #[cfg(windows)]
    k.args(["/F", "/T", "/PID", &pid.to_string()]);
    #[cfg(not(windows))]
    let mut k = Command::new("kill");
    #[cfg(not(windows))]
    k.args(["-9", &pid.to_string()]);
    k.output().ok();
}

fn scratch(name: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let d = exe
        .parent()
        .unwrap()
        .join(format!("cli-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn usage_errors_exit_2() {
    for args in [
        &["exec"][..],
        &["exec", "--bogus", "x"],
        &["run", "the"],
        &["--role", "agent"],
        &["--role"],
        &["exec", "--mode", "auto", "hi"],
    ] {
        let o = bin().args(args).timed();
        assert_eq!(o.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn the_tui_without_a_terminal_ends_instead_of_waiting() {
    // `[]` with no console opens the GUI beside the exe; the GUI is resident and inherits this
    // harness's output pipe, so the wait would be on a window that never closes. The no-console
    // fallback is still exercised where the GUI is absent: the log10 binary copied bare.
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_log10"));
    let alone = std::env::temp_dir().join(format!("log10-cli-nogui-{}", std::process::id()));
    std::fs::create_dir_all(&alone).unwrap();
    let copy = alone.join(exe.file_name().unwrap());
    std::fs::copy(exe, &copy).unwrap();
    let mut tui = bin();
    let o1 = tui.args(["tui"]).timed();
    let o2 = bin_exe(&copy).args(std::iter::empty::<&str>()).timed();
    assert!(o1.status.code().is_some());
    assert!(o2.status.code().is_some());
    std::fs::remove_dir_all(&alone).ok();
}

#[test]
fn ext_lists_the_builtin_extension() {
    let o = bin().arg("ext").timed();
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(o.stdout).unwrap().lines().next(),
        Some("files (built in): on")
    );
}

#[test]
fn doctor_reports_the_home_without_repairing_it() {
    let home = scratch("doctor");
    std::fs::write(home.join("config.json"), "{}").unwrap();
    let o = bin().args(["doctor", "--home"]).arg(&home).timed();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let out = String::from_utf8(o.stdout).unwrap();
    assert!(out.contains(&home.display().to_string()), "{out}");
    assert!(out.contains("config.json: yes"), "{out}");
    assert!(out.contains("settings.json: no"), "{out}");
    assert!(out.contains("keys: no"), "{out}");
    assert!(out.contains("0 sessions"), "{out}");
    assert!(out.contains("resident host: none"), "{out}");
    #[cfg(windows)]
    assert!(
        out.to_lowercase().contains(r"\system32: visible"),
        "each PATH folder is classified: {out}"
    );
    assert!(!home.join("store").exists(), "doctor created the store");
    assert!(!home.join("cell").exists(), "doctor copied or granted");
    assert!(!home.join("settings.json").exists(), "doctor repaired");
}

#[test]
fn missing_key_fails_with_exit_1_and_names_the_variable() {
    let home = scratch("nokey");
    let ws = scratch("nokey-ws");
    // `--cell host` runs unconfined: fine in a fresh temp folder, and it needs no trust.
    let o = bin()
        .args(["exec", "--cell", "host", "--home"])
        .arg(&home)
        .arg("--workspace")
        .arg(&ws)
        .arg("hi")
        .timed();
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    let err = String::from_utf8(o.stderr).unwrap();
    assert!(err.contains("OPENAI_API_KEY"), "{err}");
}

#[test]
fn json_mode_ends_with_turn_done_even_on_failure() {
    let home = scratch("jsonfail");
    let ws = scratch("jsonfail-ws");
    let o = bin()
        .args(["exec", "--cell", "host", "--json", "--home"])
        .arg(&home)
        .arg("--workspace")
        .arg(&ws)
        .arg("hi")
        .timed();
    assert_eq!(o.status.code(), Some(1));
    let out = String::from_utf8(o.stdout).unwrap();
    let last = out.lines().last().unwrap();
    let ev: serde_json::Value = serde_json::from_str(last).unwrap();
    assert!(ev["turn_done"]["outcome"]["failed"].is_object(), "{last}");
}

#[test]
fn cell_exec_speaks_the_exec_protocol() {
    use std::io::BufRead;
    let ws = scratch("cell");
    let mut child = bin()
        .args(["--role", "cell-exec"])
        .current_dir(&ws)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = done.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(60));
        if !flag.load(std::sync::atomic::Ordering::SeqCst) {
            kill(pid);
        }
    });
    let mut stdin = child.stdin.take().unwrap();
    let mut rd = std::io::BufReader::new(child.stdout.take().unwrap());
    // Calls run concurrently: wait for each reply before sending the next request.
    let call = |stdin: &mut std::process::ChildStdin,
                rd: &mut std::io::BufReader<std::process::ChildStdout>,
                req: &[u8]|
     -> serde_json::Value {
        stdin.write_all(req).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        rd.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let r1 = call(
        &mut stdin,
        &mut rd,
        b"{\"id\":1,\"tool\":\"write\",\"args\":{\"path\":\"a.txt\",\"content\":\"hi\"}}\n",
    );
    assert_eq!(r1["id"], 1);
    assert!(!r1["model"].as_str().unwrap().starts_with("error:"), "{r1}");
    let r2 = call(
        &mut stdin,
        &mut rd,
        b"{\"id\":2,\"tool\":\"read\",\"args\":{\"path\":\"a.txt\"}}\n",
    );
    assert_eq!(r2["id"], 2);
    assert_eq!(r2["model"], "hi");
    drop(stdin);
    let status = child.wait().unwrap();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(status.success(), "{status:?}");
    assert_eq!(std::fs::read_to_string(ws.join("a.txt")).unwrap(), "hi");
}
