# log10-cell

The tools a session runs (read, edit, write, bash, grep, glob) and the per-session OS cells that confine them: Windows AppContainer + Job, Linux user/mount/pid/net namespaces with seccomp and Landlock.

## Status: development preview (v0.1.0)

The OS cells exist in `log10-cell` (Windows AppContainer + Job, Linux namespaces + seccomp +
Landlock) but are **not yet wired into `log10`** (that waits for the egress relay, W9b).
Until then `log10` offers the model only `read`; writes and commands need `--no-sandbox`,
which runs them as your user with no OS boundary. Use `--no-sandbox` only on trusted
workspaces. MCP servers also run outside any cell for now (moved inside it in W9b).

## Use

```toml
[dependencies]
log10-cell = { git = "https://github.com/CubeEarthWorld/log10-agent", tag = "v0.1.0" }
```

License: Apache-2.0.
