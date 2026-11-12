//! Session list, config view, provider and key setting (design A). Unit U-A fills these in.

use super::*;

impl<S: Store + 'static, M: Model + 'static, C: Cell + 'static> Host<S, M, C> {
    /// `ListSessions`, `GetConfig`, `SetProvider` and `SetKey`.
    pub(super) fn admin(&mut self, cmd: &Command) -> Result<Value, String> {
        let what = match cmd {
            Command::ListSessions => "listing sessions",
            Command::GetConfig => "reading the config",
            Command::SetProvider { .. } => "setting the provider",
            Command::SetKey { .. } => "setting a key",
            _ => "this command",
        };
        Err(format!("not available: {what} is not implemented yet"))
    }
}
