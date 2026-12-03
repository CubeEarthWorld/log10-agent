//! The TUI (ui.md §4): a client of the host protocol. It attaches to the resident Host when one
//! runs, else it serves an in-process Host on a private socket and attaches to that, so both
//! paths speak the same topics. One `select!` over the terminal's event stream, the socket,
//! signals and two one-shot timers (frame, draft): nothing is polled, and an idle TUI is parked.

mod app;
mod client;
mod editor;
mod logo;
mod md;
mod screen;
mod term;
mod view;

pub(crate) use app::media_of;
use app::{App, Dirty, Effect};
use client::Client;
use crossterm::event::{Event as Term, EventStream, KeyCode, KeyEventKind, KeyModifiers};
use futures_util::StreamExt;
use log10_host::Host;
use log10_host::secrets::Secrets;
use log10_host::store::{FsStore, Store};
use log10_host::transport;
use log10_kernel::seal::Seal;
use log10_proto::{Command, Envelope, Event, RequestId};
use screen::{Palette, Screen};
use std::io::{IsTerminal, stdout};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use term::{Guard, Sig, Signals, Timer, until};

/// Streaming text is drawn at most this often (~30 fps).
const FRAME: Duration = Duration::from_millis(33);
/// A burst of typing is saved once, this long after the first key.
const SAVE: Duration = Duration::from_millis(400);
/// After quitting mid-turn, how long the in-process host gets to stop it.
const GRACE: Duration = Duration::from_secs(2);

/// The in-process Host: its server task and the private directory of its discovery file.
struct Own {
    task: tokio::task::JoinHandle<Result<(), log10_host::Error>>,
    dir: PathBuf,
}

pub fn run(seal: &'static Seal) -> Result<i32, String> {
    let home = crate::home(None)?;
    let ws = std::env::current_dir().map_err(|e| e.to_string())?;
    let rt = crate::runtime()?;
    tokio::task::LocalSet::new().block_on(&rt, session(home, ws, seal))
}

/// The resident Host, else one of our own. Ours writes its discovery file in a private folder,
/// so other fronts never attach to a Host that ends with this TUI.
async fn connect(
    home: &Path,
    seal: &'static Seal,
) -> Result<(Client, String, Option<Own>, bool), String> {
    let (p, needs_setup) = match crate::provider(None, Some(home)) {
        Ok(p) => (p, false),
        Err(_) => (
            crate::Provider {
                cfg: log10_host::config::ProviderConfig {
                    format: "chat".into(),
                    base_url: String::new(),
                    model: "未設定".into(),
                    api_key_env: String::new(),
                },
                effort: None,
                home: Some(home.to_path_buf()),
                key: None,
            },
            true,
        ),
    };
    let name = p.cfg.model.clone();
    if let Some(c) = Client::connect(home).await? {
        return Ok((c, name, None, needs_setup));
    }
    let effort = p.effort.clone();
    let model = Rc::new(crate::connections::LocalChat::new(
        home,
        p.model(crate::secrets(home).await)?,
    ));
    let store = Rc::new(crate::store(home)?);
    let cell = crate::mcp::CellPlatform::resident(
        home,
        std::env::current_dir().map_err(|e| e.to_string())?,
    );
    let home_dir = home.to_path_buf();
    let cells: log10_ext::agents::Cells = Rc::new(move |ws: &Path| {
        crate::exec::launch_executor(&home_dir, ws).map_or_else(
            |_| Rc::new(log10_host::cell::NoCell) as Rc<dyn log10_host::cell::Cell>,
            |l| l.cell,
        )
    });
    let (ext, roles, wiring) = crate::setup(home, cell, cells).await?;
    let host = Host::new(store, model, seal, home.to_path_buf(), ext, roles.roles)
        .map_err(|e| e.to_string())?
        .with_role_data(roles.data)
        .with_effort(effort);
    let dir = home.join(format!("tui-{}", std::process::id()));
    let h = Rc::new(host);
    wiring.bind(&h);
    let (h, d) = (h, dir.clone());
    let task = tokio::task::spawn_local(async move { transport::serve(h, d).await });
    // Startup only: the server writes its file once its socket exists.
    for _ in 0..500 {
        if task.is_finished() || transport::discover(&dir).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if task.is_finished() {
        let why = match task.await {
            Ok(Err(e)) => e.to_string(),
            _ => "it stopped".into(),
        };
        return Err(format!("the in-process host did not start: {why}"));
    }
    let c = Client::connect(&dir)
        .await?
        .ok_or("the in-process host did not start")?;
    Ok((c, name, Some(Own { task, dir }), needs_setup))
}

/// `~` for the home directory: the status line's "place".
fn place(ws: &Path) -> String {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    match home.and_then(|h| ws.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        None => ws.display().to_string(),
    }
}

/// Workspace files for `@`, relative with `/`; hidden folders, `target` and `node_modules` are
/// skipped and the walk is bounded.
fn walk(root: &Path) -> Vec<String> {
    const MAX: usize = 20_000;
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0u32)];
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if depth < 8 {
                    stack.push((p, depth + 1));
                }
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= MAX {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

/// `$VISUAL`, else `$EDITOR`, else the platform's plain editor, on a file in the home.
fn external_editor(home: &Path, text: &str) -> Result<String, String> {
    let file = home.join("edit.md");
    std::fs::write(&file, text).map_err(|e| e.to_string())?;
    let cmd = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| (if cfg!(windows) { "notepad" } else { "vi" }).into());
    let mut words = cmd.split_whitespace();
    let prog = words.next().ok_or("the editor variable is empty")?;
    let st = std::process::Command::new(prog)
        .args(words)
        .arg(&file)
        .status()
        .map_err(|e| format!("{prog}: {e}"));
    let back = std::fs::read_to_string(&file).map_err(|e| e.to_string());
    std::fs::remove_file(&file).ok();
    st?;
    Ok(back?.trim_end_matches(['\r', '\n']).to_owned())
}

async fn next_key(k: &mut Option<EventStream>) -> Option<std::io::Result<Term>> {
    match k {
        Some(k) => k.next().await,
        None => std::future::pending().await,
    }
}

/// The result pager on the alternate screen; the conversation is untouched underneath.
async fn pager(guard: &Guard, keys: &mut EventStream, pal: &Palette, text: &str) {
    if guard.alternate(true).is_err() {
        return;
    }
    let mut top = 0usize;
    let mut wrapped: Option<(usize, Vec<Vec<md::Cell>>)> = None;
    loop {
        let (w, h) = crossterm::terminal::size().unwrap_or((80, 24));
        let (w, h) = (usize::from(w), usize::from(h));
        if wrapped.as_ref().is_none_or(|(cw, _)| *cw != w) {
            wrapped = Some((w, screen::wrap_page(text, w)));
        }
        let all = wrapped.as_ref().map_or(&[][..], |(_, v)| v.as_slice());
        let (rows, t) = screen::page_from(all, h, top);
        top = t;
        if screen::draw_page(&mut std::io::BufWriter::new(stdout().lock()), &rows, pal).is_err() {
            break;
        }
        let step = h.saturating_sub(1).max(1);
        match keys.next().await {
            Some(Ok(Term::Key(k))) if k.kind != KeyEventKind::Release => {
                let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                match k.code {
                    KeyCode::Up => top = top.saturating_sub(1),
                    KeyCode::Down => top += 1,
                    KeyCode::PageUp => top = top.saturating_sub(step),
                    KeyCode::PageDown | KeyCode::Char(' ') => top += step,
                    KeyCode::Home => top = 0,
                    KeyCode::End => top = usize::MAX / 2,
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Char('o' | 'c') if ctrl => break,
                    _ => {}
                }
            }
            Some(Ok(_)) => {}
            _ => break,
        }
    }
    guard.alternate(false).ok();
}

fn draw(screen: &mut Screen, app: &mut App) -> Result<(), String> {
    let (w, h) = crossterm::terminal::size().unwrap_or((100, 40));
    let (w, h) = (usize::from(w), usize::from(h));
    let commit = std::mem::take(&mut app.commit);
    let live = screen.inline.then(|| view::live(app, w, h, Instant::now()));
    let mut o = std::io::BufWriter::new(stdout().lock());
    screen
        .draw(&mut o, &commit, live.as_ref(), w)
        .map_err(|e| format!("terminal: {e}"))
}

#[allow(clippy::too_many_lines, reason = "the one event loop")]
async fn session(home: PathBuf, ws: PathBuf, seal: &'static Seal) -> Result<i32, String> {
    let (mut client, model, own, needs_setup) = connect(&home, seal).await?;
    let store: Option<FsStore> = crate::store(&home).ok();
    let inline = stdout().is_terminal() && std::io::stdin().is_terminal() && vt();
    let mut signals = Signals::new().map_err(|e| e.to_string())?;
    let mut app = App::new(
        ws.display().to_string(),
        place(&ws),
        model,
        Some(home.clone()),
    );
    if inline {
        let (w, _) = crossterm::terminal::size().unwrap_or((80, 24));
        app.commit.extend(logo::banner(usize::from(w)));
    }
    app.start();
    if needs_setup {
        app.note("プロバイダが未設定です。/provider で設定してください。");
    }
    let mut screen = Screen::new(inline, Palette::load(&home));
    let guard = if inline {
        Some(Guard::enter().map_err(|e| e.to_string())?)
    } else {
        None
    };
    let mut keys = inline.then(EventStream::new);
    // The append-only fallback reads whole lines from stdin on a thread of its own.
    let (line_tx, mut lines) = tokio::sync::mpsc::unbounded_channel::<String>();
    if !inline {
        std::thread::spawn(move || {
            for l in std::io::stdin().lines() {
                let Ok(l) = l else { break };
                if line_tx.send(l).is_err() {
                    break;
                }
            }
        });
    }
    let (mut eof, mut shown_card): (bool, Option<(RequestId, usize)>) = (false, None);
    let (mut frame, mut save) = (Timer::new(FRAME), Timer::new(SAVE));
    let (mut broken, mut need_draw) = (false, true);
    loop {
        // Commands go out before waiting: the first ones (Start, Subscribe) have no event
        // before them.
        for env in std::mem::take(&mut app.out) {
            if let Err(e) = client.send(&env).await {
                app.commit
                    .push(md::Line::new().push(&format!("送れない: {e}"), md::ink(md::Ink::Red)));
                broken = true;
                app.quit = Some(1);
                need_draw = true;
            }
        }
        if std::mem::take(&mut need_draw) {
            frame.clear();
            if !inline {
                // No live region here: hints and cards are printed once, as lines.
                if let Some(h) = app.hint.take() {
                    app.commit
                        .push(md::Line::new().push(&h, md::ink(md::Ink::Dim)));
                }
                // A list (`/agents`, `/resume`...) is printed once; nothing can move in it here.
                if let Some(p) = app.picker.take() {
                    for (label, _) in p.items {
                        app.commit
                            .push(md::Line::new().push(&label, md::ink(md::Ink::Dim)));
                    }
                }
                // Each question of a card is printed when it comes up.
                let head = app.card_key();
                if head.is_some() && head != shown_card {
                    app.commit.extend(view::card_lines(&app));
                    let hint = if app.question().is_some() {
                        "  1 行で 1 問に答える（番号か文）"
                    } else {
                        "  y で許可（1回だけ） · n で拒否"
                    };
                    app.commit
                        .push(md::Line::new().push(hint, md::ink(md::Ink::Orange)));
                }
                shown_card = head;
            }
            if let Err(e) = draw(&mut screen, &mut app) {
                drop(guard);
                return Err(e);
            }
        }
        if app.quit.is_some() {
            break;
        }
        let now = Instant::now();
        tokio::select! {
            ev = next_key(&mut keys) => match ev {
                Some(Ok(ev)) => {
                    if let Term::Resize(w, _) = ev {
                        screen.resized(usize::from(w));
                    }
                    app.on_term(ev, now);
                }
                _ => { broken = true; app.quit = Some(1); }
            },
            line = lines.recv(), if !inline && !eof => match line {
                Some(l) => app.on_line(&l, now),
                None => eof = true,
            },
            ev = client.recv() => match ev {
                Ok(Some(ev)) => app.on_host(ev, Instant::now()),
                Ok(None) | Err(_) => {
                    broken = true;
                    app.commit.push(md::Line::new().push("host との接続が切れた", md::ink(md::Ink::Red)));
                    app.quit = Some(1);
                    need_draw = true;
                }
            },
            sig = signals.next() => match sig {
                Sig::Interrupt => app.interrupt(),
                Sig::Terminate => app.quit = Some(143),
            },
            () = until(frame.due()) => app.dirty.mark(Dirty::Full),
            () = until(save.due()) => { save.clear(); app.flush_draft(); }
            () = until(app.stuck_due()) => app.unstick(Instant::now()),
        }
        // Input ended: nobody can read further output or answer a card, and an attached Host's
        // turn would keep this process parked until its own timeouts — leave now (a turn still
        // running on an in-process Host is cancelled by `Own`'s drop on the way out).
        if eof && app.quit.is_none() {
            app.quit = Some(0);
        }
        for eff in std::mem::take(&mut app.effects) {
            effect(
                eff,
                &mut app,
                &home,
                &ws,
                store.as_ref(),
                guard.as_ref(),
                &mut keys,
                &screen,
            )
            .await;
            app.dirty.mark(Dirty::Full);
        }
        let now = Instant::now();
        match std::mem::take(&mut app.dirty) {
            Dirty::Full => need_draw = true,
            Dirty::Text => frame.arm(now), // drawn when the frame deadline fires
            Dirty::No => {}
        }
        if std::mem::take(&mut app.edited) {
            save.arm(now);
        }
    }
    if inline {
        // Leave the conversation and nothing of the live region: the shell prompt follows.
        screen
            .draw(&mut std::io::BufWriter::new(stdout().lock()), &[], None, 80)
            .ok();
    }
    drop(guard);
    app.flush_draft();
    if let Some(own) = own {
        // Our Host ends with us: stop its turn first so the log closes cleanly.
        if app.running
            && !broken
            && let Some(session) = app.session.clone()
        {
            let env = Envelope {
                id: u64::MAX,
                cmd: Command::Cancel { session },
            };
            if client.send(&env).await.is_ok() {
                let turn_end = async {
                    while let Ok(Some(ev)) = client.recv().await {
                        if matches!(ev, Event::TurnDone { .. }) {
                            break;
                        }
                    }
                };
                tokio::time::timeout(GRACE, turn_end).await.ok();
            }
        }
        own.task.abort();
        tokio::task::yield_now().await;
        std::fs::remove_dir_all(&own.dir).ok();
    }
    Ok(app.quit.unwrap_or(0))
}

#[allow(clippy::too_many_arguments, reason = "the loop's I/O handles")]
async fn effect(
    eff: Effect,
    app: &mut App,
    home: &Path,
    ws: &Path,
    store: Option<&FsStore>,
    guard: Option<&Guard>,
    keys: &mut Option<EventStream>,
    screen: &Screen,
) {
    match eff {
        Effect::ListSessions => match store.map(|s| s.list()) {
            Some(f) => match f.await {
                Ok(list) => app.sessions(list),
                Err(e) => app.say_hint(&format!("一覧を読めない: {e}")),
            },
            None => app.say_hint("ストアを開けない"),
        },
        Effect::ListFiles => app.files_listed(walk(ws)),
        Effect::Pager { title, blob } => {
            let body = match store.map(|s| s.get_blob(&blob)) {
                Some(f) => f.await.map_err(|e| e.to_string()),
                None => Err("ストアを開けない".into()),
            };
            match (body, guard, keys.as_mut()) {
                (Ok(b), Some(g), Some(k)) => {
                    let text = term::sanitize(&String::from_utf8_lossy(&b));
                    let text = format!("{title}\n\n{text}");
                    pager(g, k, &screen::palette_of(screen), &text).await;
                }
                (Ok(_), _, _) => {}
                (Err(e), _, _) => app.say_hint(&format!("結果を読めない: {e}")),
            }
        }
        Effect::Editor => {
            let Some(g) = guard else {
                return;
            };
            // shortcut: crossterm's reader may keep one key a terminal editor wanted; GUI
            // editors (the Windows default) are unaffected. Drop the stream if that bites.
            if g.lend(true).is_err() {
                return;
            }
            let r = external_editor(home, &app.editor.text());
            g.lend(false).ok();
            match r {
                Ok(t) => {
                    app.editor.set(&t);
                    app.edited = true;
                }
                Err(e) => app.say_hint(&format!("エディタ: {e}")),
            }
        }
        Effect::SaveKey { names, key } => {
            let s = log10_secrets::OsSecrets::open("log10");
            for n in &names {
                if let Err(e) = s.set(n, &key.0).await {
                    return app
                        .say_hint(&format!("API キーを保存できません（{}）: {e}", s.store()));
                }
            }
            app.note(&format!(
                "API キー（••••••••）を {} に保存しました。",
                s.store()
            ));
        }
        Effect::Attach(rel) => {
            let path = ws.join(&rel);
            match std::fs::read(&path) {
                Ok(bytes) => app.attach(rel, bytes),
                Err(e) => app.say_hint(&format!("添付を読めない: {e}")),
            }
        }
    }
}

/// Whether the terminal can rewrite: a console without VT gets the append-only display.
fn vt() -> bool {
    #[cfg(windows)]
    return crossterm::ansi_support::supports_ansi();
    #[cfg(not(windows))]
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_and_walk() {
        let d = std::env::temp_dir().join(format!("log10-walk-{}", std::process::id()));
        std::fs::create_dir_all(d.join("src")).ok();
        std::fs::create_dir_all(d.join(".git")).ok();
        std::fs::create_dir_all(d.join("target")).ok();
        std::fs::write(d.join("src").join("main.rs"), "").ok();
        std::fs::write(d.join(".git").join("HEAD"), "").ok();
        std::fs::write(d.join("target").join("x"), "").ok();
        std::fs::write(d.join("a.txt"), "").ok();
        assert_eq!(walk(&d), ["a.txt", "src/main.rs"]);
        std::fs::remove_dir_all(&d).ok();
        assert!(!place(Path::new("/nowhere/x")).is_empty());
    }
}
