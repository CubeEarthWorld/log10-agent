# Why3 models: waste in the log10 host (round 2)

Scope: measurement, WhyML models, proofs. No Rust source was edited. Everything here is
under `spec/why3/` (and scratch under `C:\Users\mosim\bench\why3\`).

## Run

Image: `log10-why3` (Why3 1.8.0, cvc5 1.1.2, z3 4.13.3). `spec/why3/Dockerfile` is the
recipe (debian:trixie-slim + apt why3 cvc5 z3). The image in use was built before this
round, so the Dockerfile was not built here (apt may pull a different Why3 version).

```
docker run --rm -v "C:/Users/mosim/AndroidStudioProjects/log10-Agent/spec/why3:/work" log10-why3 prove -P cvc5 -t 20 header_lazy.mlw
docker run --rm -v "C:/Users/mosim/AndroidStudioProjects/log10-Agent/spec/why3:/work" log10-why3 prove -P cvc5 -t 20 request_reuse.mlw
```

Use `MSYS_NO_PATHCONV=1` from Git Bash so the volume path is not rewritten.

## Measurements (release, `cargo run -p log10-bench --release -- perf`, 901 entries)

| bench | total | per unit |
|---|---|---|
| kernel_decide (10k x 50 rules) | 115.9 ms | 11.6 us per decision |
| kernel_project (50 x 901 entries) | 25.0 ms | 0.50 ms per projection |
| kernel_log_verify (5 x 901) | 10.3 ms | 2.1 ms per verify (on open) |
| host_encode (50 x 300 turns) | 170.5 ms | 3.4 ms per request encode |
| host_catalog_search (200 x 500 tools) | 210.6 ms | 1.05 ms per search |
| host_fs_store (150 appends + read) | 213.0 ms | 1.4 ms per append |

Disk micro-test (PowerShell, same disk, 150 ops each): append line + flush 16 ms
(0.11 ms each); header rewrite as tmp file + rename 364 ms (2.4 ms each).
The header rewrite is most of the append cost.

## Candidates, ranked by measured cost x frequency

Per round the host does about 2-3 appends (Turn, one Result per call, operator text),
one encode (3.4 ms at 300 turns), and two projections (`maybe_compact` and `round`).
The LLM round itself takes seconds, so all host-side gains together are well under 1%
of a round. The ranking is for the host's own cost.

### C1. Header rewritten on every append (largest). Proof: `header_lazy.mlw`

- Waste: `crates/log10-host/src/store/fs.rs:322` (`drop(self.write_header(&w.header).await)`)
  runs in `append` (fs.rs:294-324) for every entry. `write_header` (fs.rs:280-290) writes a
  tmp file and renames it. Cost about 1.4-2.4 ms per entry, about 95% of an append.
- Optimization: the append updates the in-memory header only. The file is written at
  `Store::sync` (group commit, fs.rs:328-350), and when `open_writer` rebuilds a header
  (fs.rs:253-262). Each rebuild is also written (`reopen_v2`).
- Saving: about 2-5 ms per round at 2-3 entries per round; no change to the log.
- Result: `reopen_v1` (the code as it is, with no write on rebuild) is **unsound** under a
  lazy scheme. `counterexample_v1` in the model shows it: a torn-tail cut, then a rebuild
  that is not written, then an append and a second crash. The file's seq then matches the
  log length while its content does not. `reopen_v2` restores both invariants
  (`reopen_v2_restores`). The needed Rust change is: in `open_writer`, call
  `write_header` after the rebuild branch (fs.rs:255-261).
- Invariants the Rust must keep:
  - I_mem: the writer's in-memory header is the header of the whole journal (already true:
    `w.header.apply(entry)` per append, fs.rs:321).
  - I_disk: the file is the header of a prefix of the journal (true: only `write_header`
    writes it, and only from `w.header`).
  - The journal only shrinks at torn-tail repair (fs.rs:237-241), and that path must go
    through the rebuild branch.
- Observables that change: `header()` (fs.rs:369) and `list()` (fs.rs:379) read the file.
  In-process callers must flush before reading (or read the writer's header). Another
  process reading mid-turn would see a header that lags by up to one turn. That is a real
  difference, so it needs a decision.
- Proof status: all 15 goals Valid with cvc5. z3 runs out of memory on `fold_snoc` and on
  the two counterexample goals (the cvc5 proofs stand).
- Proved: `eager_keeps`, `lazy_append_keeps_mem`, `lazy_append_keeps_disk`, `flush_keeps`,
  `seq_check_sound` (a seq match after a crash implies the content matches),
  `reopen_v2_restores`, `flushed_file_is_eager_file` (after a flush, the file equals the
  eager file), `same_log_and_mem`. List lemmas (`fold_snoc`, `take_snoc`, `take_all`,
  `take_of_take`, `length_take`) by induction, with ghost lemma functions.
- Abstracted: the entry is an int. `Header::apply` is a concrete fold step (`31*acc+e`);
  the proofs use no property of it. Only `seq` and the fold are modelled; the real header
  has more fields. Torn tails are modelled as truncation to a prefix. No fsync or
  filesystem failure is modelled.

### C2. Request projected twice per round. Proof: `request_reuse.mlw`

- Waste: `turn` calls `maybe_compact` (`host.rs:1258`, rounds > 0), which calls `request()`
  (`host.rs:1579`) and `load` (`host.rs:1580`). Then `round` calls `request()` again
  (`host.rs:1532`) and `exchange` calls `load` again (`host.rs:1450`).
  Cost about 0.5 ms per projection at 901 entries, twice per round, plus the `declared().to_vec()`
  clone of the tool list (`host.rs:1389`).
- Optimization: keep the projection keyed by the log length and reuse it while the length
  is unchanged (take_mail at `host.rs:1262` is the only thing that may grow the log in
  between).
- Invariant: the log grows only in the live process (`live.entries` is push-only). A torn
  cut can shorten it and make a different log of the same length, so the cache must be
  dropped whenever the log is reloaded.
- Proof status: 3 goals Valid with cvc5 and z3. The proof is short, as expected: the
  projection is a pure function of the log. The gain is about 0.5 ms per round, so this is a
  cleanup, not a big win.

### Measured but not modelled (not worth a proof yet)

- C3. `view()` clones every non-operator message per encode and `declared().to_vec()`
  clones the tool list per request (`encode.rs:86-108`, `host.rs:1389`). Part of the 3.4 ms
  encode; not separated.
- C4. Incremental projection (history prefix is stable). `project` is O(tail since last
  Fold) per request (`project.rs:83-172`). About 0.5 ms at 901 entries. It needs a
  prefix-stability model of the Turn/Result group rule. The existing test
  `request_n_is_a_byte_prefix_of_request_n_plus_1` (`model/tests.rs:157`) is the empirical
  invariant.
- C5. `catalog search` at 1.05 ms per query over 500 tools; runs only on tool_search calls.
- C6. `authorize_with` (`host.rs:2354`): `rules()` clones the rule vectors per call, and
  `root.config()` scans the log backwards (`session.rs:28`). Measured decision cost is
  11.6 us, so per-call cost is tens of us against millisecond tool runs. Low.
- C7. `put_blob` syncs and renames each blob (`fs.rs:407-431`). This is durability, not
  waste; not a candidate.

## Files

- `Dockerfile`: image recipe (not built in this round; see above).
- `header_lazy.mlw`: C1 model and proofs (+ two ghost counterexample functions).
- `request_reuse.mlw`: C2 model and proofs.
- `negative_check.mlw`: false goals that must be reported Unknown. They are, so the
  provers are not vacuous. Note: an unproved lemma is still assumed by goals after it, so
  every lemma in a model must be Valid. Each model in this directory is Valid for every
  lemma.

## Next steps (Rust, not done here)

1. C1: change `FsStore::append` to skip `write_header`; add `write_header` to the rebuild branch of
   `open_writer`; flush the writer's header in `header()` and `list()` for in-process callers.
   Tests: byte-equality of the head file after `sync`; proptest that random append/crash/reopen
   sequences give the same `read`, `list` and header as the current code (the eager
   `FsStore` is the oracle).
2. C2: cache the projection in `turn`/`round`, keyed by log length; drop it on reload. Test:
   `request()` output equal for every turn in an existing mock-session test.
