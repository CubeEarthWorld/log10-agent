<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="logo.svg">
    <img src="assets/logo-black.svg" alt="log10" width="160">
  </picture>
</p>

# log10

An agent harness in Rust: a pure kernel decides what a model may do, a host runs the model and the tools, and OS cells confine the tools. The log is append-only and hash-chained; permissions are single-use grants, and the safety invariants are modelled in Why3 (`spec/why3/model`).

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

The provider is chosen by `LOG10_PROVIDER`, `LOG10_BASE_URL`, `LOG10_MODEL` and `LOG10_API_KEY_ENV` (the name of the variable that holds the key). They can also live in `config.json` in the home (`%LOCALAPPDATA%\log10`, or `$XDG_DATA_HOME/log10`), where `"key": "id"` names a key file `keys/id`; the variables override the file.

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

## Benchmarks (`log10` vs `pi`)

Measured on Windows 11 with `log10-bench polyglot` (`meta/muse-ember` via OpenRouter, `LOG10_OPENROUTER_PROVIDER=meta`, `LOG10_EFFORT=medium`, both harnesses run side-by-side; `10` exercises across Python, Rust, and JavaScript):

| Metric | `log10` (pre-R1/R4/S) | `log10` (current) | `pi` (same run) |
| --- | ---: | ---: | ---: |
| Solved (`pass@1`) | 8/10 | **9/10** | 5/10 |
| Requests | 133 | **64** | 63 |
| Uncached input tokens | 214,709 | **161,151** | 162,044 |
| Cached input tokens | 548,804 | **183,564** | 139,020 |
| Cache hit rate | 71.9% | **53.3%** | 46.2% |
| Output tokens (reasoning) | 91,099 (67,469) | **45,260 (28,152)** | 32,548 (n/a) |
| Total wall time (median) | 333s (32.1s) | **179s (14.3s)** | 1,066s (17.8s) |
| Median working set | 12.1 MiB | **10.8 MiB** | 159.7 MiB |
| Total cost (USD) | \$0.06922 | **\$0.03948** | \$0.03303 |

Startup RSS (`log10-bench rss`): `log10 --version` **4.74 MiB** (4,972,544 B), `log10 exec --dump-request -- hello` **5.00 MiB** (5,238,784 B).

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
