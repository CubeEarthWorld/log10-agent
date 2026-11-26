# Why3 model: mapping from the (retired) Lean specification

The formal model of `spec/v2/design.md` §3 and §6 was written in Lean 4
(`spec/lean/`) and has been migrated to WhyML (`spec/why3/model/`); `spec/lean` and
`scripts/lean-prove.sh` were then removed, so this Why3 tree is the only formal model.
This file is the mapping: every Lean definition and every Lean statement has a Why3
counterpart with the same meaning. `model/statements.sha256` freezes the model
definition modules (`core`, `batch`, `brief`, `grant`, `mandate`, `project`, `sched`)
and the two statements files; the `lemmas_*.mlw` files are proof scaffolding, are not
frozen, and can only add facts (never weaken a statement). Editing a frozen file makes
`scripts/why3-prove.sh` refuse to run until the hash list is regenerated on purpose:

```
cd spec/why3 && sha256sum model/core.mlw model/batch.mlw model/brief.mlw \
  model/grant.mlw model/mandate.mlw model/project.mlw model/sched.mlw \
  model/statements_*.mlw > model/statements.sha256
```

Run the whole loop (Docker image `log10-why3`: Why3 1.8, cvc5, z3):

```
docker build -t log10-why3 spec/why3
scripts/why3-prove.sh            # inventory
scripts/why3-prove.sh --strict   # exit 1 while any goal is unproved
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
| `nested_labels_tighten_next` | same | unproved (the helper with the same name in `lemmas_grant` times out) |
| `reviewer_answer_is_once` | same | proved |
| `tightening_never_loosens` | same | proved |
| `developer_deny_final` | same | proved |
| `more_labels_never_loosen` | same | proved |
| `project_prefix` | same | proved |
| `lineage_le_root` | same | proved |
| `budget_never_exceeded` | same (+ nonnegative budget) | unproved (needs the scheduler step invariants) |
| `starts_within_budget` | same | unproved (needs the start-loop bound) |
| `labels_monotone` | same | proved |
| `child_labels_inherited` | same | proved |
| `outside_allow_needs_rule` | same | unproved (helper `decide_loose_allow_rule` times out) |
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
| `layer_single_pass_equiv` | same | unproved (single-pass vs multi-pass fold) |
| `insertLabels_mem_equiv` | same | proved |
| `sched_complete_no_new_orphans` | same | unproved (needs an invariant over `cancel_orphans`) |
| `project_resultsFor_equiv` | same | unproved (needs an induction over the tail) |

## Proof scaffolding (`lemmas_*.mlw`)

`lemmas_core` / `lemmas_project` / `lemmas_grant` / `lemmas_mandate` / `lemmas_batch`
/ `lemmas_brief` / `lemmas_sched` carry the list, fold, projection, mandate, planner,
brief and scheduler lemmas; `lemmas_decide` carries the layer and `decide` lemmas.
Scaffolding facts that are not yet proved are written as `goal`, never as `lemma` and
never as an `axiom`: Why3 would otherwise let later goals assume them.

`scripts/why3-prove.sh` prints the live inventory. Measured status (cvc5, z3 as the
fallback, `split_vc`, 45 s per goal): 23 of the 30 statements are proved. Unproved:
`nested_labels_tighten_next`, `outside_allow_needs_rule` (the `decide` monotonicity
lemmas in `lemmas_decide` time out), `budget_never_exceeded` and `starts_within_budget`
(the scheduler step invariants are not ported yet), `layer_single_pass_equiv`,
`sched_complete_no_new_orphans` and `project_resultsFor_equiv` (they need the single-pass
fold, the `cancel_orphans` and the `find_result` inductions). Their `goal` text is the
frozen statement, so they are obligations, not gaps in the model.
