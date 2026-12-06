//! The extensions page's operations (extensions.md §3.2). The list comes from `log10 ext list
//! --json` beside this executable, so the screen sees the units the Host's build registers. What
//! lowers trust runs as the same CLI with no terminal (a front); what raises it (§2.4: install,
//! approve, turning on a unit that brings code, turning off one that votes) runs here only after
//! the person said yes in an OS dialog, never on the page's word.
use log10_host::ext::{self, Manifest, Who};
use log10_ui::msg::{ExtList, ExtOp, ExtRow, ToPage};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

/// The person's yes to a question, outside the page (an OS dialog).
pub(crate) type Confirm = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// A yes/no OS dialog; `None` where this build has none.
pub(crate) fn dialog() -> Option<Confirm> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        Some(Arc::new(|text: &str| {
            rfd::MessageDialog::new()
                .set_title("log10")
                .set_description(text)
                .set_level(rfd::MessageLevel::Warning)
                .set_buttons(rfd::MessageButtons::YesNo)
                .show()
                == rfd::MessageDialogResult::Yes
        }))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}

/// The OS folder picker.
pub(crate) fn pick_folder(initial: Option<&str>) -> Option<String> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        let mut d = rfd::FileDialog::new();
        if let Some(dir) = initial.filter(|p| Path::new(p).is_dir()) {
            d = d.set_directory(dir);
        }
        d.pick_folder().map(|p| p.to_string_lossy().into_owned())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = initial;
        None
    }
}

/// `log10` beside this executable, run on `home` with no terminal: a front (§2.4).
fn cli(home: &Path, args: &[&str], input: Option<&str>) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let log10 = exe
        .parent()
        .ok_or("この実行ファイルにフォルダがありません")?
        .join(format!("log10{}", std::env::consts::EXE_SUFFIX));
    let mut c = Command::new(log10);
    // The page's values after `--`: none of them reads as a flag (`--home`, `--json`).
    c.arg("ext")
        .arg("--home")
        .arg(home)
        .arg("--")
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = c.spawn().map_err(|e| format!("log10: {e}"))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        writeln!(stdin, "{text}").map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let say = |b: &[u8]| String::from_utf8_lossy(b).trim().to_owned();
    if out.status.success() {
        Ok(say(&out.stdout))
    } else {
        Err(say(&out.stderr).trim_start_matches("log10: ").to_owned())
    }
}

pub(crate) fn list(home: &Path) -> Result<ExtList, String> {
    serde_json::from_str(&cli(home, &["list", "--json"], None)?).map_err(|e| e.to_string())
}

/// The built-in units, as the list names them (for the Host's functions).
fn builtins(l: &ExtList) -> Vec<Manifest> {
    l.units
        .iter()
        .filter(|r| r.builtin)
        .map(|r| {
            let mut m = Manifest::builtin(&r.id);
            m.votes = r.votes;
            m.tools = r.code;
            m.front = r.front;
            m
        })
        .collect()
}

fn row<'a>(l: &'a ExtList, id: &str) -> Result<&'a ExtRow, String> {
    l.units
        .iter()
        .find(|r| r.id == id)
        .ok_or_else(|| format!("拡張 `{id}` はありません"))
}

/// What the person reads before approving (§2.2), made from the version `hash` itself (its
/// manifest, files and MCP commands), never from the approved one.
fn card(home: &Path, r: &ExtRow, hash: &str) -> Result<String, String> {
    let (m, files) = ext::version(home, &r.id, hash)?;
    let brings = ext::brings(&files);
    let dir = log10_host::tool::FsHome(home.join(ext::version_dir(&r.id, hash)));
    use std::fmt::Write as _;
    let mut runs = String::new();
    for (name, program, _) in
        log10_ext::mcp::unit_servers(&dir, Some(&dir.0), None, &Default::default())?
    {
        write!(
            &mut runs,
            "\nMCP サーバー {}: {}{}",
            ext::clean(&name, 60),
            ext::clean(&program, 300),
            if ext::unpinned(&program) {
                "（中身は固定されていません）"
            } else {
                ""
            }
        )
        .ok();
    }
    Ok(format!(
        "拡張「{}」{} を承認しますか？\n\nハッシュ: {hash}{}\n出どころ: {}\n持ち込むもの: {}{runs}\n\n承認すると、その文章・道具・役が新しいセッションで使われます。",
        m.name,
        m.version,
        if log10_host::install::official(&r.id, hash) {
            "（公式）"
        } else {
            ""
        },
        if r.source.is_empty() {
            "?".to_owned()
        } else {
            ext::clean(&r.source, 300)
        },
        if brings.is_empty() {
            "なし".to_owned()
        } else {
            brings.join("、")
        }
    ))
}

/// What an operation needs: `Some(question)` when the person must say yes outside the page.
pub(crate) fn question(home: &Path, op: &ExtOp) -> Result<Option<String>, String> {
    Ok(match op {
        ExtOp::Enable { id, on } => {
            let l = list(home)?;
            let r = row(&l, id)?;
            let person = if *on { r.code } else { r.votes };
            person.then(|| {
                if *on {
                    format!(
                        "拡張「{}」を有効にしますか？\n動くもの（{}）を持ち込みます。",
                        r.name,
                        r.brings.join("、")
                    )
                } else {
                    format!(
                        "拡張「{}」を無効にしますか？\n無効にすると、この拡張が締めていた確認が外れます。",
                        r.name
                    )
                }
            })
        }
        ExtOp::Approve { id, hash } => Some(card(home, row(&list(home)?, id)?, hash)?),
        // The page's text as the install will read it, cleaned: the dialog shows what is done.
        ExtOp::Add { source } => Some(format!(
            "{} を拡張として入れますか？\n承認するまで、その中身は何も読まれません。",
            ext::clean(&log10_host::install::Source::parse(source)?.text(), 300)
        )),
        ExtOp::Update { id } => Some(format!(
            "拡張「{}」を出どころから取り直しますか？\n新しいバージョンは承認を待ちます。",
            row(&list(home)?, id)?.id
        )),
        // Picking the folder or the zip in the OS dialog is the person's act.
        ExtOp::List
        | ExtOp::Model { .. }
        | ExtOp::Set { .. }
        | ExtOp::Remove { .. }
        | ExtOp::AddFolder
        | ExtOp::AddZip => None,
    })
}

/// Runs an async step of `log10_host::install` on a runtime of this thread.
fn block<T>(fut: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(fut)
}

/// Installs `source` (a folder, a zip, `github:`, `official:`) as a version waiting for approval.
fn install(home: &Path, l: &ExtList, source: &str) -> Result<(), String> {
    let get = log10_host::fetch::HttpFetch::new().map_err(|e| e.to_string())?;
    block(log10_host::install::add(
        home,
        &builtins(l),
        source,
        &get,
        &log10_ext::units::home_checker(home),
    ))
    .map(drop)
}

/// Runs an operation and answers with the list after it. `person`: the person said yes to
/// [`question`] outside the page.
pub(crate) fn run(home: &Path, op: &ExtOp, person: bool) -> ToPage {
    let done = (|| -> Result<(), String> {
        match op {
            ExtOp::List => Ok(()),
            ExtOp::Enable { id, on } if person => {
                let l = list(home)?;
                ext::set_enabled(home, &builtins(&l), Who::Person, id, *on)
            }
            ExtOp::Enable { id, on } => {
                cli(home, &[if *on { "enable" } else { "disable" }, id], None).map(drop)
            }
            ExtOp::Model { id, on } => {
                cli(home, &["model", id, if *on { "on" } else { "off" }], None).map(drop)
            }
            ExtOp::Set { id, key, value } => {
                let secret = row(&list(home)?, id)?
                    .settings
                    .iter()
                    .any(|s| s.key == *key && s.kind == "secret");
                let text = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                if secret {
                    // On standard input: a key never stands on a command line.
                    cli(home, &["set", id, key], Some(&text)).map(drop)
                } else {
                    cli(home, &["set", id, key, &text], None).map(drop)
                }
            }
            ExtOp::Remove { id } => cli(home, &["remove", id], None).map(drop),
            ExtOp::Approve { id, hash } if person => {
                let l = list(home)?;
                ext::approve(
                    home,
                    &builtins(&l),
                    id,
                    hash,
                    &log10_ext::units::home_checker(home),
                )
            }
            ExtOp::Add { source } if person => install(home, &list(home)?, source),
            ExtOp::Update { id } if person => {
                let l = list(home)?;
                let get = log10_host::fetch::HttpFetch::new().map_err(|e| e.to_string())?;
                block(log10_host::install::update(
                    home,
                    &builtins(&l),
                    id,
                    &get,
                    &log10_ext::units::home_checker(home),
                ))
                .map(drop)
            }
            ExtOp::Approve { .. } | ExtOp::Add { .. } | ExtOp::Update { .. } => {
                Err("この操作はデスクトップのアプリか CLI で行ってください".into())
            }
            ExtOp::AddFolder => match pick_folder(None) {
                Some(dir) => install(home, &list(home)?, &format!("dir:{dir}")),
                None => Ok(()),
            },
            ExtOp::AddZip => match pick_zip() {
                Some(zip) => install(home, &list(home)?, &format!("zip:{zip}")),
                None => Ok(()),
            },
        }
    })();
    match list(home) {
        Ok(list) => ToPage::Ext {
            list,
            error: done.err(),
        },
        Err(e) => ToPage::Ext {
            list: ExtList::default(),
            error: Some(done.err().unwrap_or(e)),
        },
    }
}

/// The OS file picker, for a zip.
fn pick_zip() -> Option<String> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        rfd::FileDialog::new()
            .add_filter("zip", &["zip"])
            .pick_file()
            .map(|p| p.to_string_lossy().into_owned())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}
