<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="logo.svg">
    <img src="assets/logo-black.svg" alt="log10" width="160">
  </picture>
</p>

# log10

An agent harness in Rust: a pure kernel decides what a model may do, a host runs the model and tools, and OS cells confine the tools. The log is append-only and hash-chained; permissions are single-use grants; safety invariants are verified in Why3 (`spec/why3/model`).

Specs: [design.md](spec/design.md) · [ui.md](spec/ui.md) · [workplan.md](spec/workplan.md)

## Crates

| crate | role |
| --- | --- |
| `log10-proto` | Command and event types |
| `log10-kernel` | Log, projection, policy, grants, mandates, scheduler, tool catalog (pure, no I/O) |
| `log10-cell` | OS sandbox (Windows AppContainer + Job, Linux namespaces + seccomp + Landlock) and cell executor |
| `log10-host` | Actor, store, model wires, egress, conductor |
| `log10-ext` | Built-in extensions (files, commands, MCP, A2A, media, web, memory) |
| `log10-secrets` | OS secret store |
| `log10-browser`, `log10-desktop` | Browser and desktop control |
| `log10` | CLI and TUI (`exec`, `serve`, `trust`, `doctor`, `ext`) |
| `log10-gui`, `log10-ui` | Desktop/Web shell and Dioxus WASM UI |
| `log10-bench` | Benchmarks (not published) |

## Build & Run

Pure Rust 1.91+ (no C toolchain).

```sh
cargo build --release          # target/release/log10
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

```sh
log10 trust .
log10 exec "task text"
```

Configure via `LOG10_PROVIDER`, `LOG10_BASE_URL`, `LOG10_MODEL`, `LOG10_API_KEY_ENV`, `LOG10_EFFORT`, or `config.json` in `%LOCALAPPDATA%\log10` / `$XDG_DATA_HOME/log10` (API keys live in the OS secret store).

## Use as a library

```toml
[dependencies]
log10-kernel = { git = "https://github.com/CubeEarthWorld/log10-agent", tag = "v0.1.0" }
log10-host = { git = "https://github.com/CubeEarthWorld/log10-agent", tag = "v0.1.0" }
```

```sh
cargo install --git https://github.com/CubeEarthWorld/log10-agent --tag v0.1.0 log10
```

## Status

Development preview (`v0.1.0`); APIs will change. `log10 exec` runs tools in an OS cell for trusted folders (`log10 trust <folder>`); `--cell host` runs unconfined and is only for already-isolated environments.

## Benchmarks (`log10` vs `pi`)

Windows 11, `log10-bench polyglot` (`meta/muse-ember` via OpenRouter, `effort=medium`, 10 exercises in Python/Rust/JS):

| Metric | `log10` | `pi` |
| --- | ---: | ---: |
| Solved (`pass@1`) | **9/10** | 5/10 |
| Requests | **64** | 63 |
| Uncached input tokens | **161,151** | 162,044 |
| Cached input tokens | **183,564** | 139,020 |
| Cache hit rate | **53.3%** | 46.2% |
| Output tokens (reasoning) | **45,260 (28,152)** | 32,548 (n/a) |
| Total wall time (median) | **179s (14.3s)** | 1,066s (17.8s) |
| Median working set | **10.8 MiB** | 159.7 MiB |
| Total cost (USD) | **$0.03948** | $0.03303 |

Startup RSS: `log10 --version` **4.74 MiB**, `log10 exec --dump-request -- hello` **5.00 MiB**.

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
