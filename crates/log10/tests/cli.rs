//! Runs the real binary. `--dump-request` must work with no key and an unreachable URL.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]

use std::process::Command;

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_log10"));
    c.env("LOG10_PROVIDER", "openai-chat")
        .env("LOG10_BASE_URL", "http://127.0.0.1:1")
        .env("LOG10_MODEL", "m")
        .env_remove("OPENAI_API_KEY")
        .env_remove("LOG10_EFFORT");
    c
}

#[test]
fn effort_reaches_the_request_only_when_set() {
    let args = ["exec", "--dump-request", "--", "hi"];
    let body = |c: &mut Command| String::from_utf8(c.args(args).output().unwrap().stdout).unwrap();
    assert!(!body(&mut bin()).contains("reasoning_effort"));
    let low = body(bin().env("LOG10_EFFORT", "low"));
    assert!(low.contains(r#""reasoning_effort":"low""#), "{low}");
}

#[test]
fn dump_request_prints_the_body_without_a_model_call() {
    let args = ["exec", "--dump-request", "--", "run the tests"];
    let o = bin().args(args).output().unwrap();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let out = String::from_utf8(o.stdout).unwrap();
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["model"], "m");
    assert!(
        out.contains("<env>") && out.contains("run the tests"),
        "{out}"
    );
}

#[test]
fn usage_errors_exit_2() {
    for args in [&["exec"][..], &["exec", "--bogus", "x"], &["run", "the"]] {
        let o = bin().args(args).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn missing_key_fails_with_exit_1_and_names_the_variable() {
    let exe = std::env::current_exe().unwrap();
    let home = exe
        .parent()
        .unwrap()
        .join(format!("cli-home-{}", std::process::id()));
    let o = bin()
        .args(["exec", "--home"])
        .arg(&home)
        .args(["--workspace", ".", "hi"])
        .output()
        .unwrap();
    let out = String::from_utf8(o.stdout).unwrap();
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(out.contains("OPENAI_API_KEY"), "{out}");
}

#[test]
fn no_sandbox_warns_on_stderr_and_the_default_offers_only_read() {
    let exe = std::env::current_exe().unwrap();
    let home = exe
        .parent()
        .unwrap()
        .join(format!("cli-unconfined-{}", std::process::id()));
    let o = bin()
        .args(["exec", "--no-sandbox", "--home"])
        .arg(&home)
        .args(["--workspace", ".", "hi"])
        .output()
        .unwrap();
    let err = String::from_utf8(o.stderr).unwrap();
    assert!(err.contains("unconfined: tools run as your user"), "{err}");
    let o = bin()
        .args(["exec", "--dump-request", "--", "hi"])
        .output()
        .unwrap();
    assert!(o.stderr.is_empty());
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let names: Vec<&str> = v["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str().or(t["name"].as_str()))
        .collect();
    assert_eq!(names, ["read"]);
    assert!(v.to_string().contains("exec disabled"));
}
