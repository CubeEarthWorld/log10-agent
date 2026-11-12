//! The Host process: `log10 host --stdio` started from the GUI exe's own folder (never PATH), one
//! JSONL `Envelope` per line in, one `Event` per line out. A reader thread turns stdout lines into
//! `Wire` messages; a writer thread owns stdin so the event loop never blocks on the pipe.
use log10_proto::{Envelope, Event};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
};

/// One Host line may not exceed this (a Snapshot of a long session is the largest line).
pub(crate) const LINE_LIMIT: u64 = 16 * 1024 * 1024;

/// What the reader thread reports, tagged with the child generation it belongs to.
#[derive(Debug)]
pub(crate) enum Wire {
    Event(u64, Box<Event>),
    /// The child closed stdout (it exited or was killed), or sent a line that is not an `Event`.
    Down(u64, String),
}

/// The Host binary next to this exe: `log10.exe` on Windows, `log10` elsewhere.
pub(crate) fn host_exe() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("GUI exe path: {e}"))?;
    let dir = exe.parent().ok_or("GUI exe has no folder")?;
    Ok(dir.join(format!("log10{}", std::env::consts::EXE_SUFFIX)))
}

pub(crate) struct Child {
    process: std::process::Child,
    lines: mpsc::Sender<String>,
}
impl Child {
    /// Start the Host. `sink` runs on the reader thread for every line and once for the end.
    pub(crate) fn spawn(
        exe: &Path,
        home: Option<&Path>,
        generation: u64,
        sink: impl Fn(Wire) + Send + 'static,
    ) -> Result<Self, String> {
        let mut command = Command::new(exe);
        command.args(["host", "--stdio"]);
        if let Some(home) = home {
            command.arg("--home").arg(home);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: the GUI has no console, so the child must not open one.
            command.creation_flags(0x0800_0000);
        }
        let mut process = command
            .spawn()
            .map_err(|e| format!("{}: {e}", exe.display()))?;
        let (Some(stdin), Some(stdout)) = (process.stdin.take(), process.stdout.take()) else {
            let _killed = process.kill();
            return Err("Host pipes are missing".into());
        };
        let (lines, queue) = mpsc::channel::<String>();
        std::thread::Builder::new()
            .name("log10-host-in".into())
            .spawn(move || write_lines(stdin, &queue))
            .map_err(|e| e.to_string())?;
        std::thread::Builder::new()
            .name("log10-host-out".into())
            .spawn(move || read_lines(stdout, generation, &sink))
            .map_err(|e| e.to_string())?;
        Ok(Self { process, lines })
    }
    /// Queue one command line; false when the writer is gone (the child is down).
    pub(crate) fn send(&self, envelope: &Envelope) -> bool {
        serde_json::to_string(envelope)
            .ok()
            .is_some_and(|line| self.lines.send(line).is_ok())
    }
    pub(crate) fn id(&self) -> u32 {
        self.process.id()
    }
}
impl Drop for Child {
    fn drop(&mut self) {
        let _killed = self.process.kill();
        let _reaped = self.process.wait();
    }
}

fn write_lines(mut stdin: std::process::ChildStdin, queue: &mpsc::Receiver<String>) {
    for line in queue {
        if stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
            .is_err()
        {
            return;
        }
    }
}

fn read_lines(stdout: std::process::ChildStdout, generation: u64, sink: &impl Fn(Wire)) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let why = loop {
        line.clear();
        match reader.by_ref().take(LINE_LIMIT + 1).read_until(b'\n', &mut line) {
            Ok(0) => break "Host closed its output".to_owned(),
            Ok(_) if line.len() as u64 > LINE_LIMIT => break "Host line exceeds its limit".into(),
            Ok(_) => match serde_json::from_slice::<Event>(&line) {
                Ok(event) => sink(Wire::Event(generation, Box::new(event))),
                Err(e) => break format!("Host sent an invalid line: {e}"),
            },
            Err(e) => break format!("Host output: {e}"),
        }
    };
    sink(Wire::Down(generation, why));
}
