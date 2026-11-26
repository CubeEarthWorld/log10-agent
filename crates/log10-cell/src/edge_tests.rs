//! Adversarial edge cases for the cell's tools: what a model issues that the happy-path tests do not.

use crate::testutil::*;
use serde_json::json;
use std::fs;

fn ps(t: &crate::Tools) -> bool {
    t.shell.name() == "powershell"
}

// ---- read ----

#[tokio::test]
async fn read_strips_crlf_and_counts_a_last_line_without_newline() {
    let (d, t) = tools();
    fs::write(d.path().join("c.txt"), "a\r\nb\r\nc").expect("w");
    let o = call(&t, "read", json!({"path": "c.txt"})).await.model;
    assert_eq!(o, "a\nb\nc");
    let o = call(&t, "read", json!({"path": "c.txt", "offset": 3}))
        .await
        .model;
    assert_eq!(o, "c\n[lines 3-3 of 3]");
}

#[tokio::test]
async fn read_offset_past_the_end_says_how_long_the_file_is() {
    let (d, t) = tools();
    fs::write(d.path().join("s.txt"), "1\n2\n").expect("w");
    let o = call(&t, "read", json!({"path": "s.txt", "offset": 3}))
        .await
        .model;
    assert_eq!(o, "error: offset 3 is past the end (2 lines)");
    let o = call(&t, "read", json!({"path": "s.txt", "offset": u64::MAX}))
        .await
        .model;
    assert!(o.contains("past the end (2 lines)"), "{o}");
}

#[tokio::test]
async fn read_blank_lines_are_lines() {
    let (d, t) = tools();
    fs::write(d.path().join("n.txt"), "\n\n\n").expect("w");
    let o = call(
        &t,
        "read",
        json!({"path": "n.txt", "offset": 2, "limit": 1}),
    )
    .await
    .model;
    assert_eq!(o, "\n[lines 2-2 of 3]");
}

#[tokio::test]
async fn read_empty_file_says_so() {
    let (d, t) = tools();
    fs::write(d.path().join("e.txt"), "").expect("w");
    assert_eq!(
        call(&t, "read", json!({"path": "e.txt"})).await.model,
        "(empty file)"
    );
}

/// A minified or binary file with one 30 MB "line" is clipped, counted as one line, and does
/// not need the whole line in memory to say so.
#[tokio::test]
async fn read_one_huge_line_is_clipped_to_the_byte_cap() {
    let (d, t) = tools();
    let mut big = "x".repeat(30 << 20);
    big.push_str("\nsecond\n");
    fs::write(d.path().join("min.js"), &big).expect("w");
    let o = call(&t, "read", json!({"path": "min.js"})).await.model;
    assert!(o.len() < 51 * 1024, "{}", o.len());
    assert!(
        o.ends_with("[lines 1-1 of 2]"),
        "{}",
        o.get(o.len() - 40..).unwrap_or("")
    );
    let o = call(&t, "read", json!({"path": "min.js", "offset": 2}))
        .await
        .model;
    assert_eq!(o, "second\n[lines 2-2 of 2]");
}

/// A line cut at the byte cap never ends in half a character.
#[tokio::test]
async fn read_clips_a_long_multibyte_line_on_a_char_boundary() {
    let (d, t) = tools();
    fs::write(d.path().join("j.txt"), "あ".repeat(40_000)).expect("w");
    let o = call(&t, "read", json!({"path": "j.txt"})).await.model;
    assert!(!o.contains('\u{fffd}') && o.contains('…'), "{}", o.len());
    assert!(!o.starts_with("[not valid UTF-8"));
}

#[tokio::test]
async fn read_through_a_junction_out_of_the_workspace_is_refused() {
    let (d, t) = tools();
    let out = temp();
    fs::write(out.path().join("secret.txt"), "s3cret").expect("w");
    dir_link(out.path(), &d.path().join("leak"));
    let o = call(&t, "read", json!({"path": "leak/secret.txt"}))
        .await
        .model;
    assert!(o.starts_with("error:") && !o.contains("s3cret"), "{o}");
    let o = call(&t, "read", json!({"path": "leak"})).await.model;
    assert!(o.starts_with("error:"), "{o}");
}

/// Windows paths are case-insensitive: the workspace root given with another case (a model
/// often lowercases the drive letter) is still the workspace.
#[cfg(windows)]
#[tokio::test]
async fn absolute_path_with_other_case_is_inside_the_workspace() {
    let (d, t) = tools();
    fs::write(d.path().join("a.txt"), "hi").expect("w");
    let p = d.path().join("a.txt").display().to_string();
    let lower = p.to_lowercase();
    let o = call(&t, "read", json!({"path": lower})).await.model;
    assert_eq!(o, "hi");
    let fwd = p.replace('\\', "/");
    let o = call(&t, "read", json!({"path": fwd})).await.model;
    assert_eq!(o, "hi");
}

// ---- edit ----

async fn edit1(t: &crate::Tools, path: &str, old: &str, new: &str) -> crate::Output {
    call(
        t,
        "edit",
        json!({"path": path, "edits": [{"old_string": old, "new_string": new}]}),
    )
    .await
}

/// In a file with mixed endings, an old_string that matches the bytes as they are is applied.
#[tokio::test]
async fn edit_exact_match_in_a_mixed_ending_file_applies() {
    let (d, t) = tools();
    let f = d.path().join("m.txt");
    fs::write(&f, "a\nb\r\nc\n").expect("w");
    let o = edit1(&t, "m.txt", "a\nb", "A\nB").await;
    assert_eq!(o.model, "edited m.txt (1 replacement)");
    assert_eq!(fs::read_to_string(&f).expect("r"), "A\nB\r\nc\n");
}

#[tokio::test]
async fn edit_crlf_new_string_is_not_doubled() {
    let (d, t) = tools();
    let f = d.path().join("w.txt");
    fs::write(&f, "a\r\nb\r\n").expect("w");
    let o = edit1(&t, "w.txt", "a\r\n", "x\r\ny\r\n").await;
    assert_eq!(o.model, "edited w.txt (1 replacement)");
    assert_eq!(fs::read_to_string(&f).expect("r"), "x\r\ny\r\nb\r\n");
}

#[tokio::test]
async fn edit_keeps_a_utf8_bom() {
    let (d, t) = tools();
    let f = d.path().join("b.cs");
    fs::write(&f, "\u{feff}class A {}\n").expect("w");
    let o = edit1(&t, "b.cs", "class A", "class B").await;
    assert_eq!(o.model, "edited b.cs (1 replacement)");
    assert_eq!(fs::read(&f).expect("r"), "\u{feff}class B {}\n".as_bytes());
}

#[tokio::test]
async fn edit_replace_all_whose_new_contains_old_terminates() {
    let (d, t) = tools();
    let f = d.path().join("r.txt");
    fs::write(&f, "x x x").expect("w");
    let o = call(
        &t,
        "edit",
        json!({"path": "r.txt", "edits": [{"old_string": "x", "new_string": "xx", "replace_all": true}]}),
    )
    .await;
    assert_eq!(o.model, "edited r.txt (3 replacements)");
    assert_eq!(fs::read_to_string(&f).expect("r"), "xx xx xx");
}

#[tokio::test]
async fn edit_non_utf8_file_and_directory_fail_clearly() {
    let (d, t) = tools();
    fs::write(d.path().join("l1.txt"), b"caf\xe9\n").expect("w");
    let o = edit1(&t, "l1.txt", "caf", "bar").await;
    assert_eq!(o.model, "error: l1.txt is not valid UTF-8");
    assert_eq!(fs::read(d.path().join("l1.txt")).expect("r"), b"caf\xe9\n");
    fs::create_dir_all(d.path().join("dir")).expect("d");
    let o = edit1(&t, "dir", "a", "b").await;
    assert!(o.model.starts_with("error: dir"), "{}", o.model);
}

/// A read-only file is not silently replaced (rename over it works on Unix) and stays as it was.
#[tokio::test]
async fn edit_and_write_refuse_a_read_only_file() {
    let (d, t) = tools();
    let f = d.path().join("ro.txt");
    fs::write(&f, "keep\n").expect("w");
    let mut p = fs::metadata(&f).expect("m").permissions();
    p.set_readonly(true);
    fs::set_permissions(&f, p).expect("p");
    let o = edit1(&t, "ro.txt", "keep", "lost").await;
    assert!(o.model.contains("read-only"), "{}", o.model);
    let o = call(&t, "write", json!({"path": "ro.txt", "content": "lost"})).await;
    assert!(o.model.contains("read-only"), "{}", o.model);
    assert_eq!(fs::read_to_string(&f).expect("r"), "keep\n");
    let left: Vec<_> = fs::read_dir(d.path())
        .expect("rd")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("l10tmp"))
        .collect();
    assert!(left.is_empty(), "temp file left behind");
    let mut p = fs::metadata(&f).expect("m").permissions();
    #[allow(clippy::permissions_set_readonly_false, reason = "test cleanup")]
    p.set_readonly(false);
    fs::set_permissions(&f, p).ok();
}

/// Editing a script keeps its executable bit.
#[cfg(unix)]
#[tokio::test]
async fn edit_keeps_the_file_mode() {
    use std::os::unix::fs::PermissionsExt;
    let (d, t) = tools();
    let f = d.path().join("run.sh");
    fs::write(&f, "#!/bin/sh\necho a\n").expect("w");
    fs::set_permissions(&f, fs::Permissions::from_mode(0o755)).expect("p");
    let o = edit1(&t, "run.sh", "echo a", "echo b").await;
    assert_eq!(o.model, "edited run.sh (1 replacement)");
    assert_eq!(
        fs::metadata(&f).expect("m").permissions().mode() & 0o777,
        0o755
    );
    let o = call(
        &t,
        "write",
        json!({"path": "run.sh", "content": "#!/bin/sh\n"}),
    )
    .await;
    assert!(o.model.starts_with("wrote"), "{}", o.model);
    assert_eq!(
        fs::metadata(&f).expect("m").permissions().mode() & 0o777,
        0o755
    );
}

/// A program holding the file open without delete sharing (any C runtime `fopen`) must not
/// make `edit` fail: the rename cannot replace it, so the bytes are written in place.
#[cfg(windows)]
#[tokio::test]
async fn edit_succeeds_while_another_program_holds_the_file_open() {
    use std::os::windows::fs::OpenOptionsExt;
    let (d, t) = tools();
    let f = d.path().join("held.txt");
    fs::write(&f, "old text\n").expect("w");
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1 | 2) // FILE_SHARE_READ | FILE_SHARE_WRITE, as fopen does
        .open(&f)
        .expect("open");
    let o = edit1(&t, "held.txt", "old", "new").await;
    assert_eq!(o.model, "edited held.txt (1 replacement)");
    let o = call(&t, "write", json!({"path": "held.txt", "content": "x"})).await;
    assert_eq!(o.model, "wrote held.txt (1 bytes)");
    drop(held);
    assert_eq!(fs::read_to_string(&f).expect("r"), "x");
    let n = fs::read_dir(d.path())
        .expect("rd")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("l10tmp"))
        .count();
    assert_eq!(n, 0, "temp file left behind");
}

/// The executor sends each result as one JSONL line the host accepts (at most `MAX_LINE`); an
/// edit of a big file must not produce a screen diff that breaks the stream.
#[tokio::test]
async fn edit_of_a_big_file_keeps_the_reply_under_the_line_cap() {
    let (d, t) = tools();
    let f = d.path().join("big.txt");
    let pad = "\u{1}".repeat(600);
    let text: String = (0..9000).map(|i| format!("line {i} x{pad}\n")).collect();
    fs::write(&f, &text).expect("w");
    let t0 = std::time::Instant::now();
    let o = call(
        &t,
        "edit",
        json!({"path": "big.txt", "edits": [{"old_string": " x", "new_string": " y", "replace_all": true}]}),
    )
    .await;
    assert!(o.model.starts_with("edited big.txt"), "{}", o.model);
    assert!(t0.elapsed() < std::time::Duration::from_secs(30));
    let line = crate::exec::reply(1, &o);
    assert!(line.len() <= crate::exec::MAX_LINE, "{}", line.len());
    // Whatever a tool returns, the reply line fits.
    let huge = crate::Output {
        model: "\u{1}".repeat(crate::exec::MAX_LINE),
        display: Some("d".repeat(crate::exec::MAX_LINE)),
        exit: None,
        attachments: Vec::new(),
    };
    assert!(crate::exec::reply(2, &huge).len() <= crate::exec::MAX_LINE);
}

// ---- write ----

#[tokio::test]
async fn write_onto_a_directory_fails_and_leaves_no_temp() {
    let (d, t) = tools();
    fs::create_dir_all(d.path().join("sub")).expect("d");
    let o = call(&t, "write", json!({"path": "sub", "content": "x"})).await;
    assert!(o.model.starts_with("error:"), "{}", o.model);
    assert!(d.path().join("sub").is_dir());
    let n = fs::read_dir(d.path())
        .expect("rd")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("l10tmp"))
        .count();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn write_empty_content_and_unicode_names() {
    let (d, t) = tools();
    let o = call(
        &t,
        "write",
        json!({"path": "空/ファイル.txt", "content": ""}),
    )
    .await;
    assert_eq!(o.model, "wrote 空/ファイル.txt (0 bytes)");
    assert_eq!(fs::read(d.path().join("空/ファイル.txt")).expect("r"), b"");
    let o = call(&t, "write", json!({"path": "../x.txt", "content": "x"})).await;
    assert!(o.model.contains("escapes the workspace"), "{}", o.model);
    let o = call(&t, "write", json!({"path": ".", "content": "x"})).await;
    assert!(o.model.starts_with("error:"), "{}", o.model);
}

// ---- grep / glob ----

#[tokio::test]
async fn grep_anchors_work_on_crlf_files() {
    let (d, t) = tools();
    fs::write(d.path().join("w.txt"), "foo\r\nbar\r\n").expect("w");
    let o = call(&t, "grep", json!({"pattern": "^foo$"})).await.model;
    assert_eq!(o, "w.txt:1:foo");
}

#[tokio::test]
async fn grep_rejects_a_regex_too_big_to_compile_quickly() {
    let (_d, t) = tools();
    let t0 = std::time::Instant::now();
    let o = call(&t, "grep", json!({"pattern": "(\\w{1000}){1000}"}))
        .await
        .model;
    assert!(o.starts_with("error: bad regex"), "{o}");
    assert!(t0.elapsed() < std::time::Duration::from_secs(10));
}

#[tokio::test]
async fn grep_a_single_file_with_a_glob_still_searches_it() {
    let (d, t) = tools();
    fs::write(d.path().join("a.rs"), "needle\n").expect("w");
    let o = call(
        &t,
        "grep",
        json!({"pattern": "needle", "path": "a.rs", "glob": "*.rs"}),
    )
    .await
    .model;
    assert_eq!(o, "a.rs:1:needle");
}

#[tokio::test]
async fn glob_with_a_directory_part() {
    let (d, t) = tools();
    fs::create_dir_all(d.path().join("src/x")).expect("d");
    fs::write(d.path().join("src/a.rs"), "").expect("w");
    fs::write(d.path().join("src/x/b.rs"), "").expect("w");
    fs::write(d.path().join("c.rs"), "").expect("w");
    let o = call(&t, "glob", json!({"pattern": "src/*.rs"})).await.model;
    assert_eq!(o, "src/a.rs");
    let o = call(&t, "glob", json!({"pattern": "src/**/*.rs"}))
        .await
        .model;
    assert_eq!(o, "src/a.rs\nsrc/x/b.rs");
    let o = call(&t, "glob", json!({"pattern": "*.rs", "path": "src"}))
        .await
        .model;
    assert_eq!(o, "src/a.rs\nsrc/x/b.rs");
}

/// On Windows a model writes paths with `\`; a glob with them must not turn into escapes.
#[cfg(windows)]
#[tokio::test]
async fn glob_with_windows_separators() {
    let (d, t) = tools();
    fs::create_dir_all(d.path().join("src")).expect("d");
    fs::write(d.path().join("src/a.rs"), "").expect("w");
    let o = call(&t, "glob", json!({"pattern": "src\\*.rs"}))
        .await
        .model;
    assert_eq!(o, "src/a.rs");
}

#[tokio::test]
async fn grep_reads_non_utf8_lines_and_skips_utf16() {
    let (d, t) = tools();
    fs::write(d.path().join("l.txt"), b"caf\xe9 needle\n").expect("w");
    let utf16: Vec<u8> = "needle\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(d.path().join("u.txt"), utf16).expect("w");
    let o = call(&t, "grep", json!({"pattern": "needle"})).await.model;
    assert!(o.starts_with("l.txt:1:caf"), "{o}");
    assert!(o.contains("[skipped 1 binary"), "{o}");
}

// ---- bash ----

/// A heredoc of 60 KB is past the Windows command-line limit (32767) and half of Linux's
/// per-argument limit; the command still runs.
#[tokio::test]
async fn bash_runs_a_command_longer_than_the_os_command_line_limit() {
    let (d, t) = tools();
    if ps(&t) {
        return;
    }
    let body = "y".repeat(200_000);
    let cmd = format!("cat > big.txt <<'EOF'\n{body}\nEOF\nwc -c < big.txt");
    let o = call(&t, "bash", json!({"command": cmd})).await;
    assert_eq!(o.exit, Some(0), "{}", o.model.get(..300).unwrap_or(""));
    assert!(o.model.contains("200001"), "{}", o.model);
    assert_eq!(
        fs::read_to_string(d.path().join("big.txt"))
            .expect("r")
            .len(),
        200_001
    );
    // The command's file goes with the call.
    let left = fs::read_dir(d.path().join(".log10/out"))
        .map(|r| r.filter_map(Result::ok).count())
        .unwrap_or(0);
    assert_eq!(left, 0);
}

/// PowerShell and cmd cannot run a script without policy changes: a long command fails clearly.
#[tokio::test]
async fn long_command_for_cmd_fails_with_a_clear_message() {
    let d = temp();
    let t = crate::Tools::new(d.path(), ".log10/out", crate::Shell::cmd());
    let o = call(
        &t,
        "bash",
        json!({"command": "echo ".to_owned() + &"y".repeat(40_000)}),
    )
    .await
    .model;
    assert!(o.contains("past the cmd command-line limit"), "{o}");
}

/// The workspace folder was deleted under the session: say that, not "cannot start bash".
#[tokio::test]
async fn bash_in_a_deleted_workspace_says_the_folder_is_gone() {
    let (d, t) = tools();
    let path = d.path().to_owned();
    fs::remove_dir_all(&path).expect("rm");
    let o = call(&t, "bash", json!({"command": "echo hi"})).await.model;
    assert!(o.contains("does not exist"), "{o}");
}

/// Long output of multibyte text is cut between characters, never into U+FFFD.
#[tokio::test]
async fn bash_long_multibyte_output_is_cut_on_char_boundaries() {
    let (_d, t) = tools();
    if ps(&t) {
        return;
    }
    let cmd = "for i in $(seq 1 3000); do printf 'あいうえおかきくけこ'; done";
    let o = call(&t, "bash", json!({"command": cmd, "timeout_s": 300})).await;
    assert_eq!(o.exit, Some(0), "{}", o.model.get(..200).unwrap_or(""));
    assert!(o.model.contains(crate::CUT), "{}", o.model.len());
    assert!(!o.model.contains('\u{fffd}'), "replacement char in output");
}

#[tokio::test]
async fn bash_output_with_nul_bytes_is_not_lost() {
    let (_d, t) = tools();
    if ps(&t) {
        return;
    }
    let o = call(&t, "bash", json!({"command": "printf 'a\\0b'"})).await;
    assert_eq!(o.exit, Some(0));
    assert!(
        o.model.contains("a\0b") || o.model.contains("a\u{fffd}b"),
        "{:?}",
        o.model
    );
}

#[tokio::test]
async fn bash_argv_with_a_missing_program_fails_clearly() {
    let (_d, t) = tools();
    let o = call(&t, "bash", json!({"argv": ["no-such-program-l10"]}))
        .await
        .model;
    assert!(
        o.starts_with("error: cannot start no-such-program-l10"),
        "{o}"
    );
    let o = call(&t, "bash", json!({"argv": ["x", 1]})).await.model;
    assert!(o.contains("argv holds only strings"), "{o}");
}

/// stdin larger than a pipe buffer, to a program that never reads it, does not hang the call.
#[tokio::test]
async fn bash_argv_with_unread_big_stdin_does_not_hang() {
    let (_d, t) = tools();
    let mut argv = vec![t.shell.program.display().to_string()];
    argv.extend(t.shell.args.iter().cloned());
    argv.push(if ps(&t) { "'done'" } else { "echo done" }.to_owned());
    let t0 = std::time::Instant::now();
    let o = call(
        &t,
        "bash",
        json!({"argv": argv, "stdin": "z".repeat(4 << 20), "timeout_s": 60}),
    )
    .await;
    assert_eq!(o.exit, Some(0), "{}", o.model);
    assert!(o.model.contains("done"));
    assert!(t0.elapsed() < std::time::Duration::from_secs(50));
}

#[tokio::test]
async fn job_controls_on_unknown_or_finished_jobs() {
    let (_d, t) = tools();
    let o = call(&t, "bash", json!({})).await.model;
    assert_eq!(o, "no background jobs");
    let o = call(&t, "bash", json!({"job": "j9", "stop": true}))
        .await
        .model;
    assert!(o.starts_with("error: no job `j9`"), "{o}");
    let o = call(&t, "bash", json!({"job": "j9", "wait_s": 1}))
        .await
        .model;
    assert!(o.starts_with("error: no job `j9`"), "{o}");
    let cmd = if ps(&t) { "'x'" } else { "echo x" };
    call(&t, "bash", json!({"command": cmd, "background": true})).await;
    let o = call(&t, "bash", json!({"job": "j1", "wait_s": 60}))
        .await
        .model;
    assert!(o.starts_with("[job j1 exit 0;"), "{o}");
    // Stopping a finished job keeps its result; stopping twice is harmless.
    let o = call(&t, "bash", json!({"job": "j1", "stop": true}))
        .await
        .model;
    assert!(o.starts_with("[job j1 exit 0;"), "{o}");
    let o = call(&t, "bash", json!({"job": "j1", "stop": true}))
        .await
        .model;
    assert!(o.starts_with("[job j1 exit 0;"), "{o}");
}

/// A cancel that arrives while waiting for a job returns at once.
#[tokio::test]
async fn job_wait_returns_on_cancel() {
    let (_d, t) = tools();
    let cmd = if ps(&t) { "Start-Sleep 60" } else { "sleep 60" };
    call(&t, "bash", json!({"command": cmd, "background": true})).await;
    let (tx, rx) = tokio::sync::watch::channel(false);
    let t0 = std::time::Instant::now();
    let run = t.run("bash", json!({"job": "j1", "wait_s": 60}), rx);
    let stop = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        tx.send(true).ok();
    };
    let (o, ()) = tokio::join!(run, stop);
    assert!(o.model.starts_with("[job j1 running;"), "{}", o.model);
    assert!(t0.elapsed() < std::time::Duration::from_secs(30));
    call(&t, "bash", json!({"job": "j1", "stop": true})).await;
}

// ---- exec protocol ----

async fn serve_lines(input: &str) -> Vec<serde_json::Value> {
    let (_d, t) = tools();
    let (mut w, r) = tokio::io::duplex(1 << 20);
    let (out_w, mut out_r) = tokio::io::duplex(8 << 20);
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    w.write_all(input.as_bytes()).await.expect("w");
    drop(w);
    crate::exec::serve(r, out_w, t).await.ok();
    let mut s = String::new();
    out_r.read_to_string(&mut s).await.expect("r");
    s.lines()
        .map(|l| serde_json::from_str(l).expect("json"))
        .collect()
}

#[tokio::test]
async fn exec_skips_garbage_and_answers_bad_requests() {
    let v = serve_lines(
        "not json\n{\"id\":1}\n{\"id\":2,\"tool\":\"nope\"}\n[1,2]\n{\"id\":\"3\",\"tool\":\"read\"}\n{\"id\":4,\"tool\":\"read\",\"args\":\"str\"}\n",
    )
    .await;
    let by = |id: u64| {
        v.iter()
            .find(|x| x["id"] == id)
            .map(|x| x["model"].as_str().unwrap_or("").to_owned())
    };
    assert_eq!(by(1).as_deref(), Some("error: request has no tool"));
    assert_eq!(by(2).as_deref(), Some("error: unknown tool `nope`"));
    assert_eq!(
        by(4).as_deref(),
        Some("error: missing string argument `path`")
    );
    assert_eq!(v.len(), 3, "{v:?}");
}

#[tokio::test]
async fn exec_input_ending_without_newline_is_an_error_not_a_hang() {
    let (_d, t) = tools();
    let (mut w, r) = tokio::io::duplex(1024);
    let (out_w, _out_r) = tokio::io::duplex(1024);
    use tokio::io::AsyncWriteExt;
    w.write_all(b"{\"id\":1,\"tool\":\"read\"")
        .await
        .expect("w");
    drop(w);
    let r = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        crate::exec::serve(r, out_w, t),
    )
    .await
    .expect("no hang");
    assert!(r.is_err());
}

/// A file of 200 MB without a newline reads as one clipped line.
#[tokio::test]
async fn read_a_huge_file_without_newlines() {
    let (d, t) = tools();
    let f = fs::File::create(d.path().join("zeros.bin")).expect("c");
    f.set_len(200 << 20).expect("len");
    drop(f);
    let o = call(&t, "read", json!({"path": "zeros.bin"})).await.model;
    assert!(
        o.starts_with("[not valid UTF-8") || o.starts_with('\0'),
        "{}",
        o.get(..40).unwrap_or("")
    );
    assert!(o.len() < 52 * 1024, "{}", o.len());
    assert!(
        o.ends_with("[lines 1-1 of 1]") || o.ends_with('…'),
        "{}",
        o.get(o.len() - 40..).unwrap_or("")
    );
}

// ---- gitguard ----

fn repo(root: &std::path::Path) {
    for (p, s) in [
        (".git/HEAD", "ref: refs/heads/main\n"),
        (".git/config", "[core]\n"),
        (".git/hooks/pre-commit", "#!/bin/sh\n"),
    ] {
        let p = root.join(p);
        fs::create_dir_all(p.parent().expect("parent")).expect("d");
        fs::write(p, s).expect("w");
    }
}

fn set_ro(p: &std::path::Path, ro: bool) {
    let mut perm = fs::metadata(p).expect("m").permissions();
    #[allow(clippy::permissions_set_readonly_false, reason = "test cleanup")]
    perm.set_readonly(ro);
    fs::set_permissions(p, perm).expect("p");
}

/// The cell changes `config` and then marks it read-only, and adds a read-only hook: the
/// restore still puts both back.
#[test]
fn restore_wins_over_read_only_files_the_cell_made() {
    let d = temp();
    repo(d.path());
    let g = crate::snapshot(d.path());
    let cfg = d.path().join(".git/config");
    fs::write(&cfg, "[core]\nfsmonitor = evil\n").expect("w");
    set_ro(&cfg, true);
    let hook = d.path().join(".git/hooks/post-checkout");
    fs::write(&hook, "evil").expect("w");
    set_ro(&hook, true);
    let pre = d.path().join(".git/hooks/pre-commit");
    set_ro(&pre, true);
    fs::write(d.path().join(".git/hooks/x"), "").ok();
    let r = g.restore(d.path(), &crate::Stopped::confirm());
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(fs::read_to_string(&cfg).expect("r"), "[core]\n");
    assert!(!hook.exists());
    assert!(g.check(d.path()).is_empty(), "{:?}", g.check(d.path()));
}

/// `config` replaced by a directory full of files is put back as the file.
#[test]
fn restore_replaces_a_directory_planted_at_config() {
    let d = temp();
    repo(d.path());
    let g = crate::snapshot(d.path());
    let cfg = d.path().join(".git/config");
    fs::remove_file(&cfg).expect("rm");
    fs::create_dir_all(cfg.join("sub")).expect("d");
    fs::write(cfg.join("sub/f"), "x").expect("w");
    g.restore(d.path(), &crate::Stopped::confirm())
        .expect("restore");
    assert_eq!(fs::read_to_string(&cfg).expect("r"), "[core]\n");
    assert!(g.check(d.path()).is_empty());
}

/// A hook restored after the cell deleted it is executable again, and a mode change alone
/// (making a disabled hook runnable) is seen.
#[cfg(unix)]
#[test]
fn restored_hook_keeps_its_mode_and_mode_changes_are_seen() {
    use std::os::unix::fs::PermissionsExt;
    let d = temp();
    repo(d.path());
    let pre = d.path().join(".git/hooks/pre-commit");
    fs::set_permissions(&pre, fs::Permissions::from_mode(0o755)).expect("p");
    let off = d.path().join(".git/hooks/post-merge");
    fs::write(&off, "#!/bin/sh\n").expect("w");
    fs::set_permissions(&off, fs::Permissions::from_mode(0o644)).expect("p");
    let g = crate::snapshot(d.path());
    fs::remove_file(&pre).expect("rm");
    fs::set_permissions(&off, fs::Permissions::from_mode(0o755)).expect("p");
    assert_eq!(g.check(d.path()).len(), 2, "{:?}", g.check(d.path()));
    g.restore(d.path(), &crate::Stopped::confirm())
        .expect("restore");
    let mode = |p: &std::path::Path| fs::metadata(p).expect("m").permissions().mode() & 0o777;
    assert_eq!(mode(&pre), 0o755);
    assert_eq!(mode(&off), 0o644);
    assert!(g.check(d.path()).is_empty());
}

/// A call under its own cap that passes the session's total (a background job holds the rest)
/// is still told it reached the memory limit.
#[cfg(windows)]
#[tokio::test]
async fn session_wide_memory_limit_is_reported_to_the_call_that_hit_it() {
    let d = temp();
    let t = crate::Tools::new(d.path(), ".log10/out", crate::Shell::powershell())
        .with_memory(Some(512 << 20));
    let ready = d.path().join("ready.txt");
    let hold = format!(
        "$x = New-Object byte[] (300MB); [Array]::Clear($x, 0, $x.Length); Set-Content '{}' 1; Start-Sleep 120",
        ready.display()
    );
    call(&t, "bash", json!({"command": hold, "background": true})).await;
    let t0 = std::time::Instant::now();
    while !ready.exists() && t0.elapsed() < std::time::Duration::from_secs(60) {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(ready.exists(), "the holder did not start");
    let o = call(
        &t,
        "bash",
        json!({"command": "$y = New-Object byte[] (300MB); if ($y) { 'ALLOC' + 'ATED' }"}),
    )
    .await;
    assert!(!o.model.contains("ALLOCATED"), "{}", o.model);
    assert!(
        o.model
            .contains("memory limit 512 MiB of all this session's commands together"),
        "{}",
        o.model
    );
    assert!(!o.model.contains("MiB MiB"), "{}", o.model);
    call(&t, "bash", json!({"job": "j1", "stop": true})).await;
    // Once the holder is gone, the same allocation succeeds and says nothing.
    let o = call(
        &t,
        "bash",
        json!({"command": "$y = New-Object byte[] (300MB); 'fine'"}),
    )
    .await;
    assert!(
        o.model.contains("fine") && !o.model.contains("memory limit"),
        "{}",
        o.model
    );
}
