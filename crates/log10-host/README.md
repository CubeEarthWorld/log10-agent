# log10-host

The Host: the actor that serves the protocol, sessions and their turn loop, the file store, the model wires (Anthropic, OpenAI Chat and Responses over rustls with RustCrypto), host and MCP tools, and the conductor. Every effect a tool has beyond its cell is decided by the kernel policy and runs only on a grant redeemed immediately before it.

## Status: development preview (v0.1.0)

The OS cells exist in `log10-cell` (Windows AppContainer + Job, Linux namespaces + seccomp +
Landlock) but are **not yet wired into `log10`** (that waits for the egress relay, W9b).
Until then `log10` offers the model only `read`; writes and commands need `--no-sandbox`,
which runs them as your user with no OS boundary. Use `--no-sandbox` only on trusted
workspaces. MCP servers also run outside any cell for now (moved inside it in W9b).

## Use

```toml
[dependencies]
log10-host = { git = "https://github.com/CubeEarthWorld/log10-agent", tag = "v0.1.0" }
```

License: Apache-2.0.
