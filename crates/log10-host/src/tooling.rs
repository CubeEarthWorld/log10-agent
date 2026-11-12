//! User operations on tools and MCP servers: list, set exposure, add and remove a server
//! (design D). Unit U-D fills this in; until then every operation replies "not available".

use log10_proto::Command;
use serde_json::Value;

/// `ListTools`, `SetToolExposure`, `AddMcp` and `RemoveMcp`.
pub fn handle(cmd: &Command) -> Result<Value, String> {
    let what = match cmd {
        Command::ListTools { .. } => "listing tools",
        Command::SetToolExposure { .. } => "setting tool exposure",
        Command::AddMcp { .. } => "adding an MCP server",
        Command::RemoveMcp { .. } => "removing an MCP server",
        _ => "this command",
    };
    Err(format!("not available: {what} is not implemented yet"))
}
