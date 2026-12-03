# Why3 model: mapping from the (retired) Lean specification

The formal model of `spec/v2/design.md` §3 and §6 was written in Lean 4
(`spec/lean/`) and has been migrated to WhyML (`spec/why3/model/`); `spec/lean` and
`scripts/lean-prove.sh` were then removed, so this Why3 tree is the only formal model.
This file is the mapping: every Lean definition and every Lean statement has a Why3
counterpart with the same meaning. `model/statements.sha256` freezes the model
definition modules and the statements files. For `statements_kernel.mlw` it also
freezes `lemmas_k_*.mlw` and `witnesses_kernel.mlw`: predicates its goals use as premises
or conclusions (`host_idem`, `shape_ok`, `wild_with`, `enc_first_ok`, `nodup`, …) are
defined there. The other `lemmas_*.mlw` files are proof scaffolding, are not frozen, and
can only add facts (never weaken a statement). Editing a frozen file makes
`scripts/why3-prove.sh` refuse to run until the hash list is regenerated on purpose. Hash
LF files only, as `.gitattributes` stores them: hashes of CRLF copies fail in CI.

```
cd spec/why3 && sha256sum \
  model/{core,batch,brief,grant,mandate,project,sched}.mlw \
  model/{attention,canon,chain,cond,name,pin,recover,recover_bridge,seal,verdict,wire}.mlw \
  model/memory.mlw model/lemmas_k_*.mlw model/statements_*.mlw model/witnesses_kernel.mlw \
  > model/statements.sha256
```

Run the whole loop (Docker image `log10-why3`: Why3 1.8, cvc5, z3):

```
docker build -t log10-why3 spec/why3
bash scripts/why3-prove.sh            # inventory
bash scripts/why3-prove.sh --strict   # exit 1 while any goal is unproved
```

## Model definitions (131 in Lean)

| Lean (`spec/lean/Log10/Model`) | Why3 (`spec/why3/model`) | status |
|---|---|---|
| `Core.lean`: `Name`, `Labels`, `subset`, `Class`/`Class.rank`, `Mode`/`strictness`, `Permit`/`Permit.rank`/`Permit.join`, `Decision`/`Decision.rank`/`Decision.join`, `Permit.toDecision`, `inside`, `floor`, `privateLabel`, `externalLabel` | `core.mlw`: `Name`=`list int`, `subset`, `klass`/`class_rank`, `mode`/`strictness`, `permit`/`permit_rank`/`permit_join`, `decision`/`decision_rank`/`decision_join`, `permit_to_decision`, `inside`, `is_floor`, `private_label`, `external_label` | ported |
| `Core.lean`: `Pattern`, `Pattern.covers`, `Pattern.spec`, `Rule`, `Subject`, `Rule.matches`, `Rule.spec`, `lexLe`, `Rules`, `View`, `Budget`, `Mandate` | `core.mlw`: `pattern`, `covers`, `pattern_spec`, `rule`, `subject`, `matches`, `rule_spec`, `lex_le`, `rules`, `view`, `budget`, `mandate` | ported |
| `Core.lean`: `layer`, `base`, `meet`, `rolesOf`, `Verdict`, `finish`, `restrictedHit`, `replaceBy`, `decideLoose`, `tight`, `decideTouch` | `core.mlw`: `layer` (via `hit`/`hits`/`max_spec`/`win_of`/`layer_of_hits`), `base`, `meet`, `roles_of`, `verdict`, `finish`, `restricted_hit`, `replace_by`, `decide_loose`, `tight`, `decide_touch` | ported |
| `Grant.lean`: `Grant`, `mint`, `Grant.redeem`, `authorize`, `authorizeNested`, `stepNested`, `takeGrant`, `runPorts`, `Scope`, `Choice`, `By`, `Answer`, `reviewerAnswer`, `ScopeKey`, `Subject.scope`, `answerRule`, `Inst`, `Queue`, `offered`, `allowedBy`, `sameCard`, `ask`, `Resolved`, `answer` | `grant.mlw`: `grant`, `mint`, `redeem`, `authorize`, `authorize_nested`, `step_nested`, `take_grant`, `run_ports`, `scope_kind`, `choice`, `by_kind`, `ans`, `reviewer_answer`, `scope_key`, `subject_scope`, `answer_rule`, `inst`, `Queue`=`list inst`, `offered`, `allowed_by`, `same_card`, `ask`, `resolved`, `answer` | ported |
| `Batch.lean`: `Touch`, `clash`, `conflicts`, `planGo`, `plan` | `batch.mlw`: `touch`, `clash`, `conflicts`, `plan_go`, `plan` | ported |
| `Brief.lean`: `briefBound`, `Piece`, `Present`, `Episode`, `episode` | `brief.mlw`: `brief_bound`, `piece`, `present`, `episode`, `episode_of` | ported |
| `Mandate.lean`: `deadlineLe`, `Budget.le`, `View.le`, `Mandate.le`, `attenuate`, `lineage` | `mandate.mlw`: `deadline_le`, `budget_le`, `view_le`, `mandate_le`, `attenuate`, `lineage` | ported |
| `Project.lean`: `Speaker`, `Outcome`, `Entry`, `labelsOf`, `report`, `Role`, `Part`, `Message`, `indexed`, `lastFold`, `findResult`, `matchCalls`, `projectGo`, `projected`, `project` | `project.mlw`: `speaker`, `outcome`, `entry`, `labels_of`, `report`, `role`, `part`, `message`, `indexed`, `last_fold`, `find_result`, `match_calls`, `project_go`, `projected`, `project` | ported |
| `Sched.lean`: `Status`, `Task`, `Slot`, `State`, `Event`, `Wake`, `Refusal`, `Action`, `terminal`, `State.new`/`resuming`/`reserved`/`running_count`/`writers_running`/`started`/`capacity`/`ready`/`stop`/`add`, `lookup`, `firstDup`, `placeAll`, `addRounds`, `cancelOrphans`, `finishSlot`, `stepEvent`, `startLoop`, `step`, `run` | `sched.mlw`: `status`, `task`, `slot`, `st`, `event`, `wake`, `refusal`, `action`, `terminal`, `st_new`/`st_resuming`/`reserved`/`running_count`/`writers_running`/`started`/`capacity`/`ready`/`stop_state`/`add_state`, `lookup`, `first_dup`, `place_all`, `add_rounds`, `cancel_orphans`, `finish_slot`, `step_event`, `start_loop`, `step`, `run` | ported |
| `Statements/Optimizations.lean`: `layerStep`, `layerFast`, `insertLabel`, `insertLabels`, `noPendingOrphan`, `resultsFor`, `scanResults` | `statements_optimizations.mlw`: `layer_step`, `layer_fast`, `insert_label`, `insert_labels`, `no_pending_orphan`, `results_for`, `scan_results` | ported |

Model choices carried over unchanged: names are `int` segment lists (0 = cell, 1 =
config); hashes are injective; integers stand for Rust `u64`/`usize`. Because Why3
integers can be negative, the two scheduler statements carry `0 <= b.tokens` and
`0 <= b.writers`, which the Lean `Nat` type made implicit; every other statement is
unchanged.

## Statements (30 in Lean)

Invariants (`Statements/Invariants.lean` → `statements_invariants.mlw`):

| Lean statement | Why3 goal | status |
|---|---|---|
| `effects_bounded_by_grants` | same | proved |
| `redeem_iff_same_subject` | same | proved |
| `authorize_only_on_allow` | same | proved |
| `answer_grants_only_on_allow` | same | proved |
| `nested_only_outside_allow` | same | proved |
| `nested_labels_tighten_next` | same | proved |
| `reviewer_answer_is_once` | same | proved |
| `tightening_never_loosens` | same | proved |
| `developer_deny_final` | same | proved |
| `more_labels_never_loosen` | same | proved |
| `project_prefix` | same | proved |
| `lineage_le_root` | same | proved |
| `budget_never_exceeded` | same (+ nonnegative budget) | proved |
| `starts_within_budget` | same | proved |
| `labels_monotone` | same | proved |
| `child_labels_inherited` | same | proved |
| `outside_allow_needs_rule` | same | proved |
| `restricted_needs_human` | same | proved |
| `plan_partitions_in_order` | same | proved |
| `plan_no_clash_in_group` | same | proved |
| `answer_reaches_only_its_instance` | same | proved |
| `answer_rule_is_its_scope_key` | same | proved |
| `episode_bounded` | same | proved |
| `episode_keeps_labels` | same | proved |

Optimizations (`Statements/Optimizations.lean` → `statements_optimizations.mlw`):

| Lean statement | Why3 goal | status |
|---|---|---|
| `decide_unjudged_noop_when_ask` | same | proved |
| `decide_restricted_noop_when_askHuman` | same | proved |
| `layer_single_pass_equiv` | same | proved |
| `insertLabels_mem_equiv` | same | proved |
| `sched_complete_no_new_orphans` | same | proved |
| `project_resultsFor_equiv` | same | proved |

## Proof scaffolding (`lemmas_*.mlw`)

`lemmas_core` / `lemmas_project` / `lemmas_grant` / `lemmas_mandate` / `lemmas_batch`
/ `lemmas_brief` / `lemmas_sched` / `lemmas_budget` carry the list, fold, projection,
mandate, planner, brief and scheduler lemmas; `lemmas_decide`, `lemmas_roles`,
`lemmas_hits`, `lemmas_lay`, `lemmas_mono` and `lemmas_unfold` carry the layer and
`decide` lemmas; `lemmas_layer` carries the single-pass fold. Scaffolding facts that are
not yet proved are written as `goal`, never as `lemma` and never as an `axiom`: Why3
would otherwise let later goals assume them.

The modules are small on purpose: a lemma in a goal's context can make it time out. Run
the whole loop, not one file, after adding a lemma or a `use`.

`scripts/why3-prove.sh` prints the live inventory. Measured status (2026-12-01; cvc5,
then z3 for 10 s, then cvc5 with `inline_goal`; `split_vc`, 30 s per goal): all 30
statements and every lemma are proved (311 goals, 0 unproved), with no `axiom`, `assume`
or `admit`.

That run was before the kernel parts below were added. With them, frozen (27 files), one
`--strict` run on 2026-12-02 proved all 675 goals with 0 unproved and exit code 0. Some proofs
take more than 30 s on a busy machine (`go_bridge` 33 s), so the script tries a goal that is
still open with cvc5 at four times the limit last. With `pin.mlw` and its goals added (P1),
one `--strict` run on 2026-12-02 proved all 694 goals with 0 unproved. `wire.mlw` (P2) makes
30 frozen files; the `--strict` run with it proved all 698 goals with 0 unproved.

## Kernel parts beyond the Lean model (`statements_kernel.mlw`)

| Goals | Rust | Model |
|---|---|---|
| `n1`–`n7` | `key.rs`: `under`, `covers`, `host_forms`, the canonical names, the instance-key preimage | `name.mlw`, `canon.mlw` |
| `c1`–`c3` | `decide.rs`: argument conditions, the early returns without digests | `cond.mlw` |
| `a1`–`a8` | `attention.rs`: `ask`, `answer`, `withdraw`, the verdict join | `attention.mlw`, `verdict.mlw` |
| `s1`–`s3` | `seal.rs`: `take`, the answers, `restore` | `seal.mlw` |
| `l1`–`l5` | `log.rs`: the chain, `canonical` JSON | `chain.mlw` |
| `r1`–`r4` | `recover.rs` | `recover.mlw`, `recover_bridge.mlw` |
| `p1`–`p4` | host `open`/`record`/`refresh`/`prepare`, `catalog.rs`, the `tools` and `role_data` of `Admin::Config` | `pin.mlw` |
| `w1`–`w2` | `wire.rs` `SetSecret`/`Models`, their dispatch in `transport.rs` | `wire.mlw` |

What these do not prove:

- The parsers and std (`url`, IDNA, `u16`, `to_lowercase`) are abstract. N2, N3 and N7 take
  what they need of them as premises, and Why3 has no witness that those premises can hold
  together. Rust tests sample them: `any_canonical_name_is_stable` (N2), `the_star_never_moves`
  and `a_wildcard_pattern_is_canonical_like_a_target` (N3, N7). N3 also leaves out the empty
  domain (`net:*.`), which matches nothing.
- blake3 is injective by premise (L3), and the JSON scalars' encoding is self-delimiting by
  premise (L5). `Encode` errors are left out.
- R2 ties `recover.mlw` to `project.mlw`. That `project.rs` pairs the same way is by reading.
  Repeated and empty ids are inside R1–R3, but have no concrete witness.
- The models mirror the Rust code by reading, not by extraction.
- Not modelled: the details on a card, `Verdict::used`, the `holds` comparisons, strict JSON,
  `relative`, the argument hash of `Subject::new`, `labels.rs`, what the Host does with answered
  rules, and concurrency other than `Seal::take` as an atomic swap.
