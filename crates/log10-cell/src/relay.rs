//! In-cell egress relay (design §3.4, verified by the M0 prototype): listens on 127.0.0.1
//! and forwards each connection to the host's named pipe. Only processes of the same
//! container can reach the listener, and the pipe admits only this container. Started by
//! [`crate::exec::serve_stdio`] when `LOG10_PROXY_PIPE` is set; there is no other way out.

use std::io;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::net::windows::named_pipe::ClientOptions;

/// ERROR_PIPE_BUSY: every pipe instance is in use; the host creates more.
const PIPE_BUSY: i32 = 231;
/// Give up opening the pipe after this many busy retries (~5s).
const BUSY_RETRIES: u32 = 500;

/// Binds the loopback listener and spawns the forwarding task; returns the port the
/// cell's tools should use as their HTTP(S) proxy.
pub fn start(pipe: String) -> io::Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = l.local_addr()?.port();
    l.set_nonblocking(true)?;
    let l = TcpListener::from_std(l)?;
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _peer)) = l.accept().await else {
                return;
            };
            let pipe = pipe.clone();
            tokio::spawn(async move {
                let mut p = None;
                for _ in 0..BUSY_RETRIES {
                    match ClientOptions::new().open(&pipe) {
                        Ok(c) => {
                            p = Some(c);
                            break;
                        }
                        Err(e) if e.raw_os_error() == Some(PIPE_BUSY) => {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        // Access denied or a gone pipe: this connection cannot go out.
                        Err(_) => return,
                    }
                }
                let Some(mut p) = p else { return };
                tokio::io::copy_bidirectional(&mut s, &mut p).await.ok();
            });
        }
    });
    Ok(port)
}
