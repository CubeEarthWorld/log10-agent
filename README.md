# log10

An agent harness in Rust: a pure kernel decides what a model may do, a host runs the model and the tools, and OS cells confine the tools. The log is append-only and hash-chained; permissions are single-use grants, and the safety invariants are modelled in Lean 4 (`spec/lean`).

Design: [spec/design.md](spec/design.md). Work units and status: [spec/workplan.md](spec/workplan.md).

## Crates

| crate | role |
| --- | --- |
| `log10-proto` | Command and event types only |
| `log10-kernel` | Log, projection, policy, grants, mandates, scheduler, tool catalog. Pure, no I/O |
| `log10-cell` | Per-session OS sandbox (Windows AppContainer + Job, Linux namespaces + seccomp + Landlock) and the tool executor inside it. The only crate that may use `unsafe` |
| `log10-host` | Actor, store, model wires, egress, MCP and A2A, conductor |
| `log10` | The command line: terminal UI, `log10 exec` (one headless turn), `log10 host --stdio` (JSONL protocol) |
| `log10-bench` | Benchmarks (tool search, coding comparison, memory); not published |

Dependencies point one way: `log10-proto` <- `log10-kernel` <- `log10-host` <- `log10`; `log10-cell` is used by `log10-host`.

## Build

```sh
cargo build --release          # target/release/log10
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Rust 1.91 or newer. No C toolchain is needed: the build is pure Rust (`ring`, `aws-lc` and `openssl` are banned in `deny.toml`).

```sh
log10 --help
log10 exec "task text"
```

The provider is chosen by `LOG10_PROVIDER`, `LOG10_BASE_URL`, `LOG10_MODEL` and `LOG10_API_KEY_ENV` (the name of the variable that holds the key). They can also live in `config.json` in the home (`%LOCALAPPDATA%\log10-agent`, or `$XDG_DATA_HOME/log10-agent`), where `"key": "id"` names a key file `keys/id`; the variables override the file.

## Use as a library

```toml
[dependencies]
log10-kernel = { git = "https://github.com/CubeEarthWorld/log10-agent", tag = "v0.1.0" }
log10-host = { git = "https://github.com/CubeEarthWorld/log10-agent", tag = "v0.1.0" }
```

Install the CLI with `cargo install --git https://github.com/CubeEarthWorld/log10-agent --tag v0.1.0 log10`.

## Status: development preview (v0.1.0)

APIs will change.

- The OS cells exist in `log10-cell` but are not yet wired into the `log10` CLI (that waits for the egress relay, W9b). Until then the model is offered only `read`; writes and commands need `--no-sandbox`, which runs them as your user with no OS boundary. Use it only on trusted workspaces.
- MCP servers also run outside any cell for now.
- No benchmark results are published yet.

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
