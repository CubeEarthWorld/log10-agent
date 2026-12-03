use super::*;
use std::io::{BufRead, BufReader, Read};
use std::process::Command;
use std::time::{Duration, Instant};
use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;

fn spec(ws: &Path) -> CellSpec {
    CellSpec {
        home: ws.join("home"),
        session: "unit".into(),
        workspace: ws.into(),
        argv: vec!["x".into()],
        ..CellSpec::default()
    }
}

#[test]
fn quoting_round_trips_msvc_rules() {
    assert_eq!(quote("abc"), "abc");
    assert_eq!(quote(""), "\"\"");
    assert_eq!(quote("a b"), "\"a b\"");
    assert_eq!(quote(r#"a"b"#), r#""a\"b""#);
    assert_eq!(quote(r"C:\a b\"), r#""C:\a b\\""#);
}

#[test]
fn validate_rejects_unsafe_specs() {
    let ws = Path::new(r"C:\work\ws");
    assert_eq!(spec(ws).validate(), Ok(()));
    let bad = [
        CellSpec {
            session: "a.b".into(),
            ..spec(ws)
        },
        CellSpec {
            session: String::new(),
            ..spec(ws)
        },
        CellSpec {
            workspace: r"C:\".into(),
            ..spec(ws)
        },
        CellSpec {
            workspace: r"C:\Users".into(),
            ..spec(ws)
        },
        CellSpec {
            memory_bytes: Some(0),
            ..spec(ws)
        },
        CellSpec {
            max_processes: Some(0),
            ..spec(ws)
        },
        CellSpec {
            env: vec![("A=B".into(), "1".into())],
            ..spec(ws)
        },
        CellSpec {
            argv: Vec::new(),
            ..spec(ws)
        },
    ];
    for s in bad {
        assert!(s.validate().is_err(), "{s:?}");
    }
}

#[test]
fn env_is_explicit_and_forced_keys_win() {
    let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("tempdir");
    let mut s = spec(d.path());
    s.proxy = true;
    s.env = vec![
        ("Path".into(), r"C:\tools".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "0".into()),
        ("LOG10_PROXY_PIPE".into(), "evil".into()),
    ];
    let host = |k: &str| match k {
        "SystemRoot" => Some(r"C:\Windows".into()),
        "SECRET_TOKEN" => Some("x".into()),
        _ => None,
    };
    let env = cell_env(&s, "log10.cell.unit", host).expect("env");
    let get = |k: &str| {
        env.iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.to_string_lossy().into_owned())
    };
    assert_eq!(get("PATH").as_deref(), Some(r"C:\tools"));
    assert_eq!(get("GIT_CONFIG_NOSYSTEM").as_deref(), Some("1"));
    assert_eq!(get(PROXY_ENV), Some(pipe_name("unit")));
    assert_eq!(get("SECRET_TOKEN"), None);
    assert!(get("TEMP").is_some_and(|t| Path::new(&t).starts_with(d.path())));
    assert_eq!(
        env.iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("path"))
            .count(),
        1
    );
    assert!(d.path().join(r".log10\cell\cargo").is_dir());
    s.proxy = false;
    assert!(
        cell_env(&s, "p", host)
            .expect("env")
            .iter()
            .all(|(k, _)| k != PROXY_ENV)
    );
}

#[test]
fn resolve_finds_exe_on_path() {
    let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("tempdir");
    fs::write(d.path().join("tool.exe"), "").expect("write");
    let env = [("PATH".into(), d.path().as_os_str().to_owned())];
    assert_eq!(
        resolve("tool".as_ref(), &env).expect("found"),
        d.path().join("tool.exe")
    );
    assert!(resolve("absent".as_ref(), &env).is_err());
}

#[test]
fn enter_refuses_an_untrusted_folder() {
    let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("tempdir");
    let mut s = spec(d.path());
    s.home = d.path().join("home");
    let e = enter(&s).expect_err("not trusted");
    assert!(e.to_string().contains("not trusted"), "{e}");
    assert!(!is_trusted(&s.home, d.path()).expect("query"));
    assert!(trusted_folders(&s.home).expect("list").is_empty());
}

/// A read-only workspace: nothing is created in it, the in-workspace folders are not named, and
/// `enter` wants the read record, not the write one (the record itself is tested by the
/// integration test in log10-local, which grants it).
#[test]
fn a_read_only_workspace_is_left_untouched() {
    let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("tempdir");
    let mut s = spec(d.path());
    s.read_only = true;
    s.proxy = true;
    let host = |k: &str| (k == "LOCALAPPDATA").then(|| OsString::from(r"C:\u\AppData\Local"));
    let env = cell_env(&s, "log10.cell.unit", host).expect("env");
    let get = |k: &str| {
        env.iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.to_string_lossy().into_owned())
    };
    assert_eq!(
        get("TEMP").as_deref(),
        Some(r"C:\u\AppData\Local\Packages\log10.cell.unit\AC\Temp")
    );
    for k in ["HOME", "CARGO_HOME"] {
        assert_eq!(get(k), None, "{k}");
    }
    assert!(env.iter().any(|(n, _)| n == PROXY_ENV));
    assert!(!d.path().join(".log10").exists());
    s.home = d.path().join("home");
    let e = enter(&s).expect_err("not granted");
    assert!(e.to_string().contains("not trusted"), "{e}");
    assert!(!is_trusted_read(&s.home, d.path()).expect("query"));
}

// ---------------------------------------------------------------- integration (mutates ACLs)

const SESSION: &str = "it1";

/// Undoes every trust and profile the test created, even when an assertion fails.
struct Cleanup {
    home: PathBuf,
    folders: Vec<PathBuf>,
    dir: PathBuf,
    session: &'static str,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let t = Instant::now();
        for f in &self.folders {
            if let Err(e) = revoke(&self.home, f) {
                eprintln!("CLEANUP revoke {}: {e}", f.display());
            }
        }
        if let Err(e) = delete_session_profile(self.session) {
            eprintln!("CLEANUP delete_session_profile: {e}");
        }
        if let Err(e) = uninstall(&self.home) {
            eprintln!("CLEANUP uninstall: {e}");
        }
        let _ignored = fs::remove_dir_all(&self.dir);
        println!("cleanup: {} ms", t.elapsed().as_millis());
    }
}

fn run(s: &CellSpec) -> (i32, String, String, u128) {
    let t = Instant::now();
    let (mut c, _r) = enter(s).expect("enter");
    let mut err = c.stderr.take().expect("stderr");
    let e = std::thread::spawn(move || {
        let mut v = String::new();
        let _ignored = err.read_to_string(&mut v);
        v
    });
    let mut out = String::new();
    let _ignored = c.stdout.take().expect("stdout").read_to_string(&mut out);
    let code = c.wait().expect("wait");
    (
        code,
        out,
        e.join().unwrap_or_default(),
        t.elapsed().as_millis(),
    )
}

fn icacls(p: &Path) -> String {
    let o = Command::new("icacls").arg(p).output().expect("icacls");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// The label ACEs of a label SDDL. A removed label reads back as a null SACL
/// (`S:NO_ACCESS_CONTROL`) rather than an absent one (`""`); both carry no label and
/// enforce the same (Medium default) integrity, so only the ACEs are compared.
fn label_aces(s: &str) -> String {
    let mut out = String::new();
    for part in s.split("(ML;").skip(1) {
        out.push_str("(ML;");
        out.push_str(part.split(')').next().unwrap_or_default());
        out.push(')');
    }
    out
}

/// S9: Node's MSI folder is closed to AppContainers; the cell runs `node` from log10's copy,
/// without an administrator. It changes ACLs only inside its temporary folder: the workspace is
/// granted by hand (no `trust`, which would add an ACE to each user-owned ancestor), and the
/// session's profile is deleted afterwards.
#[test]
#[ignore = "mutates ACLs in a temporary folder and creates an AppContainer profile; run with LOG10_CELL_IT=1"]
fn node_runs_in_the_cell_from_a_copy() {
    let node = Path::new(r"C:\Program Files\nodejs");
    if std::env::var("LOG10_CELL_IT").as_deref() != Ok("1") || !node.join("node.exe").is_file() {
        return;
    }
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("tempdir");
    let base = tmp.path().to_path_buf();
    let (home, ws) = (base.join("home"), base.join("ws"));
    for d in [&home, &ws] {
        fs::create_dir_all(d).expect("mkdir");
    }
    let _guard = Cleanup {
        home: home.clone(),
        folders: vec![ws.clone()],
        dir: base.clone(),
        session: "it2",
    };
    let cap = capability_sid(&folder_capability(&ws)).expect("cap");
    let e = acl::Entry::new(acl::Scope::Tree, &cap.string().expect("sid"), ws.clone());
    acl::grant(
        &acl::trust_manifest(&home, &ws),
        &e,
        &cap,
        acl::RX,
        windows_sys::Win32::Security::Authorization::GRANT_ACCESS,
    )
    .expect("grant the workspace");
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let path =
        std::env::join_paths([PathBuf::from(&root).join("System32"), node.into()]).expect("path");
    assert_eq!(unavailable_commands(&home, &path), Vec::<String>::new());
    let s = CellSpec {
        home: home.clone(),
        session: "it2".into(),
        workspace: ws.clone(),
        env: vec![("PATH".into(), path)],
        argv: vec!["node".into(), "--version".into()],
        ..CellSpec::default()
    };
    let t = Instant::now();
    let (code, out, err, ms) = run(&s);
    println!("node --version in the cell: exit={code} {ms} ms out={out:?} err={err:?}");
    assert_eq!(code, 0, "{err}");
    assert!(out.trim().starts_with('v'), "{out}");
    let copies: Vec<_> = fs::read_dir(home.join(r"cell\copies"))
        .expect("copies")
        .flatten()
        .collect();
    assert_eq!(copies.len(), 1, "one copy, no temp left");
    // The second session reuses the copy (no copying) and still runs node.
    let t2 = Instant::now();
    let (code, _, err, _) = run(&s);
    println!(
        "first {:?}, second {:?}",
        t.elapsed() - t2.elapsed(),
        t2.elapsed()
    );
    assert_eq!(code, 0, "{err}");
    // The cell may not write into the copy.
    let (_, out, _, _) = run(&CellSpec {
        argv: vec![
            "node".into(),
            "-e".into(),
            "try{require('fs').writeFileSync(require('path').join(require('path').dirname(process.execPath),'x'),'x');console.log('WROTE')}catch(e){console.log('DENIED')}".into(),
        ],
        ..s.clone()
    });
    assert_eq!(out.trim(), "DENIED");
}

#[test]
#[ignore = "mutates ACLs and creates an AppContainer profile; run with LOG10_CELL_IT=1"]
fn cell_end_to_end() {
    if std::env::var("LOG10_CELL_IT").as_deref() != Ok("1") {
        return;
    }
    let up = PathBuf::from(std::env::var_os("USERPROFILE").expect("USERPROFILE"));
    // Under the profile: the ancestors carry an inherited Medium label, so trust must
    // apply the Low label for the cell to write at all.
    let base = up.join("log10-cell-it");
    let _ignored = fs::remove_dir_all(&base);
    let (home, a, b) = (base.join("home"), base.join("A"), base.join("B"));
    for d in [&home, &a, &b] {
        fs::create_dir_all(d).expect("mkdir");
    }
    fs::create_dir_all(a.join("sub")).expect("mkdir");
    fs::write(a.join("a.txt"), "in-a").expect("write");
    fs::write(a.join(".env"), "SECRET=1").expect("write");
    fs::write(a.join("sub").join("id_ed25519"), "key").expect("write");
    fs::write(b.join("b.txt"), "in-b").expect("write");

    // The exact state to restore: DACLs and labels of everything trust will touch.
    let watched: Vec<PathBuf> = [a.clone(), b.clone(), home.clone(), base.clone()]
        .into_iter()
        .chain([
            a.join("a.txt"),
            a.join(".env"),
            a.join("sub"),
            a.join("sub").join("id_ed25519"),
            b.join("b.txt"),
        ])
        .chain(a.ancestors().skip(1).map(Path::to_path_buf))
        .collect();
    let before: Vec<(PathBuf, String, String)> = watched
        .iter()
        .map(|p| (p.clone(), icacls(p), acl::label_sddl(p).expect("label")))
        .collect();

    let guard = Cleanup {
        home: home.clone(),
        folders: vec![a.clone(), b.clone()],
        dir: base.clone(),
        session: SESSION,
    };
    let tools = vec![up.join(".rustup"), up.join(r".cargo\bin")];
    let rep = install(&home, &tools).expect("install");
    println!("toolchain capability {}", rep.capability_sid);

    let t = Instant::now();
    let ra = trust(&home, &a).expect("trust A");
    println!(
        "trust A: {:?} granted={:?} labeled={} ancestors={} hidden={:?}",
        t.elapsed(),
        ra.granted,
        ra.labeled,
        ra.ancestors.len(),
        ra.hidden
    );
    assert!(ra.granted.is_some());
    assert!(
        ra.labeled,
        "the profile's Medium label must force a Low label"
    );
    assert!(ra.hidden.contains(&PathBuf::from(".env")));
    assert!(ra.hidden.contains(&PathBuf::from(r"sub\id_ed25519")));
    let rb = trust(&home, &b).expect("trust B");
    assert_ne!(
        ra.capability_sid, rb.capability_sid,
        "one capability per folder"
    );
    assert!(is_trusted(&home, &a).expect("query"));
    assert_eq!(
        trusted_folders(&home).expect("list"),
        vec![a.clone(), b.clone()]
    );
    let again = trust(&home, &a).expect("trust A again");
    assert!(again.granted.is_none(), "second trust must not walk");

    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let git = PathBuf::from(r"C:\Program Files\Git\cmd");
    let mut path = vec![
        PathBuf::from(&root).join("System32"),
        PathBuf::from(&root).join(r"System32\WindowsPowerShell\v1.0"),
    ];
    if git.is_dir() {
        path.push(git.clone());
    }
    let base_spec = CellSpec {
        home: home.clone(),
        session: SESSION.into(),
        workspace: a.clone(),
        env: vec![("PATH".into(), std::env::join_paths(&path).expect("path"))],
        proxy: false,
        argv: Vec::new(),
        ..CellSpec::default()
    };
    let with = |argv: &[&str]| CellSpec {
        argv: argv.iter().map(OsString::from).collect(),
        ..base_spec.clone()
    };
    let ps = |cmd: &str| {
        with(&[
            "powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            cmd,
        ])
    };
    let check = |name: &str, s: CellSpec, ok: &dyn Fn(i32, &str) -> bool| {
        let (code, out, err, ms) = run(&s);
        let pass = ok(code, &out);
        println!(
            "[{}] {name}: exit={code} {ms} ms out={:?} err={:?}",
            if pass { "PASS" } else { "FAIL" },
            out.trim(),
            err.trim()
        );
        pass
    };

    // Session start: the second one must be under a second (no ACL walk).
    let t1 = Instant::now();
    let (c1, r1) = enter(&with(&["cmd.exe", "/c", "exit", "0"])).expect("enter 1");
    let first = t1.elapsed();
    drop(c1);
    let t2 = Instant::now();
    let (c2, r2) = enter(&with(&["cmd.exe", "/c", "exit", "0"])).expect("enter 2");
    let second = t2.elapsed();
    drop(c2);
    println!("enter first={first:?} second={second:?} report={r2:?}");
    assert!(r1.toolchain);
    assert_eq!(r1.capability, ra.capability_sid);
    let mut results = vec![second < Duration::from_secs(1)];

    results.extend([
        check(
            "read own file",
            ps(&format!(
                "Get-Content -LiteralPath '{}' -Raw",
                a.join("a.txt").display()
            )),
            &|c, o| c == 0 && o.trim() == "in-a",
        ),
        check(
            "write new file (Low label)",
            ps(&format!(
                "Set-Content -LiteralPath '{}' 'made'; Get-Content -LiteralPath '{}' -Raw",
                a.join("new.txt").display(),
                a.join("new.txt").display()
            )),
            &|c, o| c == 0 && o.trim() == "made",
        ),
        check(
            "isolation: A cannot read B",
            ps(&format!(
                "try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop }} catch {{ 'DENIED' }}",
                b.join("b.txt").display()
            )),
            &|_, o| o.trim() == "DENIED",
        ),
        check(
            "secret .env hidden (read)",
            ps(&format!(
                "try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop }} catch {{ 'DENIED' }}",
                a.join(".env").display()
            )),
            &|_, o| o.trim() == "DENIED",
        ),
        check(
            "secret .env hidden (write)",
            ps(&format!(
                "try {{ Add-Content -LiteralPath '{}' 'x' -ErrorAction Stop; 'WROTE' }} catch {{ 'DENIED' }}",
                a.join(".env").display()
            )),
            &|_, o| o.trim() == "DENIED",
        ),
        check(
            "secret key hidden",
            ps(&format!(
                "try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop }} catch {{ 'DENIED' }}",
                a.join(r"sub\id_ed25519").display()
            )),
            &|_, o| o.trim() == "DENIED",
        ),
    ]);
    assert_eq!(
        fs::read_to_string(a.join(".env")).expect("host read"),
        "SECRET=1",
        "the host must still see its own secret"
    );

    // Measurement for the design: does a read-deny ACE alone stop the cell? (The hide
    // mechanism replaces the DACL regardless; W10b found deny does not stop writes.)
    let probe = a.join("probe.txt");
    fs::write(&probe, "probe").expect("write");
    let cap = capability_sid(&folder_capability(&a)).expect("cap");
    acl::set_ace(
        &probe,
        &cap,
        FILE_GENERIC_READ,
        windows_sys::Win32::Security::Authorization::DENY_ACCESS,
        false,
    )
    .expect("deny ace");
    let deny_read_works = check(
        "probe: deny-read ACE alone",
        ps(&format!(
            "try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop }} catch {{ 'DENIED' }}",
            probe.display()
        )),
        &|_, o| o.trim() == "DENIED",
    );
    println!("MEASUREMENT deny-read ACE blocks the cell: {deny_read_works}");
    acl::set_ace(
        &probe,
        &cap,
        0,
        windows_sys::Win32::Security::Authorization::REVOKE_ACCESS,
        false,
    )
    .expect("revoke probe");
    let _ignored = fs::remove_file(&probe);

    if git.is_dir() {
        results.extend([
            // reftable: the files backend stats C:\Users while locking HEAD, and that
            // directory cannot take the ancestor ACE (measured; see the report).
            check(
                "git init",
                with(&["git", "init", "-q", "--ref-format=reftable"]),
                &|c, _| c == 0,
            ),
            check(
                "git commit",
                with(&[
                    "git",
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.invalid",
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    "x",
                ]),
                &|c, _| c == 0,
            ),
        ]);
    }

    // Job limits.
    results.push(check(
        "process limit",
        CellSpec {
            max_processes: Some(3),
            ..ps("$ok=0; try { 1..8 | ForEach-Object { $p=[Diagnostics.Process]::Start('powershell.exe','-NoProfile -Command Start-Sleep 30'); $ok++ } } catch {}; \"spawned $ok\"")
        },
        &|_, o| {
            o.trim()
                .strip_prefix("spawned ")
                .and_then(|n| n.parse::<u32>().ok())
                .is_some_and(|n| n < 8)
        },
    ));
    results.push(check(
        "memory limit",
        CellSpec {
            memory_bytes: Some(256 << 20),
            ..ps("try { $x = New-Object byte[] (512MB); 'ALLOCATED' } catch { 'OOM' }")
        },
        &|_, o| o.trim() == "OOM",
    ));

    // stop() reaps the cell and yields the Stopped proof; the grandchild dies with the job.
    let (mut c, _) = enter(&ps(
        "$p = [Diagnostics.Process]::Start('powershell.exe','-NoProfile -Command Start-Sleep 120'); [Console]::Out.WriteLine($p.Id); [Console]::Out.Flush(); Start-Sleep 120",
    ))
    .expect("enter");
    let mut line = String::new();
    BufReader::new(c.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("pid");
    let pid = line.trim().to_owned();
    let alive = |pid: &str| {
        let o = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("tasklist");
        String::from_utf8_lossy(&o.stdout).contains(pid)
    };
    let before_kill = alive(&pid);
    let stopped = c.stop().expect("stop");
    let g = crate::gitguard::snapshot(&a);
    g.restore(&a, &stopped).expect("restore with the proof");
    std::thread::sleep(Duration::from_millis(300));
    let killed = before_kill && !alive(&pid);
    println!(
        "[{}] stop(): grandchild {pid} alive before={before_kill}, gone after={killed}",
        if killed { "PASS" } else { "FAIL" }
    );
    results.push(killed);
    drop(c);

    // Revocation is exact: every DACL and label back to the recorded state.
    revoke(&home, &a).expect("revoke A");
    revoke(&home, &b).expect("revoke B");
    assert!(!is_trusted(&home, &a).expect("query"));
    let mut exact = true;
    for (p, dacl, label) in &before {
        let (now_dacl, now_label) = (icacls(p), acl::label_sddl(p).expect("label"));
        let same = &now_dacl == dacl && label_aces(&now_label) == label_aces(label);
        exact &= same;
        if !same {
            println!(
                "NOT RESTORED {}: dacl={} label={}",
                p.display(),
                now_dacl == *dacl,
                label_aces(&now_label) == label_aces(label)
            );
        }
    }
    println!(
        "[{}] revoke restores every DACL and label",
        if exact { "PASS" } else { "FAIL" }
    );
    results.push(exact);

    // Crash exactness: trust records before it applies; revoke without any session is exact.
    trust(&home, &a).expect("trust again");
    revoke(&home, &a).expect("revoke after crash-style trust");
    let (now_dacl, now_label) = (icacls(&a), acl::label_sddl(&a).expect("label"));
    let orig = before.iter().find(|(p, _, _)| p == &a).expect("recorded");
    let crash_exact = now_dacl == orig.1 && label_aces(&now_label) == label_aces(&orig.2);
    println!(
        "[{}] revoke is exact without a session",
        if crash_exact { "PASS" } else { "FAIL" }
    );
    results.push(crash_exact);

    drop(guard);
    let profile_dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"))
        .join("Packages")
        .join(profile_name(SESSION));
    println!(
        "profile dir present after cleanup: {}",
        profile_dir.exists()
    );
    assert!(!profile_dir.exists(), "profile left behind");
    assert!(results.iter().all(|r| *r), "results: {results:?}");
}
