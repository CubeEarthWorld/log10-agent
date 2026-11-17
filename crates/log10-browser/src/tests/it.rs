//! The real engine (X1): Edge or Chrome in its own cell, through the egress, against a loopback
//! test site. Mutates ACLs and creates AppContainer profiles; everything is undone at the end.
//! Run with `LOG10_CELL_IT=1 cargo test -p log10-browser -- --ignored --nocapture`.

use super::*;
use crate::cell::{CdpLaunch, engine_dir};
use log10_cell::windows;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct Cleanup {
    home: PathBuf,
    ws: PathBuf,
    base: PathBuf,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        windows::revoke(&self.home, &self.ws).ok();
        windows::uninstall(&self.home).ok();
        windows::delete_session_profile("brit-sess").ok();
        std::fs::remove_dir_all(&self.base).ok();
    }
}

type Seen = Arc<Mutex<Vec<String>>>;

/// A one-request-per-connection HTTP server; `page` answers a request line.
fn site(page: impl Fn(&str, u16) -> (String, String) + Send + 'static) -> (u16, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let s = Arc::clone(&seen);
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { return };
            let mut buf = vec![0u8; 16384];
            let n = c.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let line = req.lines().next().unwrap_or_default().to_owned();
            s.lock().unwrap().push(line.clone());
            let (headers, body) = page(&line, port);
            let r = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                body.len()
            );
            c.write_all(r.as_bytes()).ok();
        }
    });
    (port, seen)
}

fn cell_cmd(home: &Path, ws: &Path, cmd: &str) -> (i32, String) {
    let spec = windows::CellSpec {
        home: home.into(),
        session: "brit-sess".into(),
        workspace: ws.into(),
        argv: vec![
            r"C:\Windows\System32\cmd.exe".into(),
            "/c".into(),
            cmd.into(),
        ],
        ..windows::CellSpec::default()
    };
    let (mut child, _) = windows::enter(&spec).unwrap();
    let mut out = String::new();
    if let Some(mut o) = child.stdout.take() {
        o.read_to_string(&mut out).ok();
    }
    (child.wait().unwrap(), out)
}

#[test]
#[ignore = "mutates ACLs and creates AppContainer profiles; run with LOG10_CELL_IT=1"]
fn the_cdp_engine_runs_in_its_own_cell_through_the_egress() {
    if std::env::var("LOG10_CELL_IT").as_deref() != Ok("1") {
        return;
    }
    let up = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    let base = up.join("log10-browser-it");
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
    // As installed: the engine beside log10, its folder runnable by cells.
    let engine = bin.join("log10-browser-cdp.exe");
    let src_bin = option_env!("CARGO_BIN_EXE_log10-browser-cdp")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::current_exe()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join(format!("log10-browser-cdp{}", std::env::consts::EXE_SUFFIX))
        });
    std::fs::copy(src_bin, &engine).unwrap();
    windows::install(&home, std::slice::from_ref(&bin)).unwrap();
    windows::trust(&home, &ws).unwrap();

    let (b_port, b_seen) = site(|_, _| (String::new(), "<h1>Site B</h1>".into()));
    let (a_port, a_seen) = site(move |line, _| {
        if line.starts_with("POST /post") {
            return (String::new(), "<h1>Posted</h1>".into());
        }
        (
            "Set-Cookie: sid=secret-a; Path=/\r\n".into(),
            format!(
                "<title>A</title><h1>Site A</h1><a href=\"http://127.0.0.1:{b_port}/\">to B</a>\
                 <form method=\"post\" action=\"/post\"><input name=\"q\"><button>Send</button></form>"
            ),
        )
    });
    let a = format!("http://127.0.0.1:{a_port}");
    let b_origin = format!("web:http://127.0.0.1:{b_port}");

    let launch = Rc::new(CdpLaunch {
        home: home.clone(),
        engine,
        browser: None,
        refuse: |_| false,
    });
    let br = extension(launch);
    let gate = Rc::new(FakeGate {
        allow: vec![format!("web:{a}")],
        ..FakeGate::default()
    });
    br.bind(Rc::clone(&gate) as Rc<dyn Gate>);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let find = |text: &str, what: &str| -> u64 {
        let l = text
            .lines()
            .find(|l| l.contains(what))
            .unwrap_or_else(|| panic!("{what} in {text}"));
        l[1..l.find(']').unwrap()].parse().unwrap()
    };
    tokio::task::LocalSet::new().block_on(&rt, async {
        let args = json!({"do": "open", "url": format!("{a}/")});
        let g = grant(TOOL, &web(&a, Class::Read), &args);
        let o = run(&br, args, vec![g]).await;
        println!("open:\n{}", o.model);
        assert_eq!(o.status, log10_proto::Outcome::Ok, "{}", o.model);
        assert!(o.model.contains("# Site A"), "{}", o.model);
        assert!(Labels::of(&[EXTERNAL]).is_subset(&o.labels));

        // The page's link to another origin is asked, refused, and B is never contacted.
        let link = find(&o.model, "link \"to B\"");
        let o = run(&br, json!({"do": "click", "ref": link}), vec![]).await;
        println!("click:\n{}", o.model);
        assert!(o.model.contains("refused: navigation"), "{}", o.model);
        assert!(b_seen.lock().unwrap().is_empty(), "B was reached");

        // A form post is a Commit of the page's origin.
        let o = run(&br, json!({"do": "read"}), vec![]).await;
        let input = find(&o.model, "input:text");
        let send = find(&o.model, "button \"Send\"");
        let o = run(
            &br,
            json!({"do": "type", "ref": input, "text": "hello"}),
            vec![],
        )
        .await;
        assert_eq!(o.status, log10_proto::Outcome::Ok, "{}", o.model);
        let o = run(&br, json!({"do": "click", "ref": send}), vec![]).await;
        println!("submit:\n{}", o.model);
        assert!(
            a_seen
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("POST /post")),
            "{:?}",
            a_seen.lock().unwrap()
        );
        let o = run(&br, json!({"do": "read"}), vec![]).await;
        assert!(o.model.contains("Posted"), "{}", o.model);

        // A screenshot only when asked, to screens.
        let o = run(&br, json!({"do": "shot"}), vec![]).await;
        assert!(
            o.display
                .as_deref()
                .is_some_and(|d| d.starts_with("data:image/png;base64,"))
        );

        // The profile is the engine cell's: the host sees it, the session's cell cannot.
        let profile = engine_dir(&home, &SessionId("s1".into())).join("profile");
        let state = profile.join("Local State");
        assert!(state.is_file(), "no profile at {}", profile.display());
        let (code, out) = cell_cmd(&home, &ws, &format!("type \"{}\"", state.display()));
        println!("session cell reading the profile: exit {code} {out}");
        assert_ne!(
            code, 0,
            "the session's cell read the engine's profile: {out}"
        );
        let (code, _) = cell_cmd(&home, &ws, "echo ok > here.txt");
        assert_eq!(code, 0, "the session's cell itself works");
    });
    let asks = gate.asks.borrow().clone();
    println!("asks: {asks:?}");
    assert!(asks.contains(&format!("Read {b_origin}")), "{asks:?}");
    assert!(asks.contains(&format!("Commit web:{a}")), "{asks:?}");
    // Ending the engine removes its folder.
    drop(br);
    assert!(!engine_dir(&home, &SessionId("s1".into())).exists());
}
