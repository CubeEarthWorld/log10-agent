use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::Command;
use std::time::Instant;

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
            protect: vec![r"..\x".into()],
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
fn resolve_and_created_paths() {
    let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("tempdir");
    fs::write(d.path().join("tool.exe"), "").expect("write");
    let env = [("PATH".into(), d.path().as_os_str().to_owned())];
    assert_eq!(
        resolve("tool".as_ref(), &env).expect("found"),
        d.path().join("tool.exe")
    );
    assert!(resolve("absent".as_ref(), &env).is_err());
    let names = [PathBuf::from(".envrc"), PathBuf::from("tool.exe")];
    assert_eq!(
        protected_created(d.path(), &names),
        vec![PathBuf::from("tool.exe")]
    );
}

// ---------------------------------------------------------------- integration (mutates ACLs)

const SESSION: &str = "it1";

/// Removes every ACE and profile the test created, even when an assertion fails.
struct Cleanup {
    home: PathBuf,
    files: Vec<PathBuf>,
    dir: PathBuf,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let t = Instant::now();
        if let Err(e) = remove_session(&self.home, SESSION) {
            eprintln!("CLEANUP remove_session: {e}");
        }
        if let Err(e) = uninstall(&self.home) {
            eprintln!("CLEANUP uninstall: {e}");
        }
        for f in &self.files {
            let _ignored = fs::remove_file(f);
        }
        if std::thread::panicking() {
            let _ignored = fs::remove_dir_all(&self.dir); // else removed after the ACL check
        }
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

/// A file deep in `.rustup` that inherited the install ACE.
fn deep_cargo(tools: &[PathBuf]) -> Option<PathBuf> {
    let t = fs::read_dir(tools.first()?.join("toolchains"))
        .ok()?
        .flatten()
        .next()?;
    Some(t.path().join("bin").join("cargo.exe"))
}

fn icacls(p: &Path) -> String {
    let o = Command::new("icacls").arg(p).output().expect("icacls");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
#[ignore = "mutates ACLs and creates an AppContainer profile; run with LOG10_CELL_IT=1"]
fn cell_end_to_end() {
    if std::env::var("LOG10_CELL_IT").as_deref() != Ok("1") {
        return;
    }
    let up = PathBuf::from(std::env::var_os("USERPROFILE").expect("USERPROFILE"));
    // Under the profile but outside this repo: the repo tree carries an explicit inherited
    // Medium label (NW) that blocks every write from the Low-integrity container.
    let base = up.join("log10-cell-it");
    let _ignored = fs::remove_dir_all(&base);
    let (home, ws, outside) = (base.join("home"), base.join("ws"), base.join("outside"));
    for d in [&home, &ws, &outside] {
        fs::create_dir_all(d).expect("mkdir");
    }
    fs::write(ws.join("hello.txt"), "hi").expect("write");
    fs::write(outside.join("o.txt"), "outside").expect("write");
    let secret = up.join("log10-cell-it-secret.txt");
    fs::write(&secret, "secret").expect("write");
    let junction = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(ws.join("link"))
        .arg(&outside)
        .output()
        .expect("mklink");
    assert!(junction.status.success());

    let python = std::env::var_os("LOCALAPPDATA")
        .map(|l| PathBuf::from(l).join(r"Programs\Python\Python312"))
        .filter(|p| p.is_dir());
    let mut tools = vec![up.join(".rustup"), up.join(r".cargo\bin")];
    tools.extend(python.clone());
    let hello_acl = icacls(&ws.join("hello.txt"));
    let guard = Cleanup {
        home: home.clone(),
        files: vec![secret.clone()],
        dir: base.clone(),
    };
    let rep = install(&home, &tools).expect("install");
    for (p, d) in &rep.granted {
        println!("install {}: {} ms", p.display(), d.as_millis());
    }
    let cap = rep.capability_sid.clone();

    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let mut path = vec![
        up.join(r".cargo\bin"),
        PathBuf::from(r"C:\Program Files\Git\cmd"),
        PathBuf::from(&root).join("System32"),
        PathBuf::from(&root).join(r"System32\WindowsPowerShell\v1.0"),
    ];
    path.extend(python.clone());
    let base_spec = CellSpec {
        home: home.clone(),
        session: SESSION.into(),
        workspace: ws.clone(),
        protect: vec![".envrc".into(), "hello.txt".into()],
        env: vec![
            ("PATH".into(), std::env::join_paths(path).expect("path")),
            ("RUSTUP_HOME".into(), up.join(".rustup").into()),
        ],
        proxy: true,
        argv: Vec::new(),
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
    let (_c, first) = enter(&with(&["cmd.exe", "/c", "exit", "0"])).expect("enter");
    let sid = first.container_sid.clone();
    println!("container {sid} cap {cap} report {first:?}");
    assert!(first.toolchain);
    let link_acl = icacls(&outside);
    assert!(
        !link_acl.contains(&sid),
        "workspace grant followed the junction: {link_acl}"
    );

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
    let mut results = vec![
        check(
            "powershell Get-ChildItem",
            // PowerShell cannot enter a location below C:\Users (W10b): absolute paths only.
            ps(&format!(
                "Get-ChildItem -LiteralPath '{}' -Name",
                ws.display()
            )),
            &|c, o| c == 0 && o.contains("hello.txt"),
        ),
        check("cargo --version", with(&["cargo", "--version"]), &|c, o| {
            c == 0 && o.starts_with("cargo ")
        }),
        check(
            "git init",
            with(&["git", "init", "-q", "--ref-format=reftable"]),
            &|c, _| c == 0,
        ),
    ];
    let created = protected_created(&ws, &first.unprotected);
    println!("created by the cell (to quarantine): {created:?}");
    results.push(created.len() == 2);
    let (_c2, again) = enter(&with(&["cmd.exe", "/c", "exit", "0"])).expect("enter");
    println!("after git init: protected={:?}", again.protected);
    for p in [r".git\config", r".git\hooks"] {
        println!("{}", icacls(&ws.join(p)));
    }
    results.push(again.protected.len() == 3);
    // Re-enter: `.git` exists now, so hooks/config get the deny ACE.
    results.extend([
        check(
            "git commit",
            with(&["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "x"]),
            &|c, _| c == 0,
        ),
        check("git log", with(&["git", "log", "--oneline"]), &|c, o| c == 0 && o.contains('x')),
        check(
            "protected writes denied",
            ps(&format!("$w = '{}'; foreach ($p in '.git\\config','.git\\hooks\\pre-commit','hello.txt') {{ try {{ Add-Content -LiteralPath (Join-Path $w $p) 'x' -ErrorAction Stop; \"WROTE $p\" }} catch {{ \"DENIED $p\" }} }}; try {{ Rename-Item -LiteralPath (Join-Path $w .git) g2 -ErrorAction Stop; 'RENAMED' }} catch {{ 'NORENAME' }}", ws.display())),
            &|_, o| !o.contains("WROTE") && !o.contains("RENAMED") && o.matches("DENIED").count() == 3,
        ),
    ]);
    // What the host sees, independent of what the cell's shell reported.
    let untouched = !fs::read_to_string(ws.join(r".git\config"))
        .unwrap_or_default()
        .contains("\nx")
        && !ws.join(r".git\hooks\pre-commit").exists()
        && fs::read_to_string(ws.join("hello.txt")).ok().as_deref() == Some("hi");
    println!(
        "[{}] protected paths unchanged on the host",
        if untouched { "PASS" } else { "FAIL" }
    );
    results.push(untouched);
    results.extend([
        check(
            "read outside workspace denied",
            ps(&format!("try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop }} catch {{ 'DENIED' }}", secret.display())),
            &|_, o| o.trim() == "DENIED",
        ),
        check(
            "read through junction denied",
            ps(&format!("try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop }} catch {{ 'DENIED' }}", ws.join(r"link\o.txt").display())),
            &|_, o| o.trim() == "DENIED",
        ),
        check(
            "tcp 1.1.1.1:443 blocked",
            ps("try { (New-Object Net.Sockets.TcpClient).Connect('1.1.1.1',443); 'CONNECTED' } catch { 'BLOCKED' }"),
            &|_, o| o.trim() == "BLOCKED",
        ),
    ]);
    if python.is_some() {
        results.push(check(
            "python",
            with(&["python", "-c", "print(1)"]),
            &|c, o| c == 0 && o.trim() == "1",
        ));
    }

    let pipe = egress_pipe(SESSION, true).expect("pipe");
    let server = std::thread::spawn(move || -> io::Result<String> {
        accept(&pipe)?;
        let mut f = File::from(pipe);
        let mut line = String::new();
        BufReader::new(&mut f).read_line(&mut line)?;
        f.write_all(b"pong\n")?;
        Ok(line)
    });
    let pipe_ok = check(
        "egress pipe from inside",
        ps(
            "$n = $env:LOG10_PROXY_PIPE -replace '^\\\\\\\\\\.\\\\pipe\\\\',''; $c = New-Object IO.Pipes.NamedPipeClientStream('.', $n, [IO.Pipes.PipeDirection]::InOut); $c.Connect(5000); $w = New-Object IO.StreamWriter($c); $w.AutoFlush = $true; $w.WriteLine('ping'); (New-Object IO.StreamReader($c)).ReadLine()",
        ),
        &|c, o| c == 0 && o.trim() == "pong",
    );
    if pipe_ok {
        results.push(
            server
                .join()
                .ok()
                .and_then(Result::ok)
                .is_some_and(|l| l.trim() == "ping"),
        );
    } else {
        results.push(false);
    }

    // Grandchild: the payload starts a sleeping powershell, prints its pid, sleeps; dropping the Child closes the job.
    let (mut c, _r) = enter(&ps(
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
    let before = alive(&pid);
    let t = Instant::now();
    drop(c);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let killed = before && !alive(&pid);
    println!(
        "[{}] grandchild {pid} alive before={before}, gone after job close={killed} ({} ms)",
        if killed { "PASS" } else { "FAIL" },
        t.elapsed().as_millis()
    );
    results.push(killed);
    drop(_c);

    drop(guard);
    let mut clean = true;
    let paths: Vec<PathBuf> = [
        ws.clone(),
        ws.join(".git"),
        ws.join(r".git\hooks"),
        ws.join(r".git\config"),
        ws.join("hello.txt"),
        outside.clone(),
        base.clone(),
    ]
    .into_iter()
    .chain(tools.iter().cloned())
    .chain(ws.ancestors().skip(1).map(Path::to_path_buf))
    .chain(deep_cargo(&tools))
    .collect();
    for p in &paths {
        let a = icacls(p);
        let left = a.contains(&sid) || a.contains(&cap);
        clean &= !left;
        println!(
            "acl {}: {}",
            p.display(),
            if left { "ACE LEFT" } else { "clean" }
        );
    }
    let profile_dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"))
        .join("Packages")
        .join(profile_name(SESSION));
    println!(
        "profile dir present after cleanup: {}",
        profile_dir.exists()
    );
    let present = paths.iter().filter(|p| p.exists()).count();
    println!("paths checked: {} of which present: {present}", paths.len());
    let restored = icacls(&ws.join("hello.txt")) == hello_acl;
    let _ignored = fs::remove_dir_all(&base);
    println!("hello.txt ACL identical to before the session: {restored}");
    assert!(
        clean && restored && !profile_dir.exists(),
        "cleanup incomplete"
    );
    assert!(results.iter().all(|r| *r), "results: {results:?}");
}
