//! `Cell` that runs `log10_cell::Tools` in-process, with no OS sandbox (the OS cells of W9/W10
//! replace it). Design 3.2: without a cell, exec is refused unless a human chose "no boundary",
//! and then every exec is confirmed: each write and command here is an `Escalate` effect.

use crate::cell::{Cell, Output};
use crate::error::Error;
use log10_cell::{Shell, Tools};
use log10_kernel::batch::{Access, access};
use log10_kernel::policy::Effect;
use serde_json::Value;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use tokio::sync::watch;

pub struct LocalCell {
    tools: Tools,
    /// Calls subscribe at start; `cancel` fires the current channel and installs a fresh one, so
    /// calls issued afterwards run normally.
    cancel: Mutex<watch::Sender<bool>>,
}

impl LocalCell {
    pub fn new(workspace: impl AsRef<Path>) -> Self {
        let tools = Tools::new(workspace.as_ref(), ".log10/out", Shell::detect());
        Self {
            tools,
            cancel: Mutex::new(watch::channel(false).0),
        }
    }
}

impl Cell for LocalCell {
    async fn run(&self, name: &str, args: &Value) -> Result<Output, Error> {
        let rx = self
            .cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .subscribe();
        let o = self.tools.run(name, args.clone(), rx).await;
        Ok(Output {
            model: o.model,
            display: o.display,
            exit: o.exit,
        })
    }

    async fn cancel(&self) -> Result<(), Error> {
        let mut g = self.cancel.lock().unwrap_or_else(PoisonError::into_inner);
        g.send_replace(true);
        *g = watch::channel(false).0;
        Ok(())
    }

    /// Reads stay in the workspace; anything else runs as the user, outside any boundary.
    fn effect(&self, name: &str, args: &Value) -> Option<Effect> {
        if matches!(access(name), Access::Read) {
            return None;
        }
        let command = match args.get("command").and_then(Value::as_str) {
            Some(c) => c.to_owned(),
            None => format!("{name} {args}"),
        };
        Some(Effect::Escalate { command })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writes_and_commands_escalate_reads_do_not() {
        let c = LocalCell::new(".");
        assert_eq!(c.effect("read", &json!({"path": "a"})), None);
        let bash = c.effect("bash", &json!({"command": "ls"})).unwrap();
        assert_eq!(
            bash,
            Effect::Escalate {
                command: "ls".into()
            }
        );
        for n in ["write", "edit", "unknown"] {
            let e = c.effect(n, &json!({"path": "a"})).unwrap();
            assert!(matches!(e, Effect::Escalate { command } if command.starts_with(n)));
        }
    }
}
