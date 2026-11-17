//! m0-shell CASES SHELL [SHELL_FLAG]: runs each case of CASES inside the cell via
//! `m0-cell run`, through `SHELL SHELL_FLAG <command>`, and checks that the combined
//! output contains every `expect` line (and none of the `reject` lines).
//!
//! CASES format: a case starts with `### name`, then `+ text` (must appear) and
//! `- text` (must not appear) lines, then the command lines.
use std::process::Command;
use std::time::Instant;

const M: &str = r"C:\Users\mosim\AndroidStudioProjects\log10-agent\m0";
const MSVC: &str = r"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207";
const SDK: &str = r"C:\Program Files (x86)\Windows Kits\10";
const SDKV: &str = "10.0.22621.0";

struct Case {
    name: String,
    want: Vec<String>,
    reject: Vec<String>,
    cmd: String,
}

fn parse(text: &str) -> Vec<Case> {
    let mut out: Vec<Case> = Vec::new();
    for line in text.lines() {
        if let Some(n) = line.strip_prefix("### ") {
            out.push(Case { name: n.into(), want: vec![], reject: vec![], cmd: String::new() });
        } else if let Some(c) = out.last_mut() {
            match (line.strip_prefix("+ "), line.strip_prefix("- ")) {
                (Some(w), _) if c.cmd.is_empty() => c.want.push(w.into()),
                (_, Some(r)) if c.cmd.is_empty() => c.reject.push(r.into()),
                _ => {
                    c.cmd.push_str(line);
                    c.cmd.push('\n');
                }
            }
        }
    }
    for c in &mut out {
        c.cmd = c.cmd.trim_end().into();
    }
    out
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let cases = parse(&std::fs::read_to_string(&a[1]).expect("cases"));
    let shell = &a[2];
    let flag = a.get(3).map(String::as_str).unwrap_or("-c");
    let ws = format!(r"{M}\ws\a");
    let cap = String::from_utf8(Command::new(format!(r"{M}\tools\bin\m0-cell.exe")).args(["caps", &ws]).output().expect("caps").stdout).unwrap();
    let cap = cap.split(' ').next().unwrap().to_string();
    let path = [
        format!(r"{M}\tools\bin"),
        r"C:\Users\mosim\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin".into(),
        format!(r"{MSVC}\bin\Hostx64\x64"),
        r"C:\Program Files\Git\mingw64\bin".into(),
        r"C:\Users\mosim\AppData\Local\Programs\Python\Python312".into(),
        r"C:\Program Files\nodejs".into(),
        r"C:\Windows\System32".into(),
        r"C:\Windows".into(),
        r"C:\Windows\System32\WindowsPowerShell\v1.0".into(),
    ]
    .join(";");
    let lib = format!(r"{MSVC}\lib\x64;{SDK}\Lib\{SDKV}\ucrt\x64;{SDK}\Lib\{SDKV}\um\x64");
    let inc = format!(r"{MSVC}\include;{SDK}\Include\{SDKV}\ucrt;{SDK}\Include\{SDKV}\um;{SDK}\Include\{SDKV}\shared");
    let (mut pass, mut total_ms) = (0, 0u128);
    for (i, c) in cases.iter().enumerate() {
        let t = Instant::now();
        let out = Command::new(format!(r"{M}\tools\bin\m0-cell.exe"))
            .args(["run", "--name", "p2", "--cap", "m0.toolchain", "--cap", &cap, "--path", &path, "--cwd", &ws])
            .args(["--env", &format!("LIB={lib}"), "--env", &format!("INCLUDE={inc}"), "--env", "RUST_BACKTRACE=0"])
            .args(["--", shell, flag, &c.cmd])
            .output()
            .expect("run");
        let ms = t.elapsed().as_millis();
        total_ms += ms;
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let body: String = text.lines().filter(|l| !l.starts_with("[m0] profile")).collect::<Vec<_>>().join("\n");
        let ok = c.want.iter().all(|w| body.contains(w.as_str())) && !c.reject.iter().any(|r| body.contains(r.as_str()));
        pass += usize::from(ok);
        println!("{:>2} {} {:<28} {ms:>5}ms", i + 1, if ok { "PASS" } else { "FAIL" }, c.name);
        if !ok || std::env::var_os("M0_VERBOSE").is_some() {
            for l in body.lines().take(12) {
                println!("      | {l}");
            }
        }
    }
    println!("{pass}/{} passed, {total_ms}ms total", cases.len());
}
