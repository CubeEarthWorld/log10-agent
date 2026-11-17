//! A minimal DevTools protocol client: JSON messages over the browser's loopback WebSocket,
//! flattened sessions (`sessionId` on each message).

use serde_json::{Value, json};
use std::io;
use std::net::TcpStream;
use std::time::Duration;
use tungstenite::{Message, WebSocket};

pub struct Cdp {
    ws: WebSocket<TcpStream>,
    next: u64,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Cdp {
    /// `ws://127.0.0.1:<port><path>` from the browser's `DevToolsActivePort` file.
    pub fn connect(port: u16, path: &str) -> Result<Self, String> {
        let tcp = TcpStream::connect(("127.0.0.1", port)).map_err(err)?;
        tcp.set_nodelay(true).ok();
        let url = format!("ws://127.0.0.1:{port}{path}");
        let (ws, _) = tungstenite::client(url.as_str(), tcp).map_err(err)?;
        Ok(Self { ws, next: 1 })
    }

    /// Sends a command without waiting for its answer; returns its id.
    pub fn send(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<u64, String> {
        let id = self.next;
        self.next += 1;
        let mut m = json!({"id": id, "method": method, "params": params});
        if let (Some(s), Some(o)) = (session, m.as_object_mut()) {
            o.insert("sessionId".into(), json!(s));
        }
        self.ws.send(Message::text(m.to_string())).map_err(err)?;
        Ok(id)
    }

    /// One message, or `None` when nothing came within `wait`.
    pub fn read(&mut self, wait: Duration) -> Result<Option<Value>, String> {
        self.ws
            .get_mut()
            .set_read_timeout(Some(wait.max(Duration::from_millis(1))))
            .map_err(err)?;
        match self.ws.read() {
            Ok(Message::Text(t)) => serde_json::from_str(t.as_str()).map(Some).map_err(err),
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(err(e)),
        }
    }
}
