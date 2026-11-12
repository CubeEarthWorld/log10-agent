# log10

The command line: `log10` (terminal UI), `log10 exec` (one headless turn) and `log10 host --stdio` (JSONL protocol). Run `log10 --help` for the options, including `--no-sandbox`.

## Status: development preview (v0.1.0)

The OS cells exist in `log10-cell` (Windows AppContainer + Job, Linux namespaces + seccomp +
Landlock) but are **not yet wired into `log10`** (that waits for the egress relay, W9b).
Until then `log10` offers the model only `read`; writes and commands need `--no-sandbox`,
which runs them as your user with no OS boundary. Use `--no-sandbox` only on trusted
workspaces. MCP servers also run outside any cell for now (moved inside it in W9b).

## Install

```sh
cargo install --git https://github.com/CubeEarthWorld/log10-agent --tag v0.1.0 log10
```

License: Apache-2.0.
