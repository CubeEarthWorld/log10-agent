//! m0-cell: M0 prototype driver. Subcommands:
//!   caps <dir>                         print the folder's capability SID
//!   grant <cap> <rx|modify> <dir>...   inheritable ACE for capability <cap> (timed walk)
//!   revoke <cap> <dir>...              remove it again (timed walk)
//!   ancestors <cap> <grant|revoke> <dir>  read-attributes ACE on each ancestor, this object only
//!   run --name N [--cap C]... [--proxy] [--path P] [--env K=V]... --cwd D -- EXE ARGS...
//!   relay -- EXE ARGS...               (inside the cell) loopback listener -> egress pipe
//!   probe                              (inside the cell) network reachability checks
//!   delete-profile N
use m0_cell::*;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};
use windows_sys::Win32::Security::Authorization::{GRANT_ACCESS, REVOKE_ACCESS};

const MACHINE_ENV: [&str; 15] = [
    "SystemRoot", "SystemDrive", "windir", "PATHEXT", "COMSPEC", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER", "OS", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "CommonProgramFiles",
    "CommonProgramFiles(x86)", "ProgramData",
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("caps") => caps(&args[1]),
        Some("sid") => capability_sid(&args[1]).map(|s| println!("{}", s.string())),
        Some("grant") => grant(&args[1], &args[2], &args[3..]),
        Some("revoke") => revoke(&args[1], &args[2..]),
        Some("ancestors") => ancestors(&args[1], &args[2] == "grant", Path::new(&args[3])),
        Some("run") => run(&args[1..]),
        Some("relay") => relay(&args[2..]),
        Some("probe") => probe(),
        Some("delete-profile") => delete_profile(&args[1]),
        _ => Err(io::Error::other("usage: see src/main.rs")),
    };
    if let Err(e) = r {
        eprintln!("[m0] error: {e} (os {:?})", e.raw_os_error());
        std::process::exit(101);
    }
}

fn caps(dir: &str) -> io::Result<()> {
    let name = folder_capability(Path::new(dir));
    println!("{name} {}", capability_sid(&name)?.string());
    Ok(())
}

fn grant(cap: &str, mask: &str, dirs: &[String]) -> io::Result<()> {
    let sid = capability_sid(cap)?;
    let mask = if mask == "modify" { MODIFY } else { RX };
    for d in dirs {
        let t = Instant::now();
        set_ace(Path::new(d), &sid, mask, GRANT_ACCESS, true)?;
        eprintln!("[m0] grant {cap} on {d}: {:?}", t.elapsed());
    }
    Ok(())
}

fn revoke(cap: &str, dirs: &[String]) -> io::Result<()> {
    let sid = capability_sid(cap)?;
    for d in dirs {
        let t = Instant::now();
        set_ace(Path::new(d), &sid, 0, REVOKE_ACCESS, true)?;
        eprintln!("[m0] revoke {cap} on {d}: {:?}", t.elapsed());
    }
    Ok(())
}

/// git and PowerShell stat every ancestor; the container can only if some ACE lets it.
fn ancestors(cap: &str, add: bool, dir: &Path) -> io::Result<()> {
    let sid = if cap.starts_with("S-1-") { Sid::parse(cap)? } else { capability_sid(cap)? };
    for a in dir.ancestors().skip(1).filter(|d| d.parent().is_some()) {
        let r = set_ace(a, &sid, ATTR, if add { GRANT_ACCESS } else { REVOKE_ACCESS }, false);
        eprintln!("[m0] ancestor {} {}: {:?}", if add { "grant" } else { "revoke" }, a.display(), r.as_ref().map_err(|e| e.raw_os_error()));
    }
    Ok(())
}

fn delete_profile(n: &str) -> io::Result<()> {
    m0_cell::delete_profile(&format!("m0.cell.{n}"))
}

fn run(a: &[String]) -> io::Result<()> {
    let t0 = Instant::now();
    let (mut name, mut caps, mut proxy, mut path, mut cwd, mut extra) = (String::new(), Vec::new(), false, String::new(), PathBuf::new(), Vec::new());
    let mut i = 0;
    while i < a.len() {
        match a[i].as_str() {
            "--name" => { i += 1; name = a[i].clone() }
            "--cap" => { i += 1; caps.push(a[i].clone()) }
            "--proxy" => proxy = true,
            "--path" => { i += 1; path = a[i].clone() }
            "--cwd" => { i += 1; cwd = a[i].clone().into() }
            "--env" => { i += 1; extra.push(a[i].clone()) }
            "--" => { i += 1; break }
            x => return Err(io::Error::other(format!("bad arg {x}"))),
        }
        i += 1;
    }
    let argv = &a[i..];
    let profile = format!("m0.cell.{name}");
    let sid = create_profile(&profile)?;
    let t_profile = t0.elapsed();
    let cap_sids = caps.iter().map(|c| capability_sid(c)).collect::<io::Result<Vec<_>>>()?;
    let state = cwd.join(".cell");
    let home = state.join("home");
    for d in [state.join("tmp"), state.join("cargo"), home.join("AppData").join("Roaming"), home.join("AppData").join("Local").join("Packages").join(&profile).join("AC").join("Temp")] {
        std::fs::create_dir_all(d)?;
    }
    let mut env: Vec<(OsString, OsString)> = MACHINE_ENV.iter().filter_map(|k| std::env::var_os(k).map(|v| (k.into(), v))).collect();
    let pipe = format!(r"\\.\pipe\m0-egress-{name}");
    // A host-side loopback listener: the cell must NOT reach it.
    let host_listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let host_port = host_listener.local_addr()?.port();
    std::thread::spawn(move || {
        for c in host_listener.incoming() {
            eprintln!("[m0] HOST LOOPBACK LISTENER GOT A CONNECTION: {:?}", c.map(|s| s.peer_addr()));
        }
    });
    let owned = |k: &str, v: &Path| (OsString::from(k), v.as_os_str().to_owned());
    env.extend([
        (OsString::from("PATH"), OsString::from(&path)),
        owned("TEMP", &state.join("tmp")),
        owned("TMP", &state.join("tmp")),
        owned("CARGO_HOME", &state.join("cargo")),
        owned("USERPROFILE", &home),
        owned("HOME", &home),
        owned("APPDATA", &home.join("AppData").join("Roaming")),
        owned("LOCALAPPDATA", &home.join("AppData").join("Local")),
        owned("GIT_CEILING_DIRECTORIES", cwd.parent().unwrap_or(&cwd)),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("M0_HOST_PORT".into(), host_port.to_string().into()),
        ("LOG10_PROXY_PIPE".into(), pipe.clone().into()),
    ]);
    for kv in &extra {
        let (k, v) = kv.split_once('=').ok_or_else(|| io::Error::other("--env K=V"))?;
        env.push((k.into(), v.into()));
    }
    if proxy {
        let sa = pipe_security(&sid)? as usize;
        let pipe = pipe.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().expect("rt");
            if let Err(e) = rt.block_on(serve(pipe, sa)) {
                eprintln!("[m0] proxy stopped: {e}");
            }
        });
        std::thread::sleep(Duration::from_millis(50));
    }
    let t1 = Instant::now();
    let child = launch(&sid, &cap_sids, Path::new(&argv[0]), argv, &env, &cwd)?;
    let t_launch = t1.elapsed();
    let code = child.wait();
    std::thread::sleep(Duration::from_millis(100)); // let the stdio threads drain
    eprintln!("[m0] profile+sid {t_profile:?} launch {t_launch:?} total {:?} exit {code:#x} ({code})", t0.elapsed());
    io::stderr().flush()?;
    std::process::exit(code as i32);
}

/// Host egress: one CONNECT per pipe connection. Prototype: no rules, no address checks.
async fn serve(name: String, sa: usize) -> io::Result<()> {
    let mk = |first: bool| unsafe {
        ServerOptions::new().first_pipe_instance(first).reject_remote_clients(true).create_with_security_attributes_raw(&name, sa as *mut _)
    };
    let mut server = mk(true)?;
    loop {
        server.connect().await?;
        let mut c = std::mem::replace(&mut server, mk(false)?);
        tokio::spawn(async move {
            let mut buf = Vec::with_capacity(1024);
            let mut b = [0u8; 1024];
            let end = loop {
                let n = c.read(&mut b).await.unwrap_or(0);
                if n == 0 || buf.len() > 8192 {
                    return;
                }
                buf.extend_from_slice(&b[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break p + 4;
                }
            };
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let line = head.lines().next().unwrap_or("").to_string();
            let target = match line.split(' ').collect::<Vec<_>>()[..] {
                ["CONNECT", t, _] => t.to_string(),
                _ => {
                    eprintln!("[m0] proxy: refused {line:?}");
                    let _ = c.write_all(b"HTTP/1.1 405 CONNECT only\r\n\r\n").await;
                    return;
                }
            };
            match tokio::net::TcpStream::connect(&target).await {
                Ok(mut tcp) => {
                    let _ = c.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await;
                    let _ = tcp.write_all(&buf[end..]).await;
                    let r = tokio::io::copy_bidirectional(&mut c, &mut tcp).await;
                    eprintln!("[m0] proxy: CONNECT {target} {r:?}");
                }
                Err(e) => {
                    eprintln!("[m0] proxy: CONNECT {target} failed {e}");
                    let _ = c.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                }
            }
        });
    }
}

/// Inside the cell: listen on loopback, forward each connection to the egress pipe, run the payload.
fn relay(argv: &[String]) -> io::Result<()> {
    let pipe = std::env::var("LOG10_PROXY_PIPE").map_err(|_| io::Error::other("no LOG10_PROXY_PIPE"))?;
    let t = Instant::now();
    let l = std::net::TcpListener::bind("127.0.0.1:0").inspect_err(|e| eprintln!("[m0] relay bind failed: {e} (os {:?})", e.raw_os_error()))?;
    let port = l.local_addr()?.port();
    eprintln!("[m0] relay listening on 127.0.0.1:{port} ({:?})", t.elapsed());
    l.set_nonblocking(true)?;
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("rt");
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(l).expect("listener");
            loop {
                let (mut s, peer) = match l.accept().await {
                    Ok(x) => x,
                    Err(e) => return eprintln!("[m0] relay accept failed: {e} (os {:?})", e.raw_os_error()),
                };
                let pipe = pipe.clone();
                tokio::spawn(async move {
                    let mut p = loop {
                        match ClientOptions::new().open(&pipe) {
                            Ok(p) => break p,
                            Err(e) if e.raw_os_error() == Some(231) => tokio::time::sleep(Duration::from_millis(10)).await,
                            Err(e) => return eprintln!("[m0] relay: pipe open failed: {e} (os {:?}) from {peer}", e.raw_os_error()),
                        }
                    };
                    let _ = tokio::io::copy_bidirectional(&mut s, &mut p).await;
                });
            }
        });
    });
    let url = format!("http://127.0.0.1:{port}");
    let st = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .envs(["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy", "CARGO_HTTP_PROXY"].map(|k| (k, url.as_str())))
        .status()?;
    std::process::exit(st.code().unwrap_or(1));
}

fn probe() -> io::Result<()> {
    let try_tcp = |what: &str, addr: &str| {
        let r = addr.parse().map_err(io::Error::other).and_then(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_secs(5)));
        println!("probe {what} {addr}: {}", match r { Ok(_) => "CONNECTED".into(), Err(e) => format!("failed: {e} (os {:?})", e.raw_os_error()) });
    };
    println!("probe dns github.com: {:?}", std::net::ToSocketAddrs::to_socket_addrs("github.com:443").map(|i| i.count()).map_err(|e| (e.to_string(), e.raw_os_error())));
    try_tcp("direct internet", "140.82.112.3:443");
    try_tcp("direct internet", "1.1.1.1:443");
    if let Ok(p) = std::env::var("M0_HOST_PORT") {
        try_tcp("host loopback listener", &format!("127.0.0.1:{p}"));
    }
    match std::net::TcpListener::bind("127.0.0.1:0") {
        Ok(l) => {
            let a = l.local_addr()?;
            println!("probe bind 127.0.0.1: ok {a}");
            let h = std::thread::spawn(move || l.accept().map(|(_, p)| p));
            try_tcp("own loopback (same process)", &a.to_string());
            drop(h);
        }
        Err(e) => println!("probe bind 127.0.0.1: failed {e} (os {:?})", e.raw_os_error()),
    }
    Ok(())
}
