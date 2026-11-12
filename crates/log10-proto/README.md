# log10-proto

Commands and events between a Front (TUI, GUI, script) and the Host: ids, topics with monotonic sequence numbers, snapshots and deltas, approvals as events and answers. Serde types only; transports live in `log10-host`.

## Status: development preview (v0.1.0)

The OS cells exist in `log10-cell` (Windows AppContainer + Job, Linux namespaces + seccomp +
Landlock) but are **not yet wired into `log10`** (that waits for the egress relay, W9b).
Until then `log10` offers the model only `read`; writes and commands need `--no-sandbox`,
which runs them as your user with no OS boundary. Use `--no-sandbox` only on trusted
workspaces. MCP servers also run outside any cell for now (moved inside it in W9b).

## Use

```toml
[dependencies]
log10-proto = { git = "https://github.com/CubeEarthWorld/log10-agent", tag = "v0.1.0" }
```

License: Apache-2.0.
