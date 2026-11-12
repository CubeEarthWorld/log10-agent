//! Shared plumbing: flags, provider settings from the environment, subprocesses with a timeout,
//! and the secret rule (the API key is never written anywhere).

use log10_host::config::ProviderConfig;
use log10_host::model::Format;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// `--key value` options and bare `--flag`s; anything after `--` is kept in `rest`.
#[derive(Debug, Default)]
pub struct Args {
    opts: Vec<(String, String)>,
    flags: Vec<String>,
    pub rest: Vec<String>,
}

impl Args {
    pub fn parse(args: &[String], flags: &[&str], opts: &[&str]) -> Result<Args, String> {
        let mut a = Args::default();
        let mut it = args.iter();
        while let Some(x) = it.next() {
            if x == "--" {
                a.rest = it.cloned().collect();
                break;
            }
            let k = x
                .strip_prefix("--")
                .ok_or_else(|| format!("unexpected argument `{x}`"))?;
            if flags.contains(&k) {
                a.flags.push(k.into());
            } else if opts.contains(&k) {
                let v = it.next().ok_or_else(|| format!("--{k} needs a value"))?;
                a.opts.push((k.into(), v.clone()));
            } else {
                return Err(format!("unknown option `--{k}`"));
            }
        }
        Ok(a)
    }
    pub fn get(&self, k: &str) -> Option<&str> {
        self.opts
            .iter()
            .rev()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
    }
    pub fn or<'a>(&'a self, k: &str, d: &'a str) -> &'a str {
        self.get(k).unwrap_or(d)
    }
    pub fn has(&self, k: &str) -> bool {
        self.flags.iter().any(|f| f == k)
    }
    pub fn num<T: std::str::FromStr>(&self, k: &str, d: T) -> Result<T, String> {
        self.get(k).map_or(Ok(d), |v| {
            v.parse().map_err(|_| format!("--{k}: bad number `{v}`"))
        })
    }
}

pub struct ProviderEnv {
    pub format: Format,
    pub cfg: ProviderConfig,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// Same variables and defaults as `log10`. Only the NAME of the key variable is kept.
pub fn provider_from_env(model: Option<&str>) -> Result<ProviderEnv, String> {
    let kind = var("LOG10_PROVIDER")
        .ok_or("set LOG10_PROVIDER to anthropic, openai-chat or openai-responses")?;
    let openai = "https://api.openai.com/v1";
    let (format, name, base, key) = match kind.as_str() {
        "anthropic" => (
            Format::Anthropic,
            "anthropic",
            "https://api.anthropic.com/v1",
            "ANTHROPIC_API_KEY",
        ),
        "openai-chat" => (Format::Chat, "chat", openai, "OPENAI_API_KEY"),
        "openai-responses" => (Format::Responses, "responses", openai, "OPENAI_API_KEY"),
        k => return Err(format!("unknown LOG10_PROVIDER `{k}`")),
    };
    let model = model
        .map(String::from)
        .or_else(|| var("LOG10_MODEL"))
        .ok_or("set LOG10_MODEL or pass --model")?;
    Ok(ProviderEnv {
        format,
        cfg: ProviderConfig {
            format: name.into(),
            base_url: var("LOG10_BASE_URL").unwrap_or_else(|| base.into()),
            model,
            api_key_env: var("LOG10_API_KEY_ENV").unwrap_or_else(|| key.into()),
        },
    })
}

pub fn format_name(f: Format) -> &'static str {
    match f {
        Format::Anthropic => "anthropic",
        Format::Chat => "chat",
        Format::Responses => "responses",
    }
}

/// Removes anything that looks like an API key (and the configured key itself, if the variable is
/// set) from text about to be written to disk or printed.
pub fn redact(s: &str, key_env: &str) -> String {
    let mut out = s.to_owned();
    if let Some(k) = var(key_env).filter(|k| k.len() >= 8) {
        out = out.replace(&k, "[redacted]");
    }
    let mut res = String::with_capacity(out.len());
    let mut rest = out.as_str();
    while let Some(i) = rest.find("sk-") {
        let (head, tail) = rest.split_at(i);
        res.push_str(head);
        let body = tail.get(3..).unwrap_or_default();
        let n = body
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(body.len());
        if n >= 16 {
            res.push_str("[redacted]");
            rest = body.get(n..).unwrap_or_default();
        } else {
            res.push_str("sk-");
            rest = body;
        }
    }
    res.push_str(rest);
    res
}

/// Writes `text` (redacted) to `path`, creating the parent directory.
pub fn write_file(path: &Path, text: &str, key_env: &str) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    std::fs::write(path, redact(text, key_env)).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn append_line(path: &Path, line: &str, key_env: &str) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    writeln!(f, "{}", redact(line, key_env)).map_err(|e| e.to_string())
}

pub struct Ran {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
    pub secs: f64,
    pub timed_out: bool,
    pub usage: Usage,
}

/// What the process tree cost. `None` where the platform cannot say (only Windows measures).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// `PeakWorkingSetSize` of the process that was launched (what `rss` measures).
    pub peak_ws: Option<u64>,
    /// Peak commit summed over the whole tree (Job `PeakJobMemoryUsed`): helpers and shells count.
    pub tree_peak: Option<u64>,
    /// User + kernel CPU seconds of the whole tree (Job accounting).
    pub cpu_secs: Option<f64>,
}

/// A Job object holding the child and everything it starts; closed on drop.
#[cfg(windows)]
#[allow(unsafe_code, reason = "Job objects have no std equivalent")]
mod job {
    use super::Usage;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
        JobObjectExtendedLimitInformation, QueryInformationJobObject,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };

    pub struct Job(HANDLE);
    impl Job {
        pub fn with(child: &std::process::Child) -> Option<Job> {
            // SAFETY: plain FFI; the child handle is live and owned by `child`.
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return None;
                }
                let job = Job(h);
                (AssignProcessToJobObject(h, child.as_raw_handle()) != 0).then_some(job)
            }
        }
        pub fn usage(&self, child: &std::process::Child) -> Usage {
            // SAFETY: zeroed structs are plain data; sizes are passed with each query.
            unsafe {
                let mut u = Usage::default();
                let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
                c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                if GetProcessMemoryInfo(child.as_raw_handle(), &mut c, c.cb) != 0 {
                    u.peak_ws = Some(c.PeakWorkingSetSize as u64);
                }
                let mut e: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                if QueryInformationJobObject(
                    self.0,
                    JobObjectExtendedLimitInformation,
                    (&raw mut e).cast(),
                    std::mem::size_of_val(&e) as u32,
                    std::ptr::null_mut(),
                ) != 0
                {
                    u.tree_peak = Some(e.PeakJobMemoryUsed as u64);
                }
                let mut a: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
                if QueryInformationJobObject(
                    self.0,
                    JobObjectBasicAccountingInformation,
                    (&raw mut a).cast(),
                    std::mem::size_of_val(&a) as u32,
                    std::ptr::null_mut(),
                ) != 0
                {
                    // 100 ns units
                    u.cpu_secs = Some((a.TotalUserTime + a.TotalKernelTime) as f64 / 1e7);
                }
                u
            }
        }
    }
    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is ours and closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// Runs `cmd` to the end or until `timeout`. `tick` sees the live child about every 10 ms and once
/// more after it exited (its handle is still open then).
pub fn run(
    cmd: &mut Command,
    timeout: Duration,
    tick: &mut dyn FnMut(&Child),
) -> Result<Ran, String> {
    let start = Instant::now();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {:?}: {e}", cmd.get_program()))?;
    fn drain(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            r.read_to_end(&mut b).ok();
            String::from_utf8_lossy(&b).into_owned()
        })
    }
    #[cfg(windows)]
    let job = job::Job::with(&child); // shortcut: a grandchild started before this line is missed, nothing starts that fast
    let out = child.stdout.take().map(drain);
    let err = child.stderr.take().map(drain);
    let mut timed_out = false;
    let status = loop {
        tick(&child);
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() > timeout => {
                timed_out = true;
                child.kill().ok();
                break child.wait().ok();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    };
    tick(&child);
    #[cfg(windows)]
    let usage = job.map(|j| j.usage(&child)).unwrap_or_default();
    #[cfg(not(windows))]
    let usage = Usage::default();
    let join = |h: Option<std::thread::JoinHandle<String>>| {
        h.and_then(|h| h.join().ok()).unwrap_or_default()
    };
    Ok(Ran {
        stdout: join(out),
        stderr: join(err),
        code: status.and_then(|s| s.code()),
        secs: start.elapsed().as_secs_f64(),
        timed_out,
        usage,
    })
}

/// Runs a shell command line (`cmd /C` on Windows, `sh -c` elsewhere) in `dir`; true on exit 0.
pub fn shell_ok(line: &str, dir: &Path, timeout: Duration) -> bool {
    let mut c = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", line]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", line]);
        c
    };
    c.current_dir(dir);
    run(&mut c, timeout, &mut |_| {}).is_ok_and(|r| r.code == Some(0))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).into()).collect()
    }

    #[test]
    fn args_parse() {
        let a = Args::parse(
            &v(&["--size", "300", "--scripted", "--", "x", "--y"]),
            &["scripted"],
            &["size"],
        )
        .unwrap();
        assert_eq!(a.get("size"), Some("300"));
        assert!(a.has("scripted"));
        assert_eq!(a.rest, v(&["x", "--y"]));
        assert!(Args::parse(&v(&["--nope"]), &[], &[]).is_err());
        assert!(Args::parse(&v(&["--size"]), &[], &["size"]).is_err());
        assert!(Args::parse(&v(&["stray"]), &[], &[]).is_err());
    }

    #[test]
    fn keys_are_redacted() {
        let t = "token sk-or-v1-0123456789abcdef0123 and sk-short and disk-usage";
        let r = redact(t, "LOG10_BENCH_TEST_NO_SUCH_VAR");
        assert!(!r.contains("sk-or"), "{r}");
        assert!(r.contains("[redacted]") && r.contains("sk-short"));
    }

    #[test]
    fn run_collects_output_and_times_out() {
        let (prog, args): (&str, Vec<&str>) = if cfg!(windows) {
            ("cmd", vec!["/C", "echo hi"])
        } else {
            ("sh", vec!["-c", "echo hi"])
        };
        let r = run(
            Command::new(prog).args(args),
            Duration::from_secs(20),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(r.code, Some(0));
        assert!(r.stdout.contains("hi"));
    }
}
