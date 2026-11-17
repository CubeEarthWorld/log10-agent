import Lake
open Lake DSL

/-! Lean model of crates/log10-kernel (spec/v2/design.md §6, spec/v2/workplan.md L1).

`Log10` holds the model and the frozen statements: warnings are errors there.
`Log10Proofs` holds the proofs: `sorry` stays a warning so the proving loop can build while
proofs are open; `scripts/lean-prove.sh --strict` fails while any `sorryAx` remains. -/

package log10 where
  leanOptions := #[⟨`linter.unusedVariables, true⟩]

@[default_target]
lean_lib Log10 where
  globs := #[.one `Log10, .submodules `Log10.Model, .submodules `Log10.Statements]
  leanOptions := #[⟨`warningAsError, true⟩, ⟨`linter.unusedVariables, true⟩]

@[default_target]
lean_lib Log10Proofs where
  globs := #[.submodules `Log10.Proofs]
  leanOptions := #[⟨`linter.unusedVariables, true⟩]
