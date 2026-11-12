//! The TUI: a client of the host protocol. One `select!` over the terminal's event stream, the
//! host's event channel, signals and two one-shot timers (frame, draft). Nothing is polled:
//! with no input, no host events and no streaming text the process is parked in `select!`.

mod app;
mod editor;
mod term;
mod view;

use app::{App, Dirty};
use crossterm::event::{Event as Term, EventStream};
use crossterm::style::{Attribute, Color, Print, ResetColor, SetAttribute, SetForegroundColor};
use crossterm::terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate};
use crossterm::{cursor, queue};
use futures_util::StreamExt;
use log10_host::actor::{HostCfg, start_tools};
use log10_host::local_cell::LocalCell;
use log10_host::model::Model;
use log10_host::session::Params;
use log10_host::store::FsStore;
use log10_kernel::catalog::Rule;
use log10_proto::{Command, Envelope, Event, Mode};
use std::io::{Write, stdout};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use term::{Guard, Sig, Signals, Timer, until};
use unicode_width::UnicodeWidthStr;
use view::Style;

/// Streaming text is drawn at most this often (~30 fps).
const FRAME: Duration = Duration::from_millis(33);
/// A burst of typing is saved once, this long after the first key.
const SAVE: Duration = Duration::from_millis(400);
/// After quitting mid-turn, how long the host gets to stop it.
const GRACE: Duration = Duration::from_secs(2);

pub struct Job<M> {
    pub store: Rc<FsStore>,
    pub model: Rc<M>,
    pub params: Params,
    pub model_name: String,
    pub workspace: PathBuf,
    pub home: PathBuf,
    /// `--no-sandbox`: writes and commands are offered, and each one asks (Alt+Y / Alt+N).
    pub no_sandbox: bool,
    /// The mode the session starts in (`--mode`; `--no-sandbox` means Auto).
    pub mode: Mode,
    /// `--tools` rules.
    pub tools: Vec<Rule>,
}

fn draw(app: &App) -> std::io::Result<()> {
    let (w, h) = crossterm::terminal::size()?;
    let frame = view::render(app, usize::from(w), usize::from(h));
    let mut o = std::io::BufWriter::new(stdout().lock());
    queue!(o, BeginSynchronizedUpdate, cursor::Hide)?;
    for (y, row) in (0u16..).zip(&frame.rows) {
        let text = match row.style {
            Style::Bar => {
                let pad = usize::from(w).saturating_sub(row.text.width());
                format!("{}{}", row.text, " ".repeat(pad))
            }
            _ => row.text.clone(),
        };
        queue!(o, cursor::MoveTo(0, y))?;
        match row.style {
            Style::Plain => {}
            Style::Dim => queue!(o, SetAttribute(Attribute::Dim))?,
            Style::Accent => queue!(o, SetForegroundColor(Color::Cyan))?,
            Style::Err => queue!(o, SetForegroundColor(Color::Red))?,
            Style::Bar => queue!(o, SetAttribute(Attribute::Reverse))?,
        }
        queue!(
            o,
            Print(text),
            ResetColor,
            SetAttribute(Attribute::Reset),
            Clear(ClearType::UntilNewLine)
        )?;
    }
    let (x, y) = frame.cursor;
    queue!(o, cursor::MoveTo(x, y), cursor::Show, EndSynchronizedUpdate)?;
    o.flush()
}

fn flush(app: &mut App, to: &log10_host::actor::Handle) {
    for env in app.out.drain(..) {
        to.send(env);
    }
}

/// Runs until the user quits or a signal arrives; returns the exit code. The terminal is
/// restored (by the guard's drop) before the host is asked to stop a running turn.
pub async fn run<M: Model + 'static>(job: Job<M>) -> Result<i32, String> {
    let Job {
        store,
        model,
        params,
        model_name,
        workspace,
        home,
        no_sandbox,
        mode,
        tools,
    } = job;
    let approver = Some(crate::exec::approver(&home, &params));
    let sandbox = if no_sandbox {
        crate::exec::SANDBOX_ASK
    } else {
        crate::exec::SANDBOX_OFF
    };
    let cfg = HostCfg {
        store,
        model,
        make_cell: Box::new(|p: &Path| LocalCell::new(p)),
        builder: crate::exec::with_tools(crate::exec::builder(no_sandbox), &tools),
        params,
        net: crate::exec::NET.into(),
        sandbox: sandbox.into(),
        home: Some(home.clone()),
        mode,
    };
    let mut client = start_tools(cfg, approver, crate::exec::tooling(None)).connect(256);
    let mut signals = Signals::new().map_err(|e| e.to_string())?;
    let mut app = App::new(workspace.display().to_string(), model_name, Some(home));
    app.mode = mode;
    app.start();
    flush(&mut app, &client.handle);

    let guard = Guard::enter().map_err(|e| e.to_string())?;
    let mut keys = EventStream::new();
    let (mut frame, mut save) = (Timer::new(FRAME), Timer::new(SAVE));
    let (mut broken, mut need_draw) = (false, true);
    while app.quit.is_none() {
        if std::mem::take(&mut need_draw) {
            frame.clear();
            if let Err(e) = draw(&app) {
                drop(guard);
                return Err(format!("terminal: {e}"));
            }
        }
        tokio::select! {
            ev = keys.next() => match ev {
                Some(Ok(ev @ (Term::Key(_) | Term::Paste(_) | Term::Resize(..)))) => app.on_term(ev),
                Some(Ok(_)) => {}
                _ => { broken = true; app.quit = Some(1); }
            },
            ev = client.events.recv() => match ev {
                Some(ev) => app.on_host(ev),
                None => { broken = true; app.quit = Some(1); }
            },
            sig = signals.next() => match sig {
                Sig::Interrupt => app.interrupt(),
                Sig::Terminate => app.quit = Some(143),
            },
            () = until(frame.due()) => app.dirty.mark(Dirty::Full),
            () = until(save.due()) => { save.clear(); app.flush_draft(); }
        }
        flush(&mut app, &client.handle);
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
    drop(guard);
    app.flush_draft();
    if app.running
        && !broken
        && let Some(session) = app.session.clone()
    {
        client.handle.send(Envelope {
            id: u64::MAX,
            cmd: Command::Cancel { session },
        });
        let turn_end = async {
            while let Some(ev) = client.events.recv().await {
                if matches!(ev, Event::TurnDone { .. }) {
                    break;
                }
            }
        };
        tokio::time::timeout(GRACE, turn_end).await.ok();
    }
    Ok(app.quit.unwrap_or(0))
}
