//! Background `bash` jobs: both streams go straight to a spool file, so memory stays bounded
//! and nothing is lost when the call returns. Jobs end with the session (see `Procs`).

use super::{Guard, SPOOL_SEQ, TAIL, kill_tree, spool_file, tail_text};
use crate::{Output, Res, Tools};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::process::Child;
use tokio::time::timeout;

/// Jobs kept in the table; finished ones are dropped to make room, a full table of live ones refuses.
const MAX: usize = 16;

#[derive(Debug)]
pub(super) struct Entry {
    id: String,
    cmd: String,
    file: PathBuf,
    pid: Option<u32>,
    child: Child,
    guard: Guard,
    done: Option<String>,
    /// Set once the spool file reached the cap.
    truncated: Arc<AtomicBool>,
}

/// Copies `r` into `f` until `cap` bytes (shared by both streams of a job) are written, then keeps
/// reading and drops the rest, so the process never blocks on a full pipe.
async fn drain(
    mut r: impl AsyncRead + Unpin,
    mut f: tokio::fs::File,
    written: Arc<AtomicU64>,
    cap: u64,
    truncated: Arc<AtomicBool>,
) {
    let mut buf = vec![0u8; 8192];
    while let Ok(n) = r.read(&mut buf).await {
        if n == 0 {
            break;
        }
        let room = cap.saturating_sub(written.load(Ordering::Relaxed));
        let take = usize::try_from(room).unwrap_or(usize::MAX).min(n);
        if take < n {
            truncated.store(true, Ordering::Relaxed);
        }
        if let Some(b) = buf.get(..take).filter(|b| !b.is_empty()) {
            written.fetch_add(take as u64, Ordering::Relaxed);
            if f.write_all(b).await.is_err() {
                written.store(cap, Ordering::Relaxed);
                truncated.store(true, Ordering::Relaxed);
            }
        }
    }
    f.flush().await.ok();
}

impl Entry {
    /// The job's process group while its leader is unreaped (so the number cannot have been reused).
    #[cfg(unix)]
    pub(super) fn live_pgid(&mut self) -> Option<u32> {
        matches!(self.child.try_wait(), Ok(None))
            .then_some(self.pid)
            .flatten()
    }

    fn status(&mut self) -> String {
        if self.done.is_none() {
            match self.child.try_wait() {
                Ok(None) => return "running".into(),
                Ok(Some(s)) => {
                    self.done = Some(
                        s.code()
                            .map_or("killed by signal".into(), |c| format!("exit {c}")),
                    );
                }
                Err(e) => self.done = Some(format!("unknown ({e})")),
            }
        }
        self.done.clone().unwrap_or_default()
    }
}

impl Tools {
    pub(super) async fn background(&self, cmd: &str) -> Res {
        self.real_inside(&self.spool_dir)?;
        let name = format!(
            "job-{}-{}.txt",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis()),
            SPOOL_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let (file, f) = spool_file(&self.spool_dir, &name).await?;
        let (mut child, guard) = self.start(super::Run::Shell(cmd), None)?;
        let f = f.into_std().await;
        let (written, truncated) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let open = |f: &std::fs::File| f.try_clone().map(tokio::fs::File::from_std);
        if let (Some(o), Some(e), Ok(fo), Ok(fe)) =
            (child.stdout.take(), child.stderr.take(), open(&f), open(&f))
        {
            let (cap, t1, t2, w2) = (
                self.spool_cap,
                truncated.clone(),
                truncated.clone(),
                written.clone(),
            );
            let exits = Arc::clone(&self.procs.exits);
            tokio::spawn(async move {
                tokio::join!(drain(o, fo, written, cap, t1), drain(e, fe, w2, cap, t2));
                // Both streams closed: the job (and whatever held its pipes) ended.
                exits.send_modify(|n| *n += 1);
            });
        }
        let pid = child.id();
        let id = format!("j{}", self.procs.next_job.fetch_add(1, Ordering::Relaxed));
        let path = self.rel(&file);
        let mut entry = Entry {
            id: id.clone(),
            cmd: cmd.chars().take(60).collect(),
            file,
            pid,
            child,
            guard,
            done: None,
            truncated,
        };
        // Cap check and insert in one critical section; a dropped job's spool file goes with it.
        let mut jobs = self
            .procs
            .jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if jobs.len() >= MAX {
            let Some(i) = jobs.iter_mut().position(|j| j.status() != "running") else {
                drop(jobs);
                entry.guard.kill();
                entry.child.start_kill().ok();
                std::fs::remove_file(&entry.file).ok();
                return Err(format!("{MAX} jobs are running; stop one first"));
            };
            std::fs::remove_file(&jobs.remove(i).file).ok();
        }
        jobs.push(entry);
        drop(jobs);
        Ok(Output::text(format!(
            "started job {id}; output: {path}; bash job={id} shows its tail, add stop=true to end it"
        )))
    }

    pub(super) fn job_list(&self) -> String {
        let mut jobs = self
            .procs
            .jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if jobs.is_empty() {
            return "no background jobs".into();
        }
        jobs.iter_mut()
            .map(|j| {
                let st = j.status();
                format!("{} [{st}] {}", j.id, j.cmd)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The tail of job `id`'s output and its state; with `stop`, ends it first; with `wait_s > 0`,
    /// waits up to `wait_s` seconds for the job to exit before reading the tail.
    pub(super) async fn job(
        &self,
        id: &str,
        stop: bool,
        wait_s: u64,
        mut cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Res {
        let unknown = || format!("no job `{id}`; bash without arguments lists them");
        if stop {
            let (i, mut e) = {
                let mut jobs = self
                    .procs
                    .jobs
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let i = jobs.iter().position(|j| j.id == id).ok_or_else(unknown)?;
                (i, jobs.remove(i))
            };
            let running = e.status() == "running";
            // The shell can exit while descendants remain in its Windows job.
            #[cfg(windows)]
            e.guard.kill();
            if running {
                #[cfg(not(windows))]
                e.guard.kill();
                kill_tree(e.pid).await;
                e.child.start_kill().ok();
                timeout(Duration::from_secs(5), e.child.wait()).await.ok();
                e.done = Some("stopped".into());
            }
            let mut jobs = self
                .procs
                .jobs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let at = i.min(jobs.len());
            jobs.insert(at, e);
        } else if wait_s > 0 {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_s);
            loop {
                let running = {
                    let mut jobs = self
                        .procs
                        .jobs
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let e = jobs.iter_mut().find(|j| j.id == id).ok_or_else(unknown)?;
                    e.status() == "running"
                };
                if !running || *cancel.borrow() || tokio::time::Instant::now() >= deadline {
                    break;
                }
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_millis(50)) => {}
                    _ = cancel.changed() => break,
                }
            }
        }
        let (state, file, cut) = {
            let mut jobs = self
                .procs
                .jobs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let e = jobs.iter_mut().find(|j| j.id == id).ok_or_else(unknown)?;
            (
                e.status(),
                e.file.clone(),
                e.truncated.load(Ordering::Relaxed),
            )
        };
        let io = |e: std::io::Error| e.to_string();
        let mut f = tokio::fs::File::open(&file).await.map_err(io)?;
        let len = f.metadata().await.map_err(io)?.len();
        f.seek(std::io::SeekFrom::Start(len.saturating_sub(TAIL as u64)))
            .await
            .map_err(io)?;
        let mut b = Vec::new();
        f.take(TAIL as u64).read_to_end(&mut b).await.map_err(io)?;
        let failed = match state.as_str() {
            "running" => None,
            "exit 0" => Some(false),
            _ => Some(true),
        };
        let note = self
            .procs
            .jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|j| j.id == id)
            .and_then(|e| e.guard.memory_note(&self.procs, failed, &b))
            .map_or_else(String::new, |n| format!("{n}\n"));
        Ok(Output::text(format!(
            "[job {id} {state}; {len} bytes; full output: {}]\n{note}{}{}",
            self.rel(&file),
            if cut {
                format!("{}\n", self.cap_note())
            } else {
                String::new()
            },
            tail_text(&b)
        )))
    }
}
