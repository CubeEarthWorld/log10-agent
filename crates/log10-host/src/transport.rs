//! Transports (design §3.7). In-process is `Handle::connect`; this file is the stdio JSONL one:
//! one JSON `Envelope` per input line, one JSON `Event` per output line.

use crate::actor::Handle;
use log10_proto::{Command, Envelope, Event, SessionId};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::unbounded_channel;

/// Turns the input started that have not ended yet.
#[derive(Default)]
struct Turns {
    /// `Submit` command id -> session, until its reply says whether the turn started.
    submitted: HashMap<u64, SessionId>,
    running: HashSet<SessionId>,
}

impl Turns {
    fn idle(&self) -> bool {
        self.submitted.is_empty() && self.running.is_empty()
    }

    fn observe(&mut self, ev: &Event) {
        match ev {
            Event::Reply { id, result } => {
                if let Some(s) = self.submitted.remove(id)
                    && result.is_ok()
                {
                    self.running.insert(s);
                }
            }
            Event::TurnDone { session, .. } => {
                self.running.remove(session);
            }
            _ => {}
        }
    }
}

/// Serves one connection until `input` ends and the turns it started have ended. Reading
/// commands never waits on writing events, so a stuck output cannot hold up a `Cancel`.
/// Malformed lines get a `Reply` with id 0 and an error.
pub async fn serve_jsonl<R, W>(host: &Handle, input: R, mut output: W, buffer: usize)
where
    R: AsyncRead + Unpin + 'static,
    W: AsyncWrite + Unpin,
{
    let mut client = host.connect(buffer);
    let (bad_tx, mut bad_rx) = unbounded_channel();
    let handle = client.handle.clone();
    let turns = Rc::new(RefCell::new(Turns::default()));
    let seen = turns.clone();
    let mut reader = tokio::task::spawn_local(async move {
        let mut lines = BufReader::new(input).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Envelope>(&line) {
                Ok(env) => {
                    if let Command::Submit { session, .. } = &env.cmd {
                        seen.borrow_mut().submitted.insert(env.id, session.clone());
                    }
                    handle.send(env);
                }
                Err(e) => {
                    // serde's message can quote a value (a key in `set_key`): category and place only.
                    let (kind, line, col) = (e.classify(), e.line(), e.column());
                    let result = Err(format!(
                        "bad envelope ({kind:?}, line {line}, column {col})"
                    ));
                    bad_tx.send(Event::Reply { id: 0, result }).ok();
                }
            }
        }
    });
    let mut reading = true;
    loop {
        if !reading && turns.borrow().idle() {
            return;
        }
        let ev = tokio::select! {
            ev = client.events.recv() => match ev {
                Some(ev) => ev,
                None => return,
            },
            Some(ev) = bad_rx.recv() => ev,
            _ = &mut reader, if reading => {
                reading = false;
                continue;
            }
        };
        turns.borrow_mut().observe(&ev);
        let Ok(mut line) = serde_json::to_vec(&ev) else {
            continue;
        };
        line.push(b'\n');
        if output.write_all(&line).await.is_err() || output.flush().await.is_err() {
            return;
        }
    }
}

/// The process's stdin and stdout.
pub async fn serve_stdio(host: &Handle, buffer: usize) {
    serve_jsonl(host, tokio::io::stdin(), tokio::io::stdout(), buffer).await;
}
