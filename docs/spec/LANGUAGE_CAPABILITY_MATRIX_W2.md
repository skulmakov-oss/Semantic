# Semantic vs Rust: capability matrix after SEP-W2 (candidate)

Baseline: the read-only audit at S3 dd6f3763: 129 rows, 34 SUPPORTED / 17 PARTIAL / 78 MISSING. Probes and per-row evidence
are in the S4 evidence root (audit/). This table lists the rows W2 changed and the dependency-ordered plan for the rest.
Priority follows the audit (P1 = high value and feasible).

## Closed or advanced in W2 (branch evo-w2/lang-expansion)

| Area | Feature | Before | After | Commit | Format |
|---|---|---|---|---|---|
| Collections | `map_remove` (scalar and record keys, persistent AVL delete) | MISSING | SUPPORTED | 21b422b | rev30 `CAP_MAP_REMOVE` |
| Equality | `==`/`!=` on Bytes and Map (structural, Steps-charged) | MISSING | SUPPORTED | 21b422b | rev30 `CAP_STRUCTURAL_EQUALITY` |
| Closures | multi-parameter closures `((a, b) => ..)`, `Closure(A, B -> R)` | PARTIAL | SUPPORTED (tuple-param desugar) | f800e4a | none |
| Contracts | pure function calls in requires/ensures/invariant | MISSING | SUPPORTED (runtime-checked; static design in spec) | f800e4a | none |
| Operators | `& \| ^ ~ << >>` on i32/u32 (shift ≥32 traps) | MISSING | SUPPORTED | 021d975 | rev31 `CAP_INTEGER_BITS` |
| Floats / fixed | `< <= > >=` on f64 (IEEE; NaN false) and fx | MISSING | SUPPORTED | 021d975 | rev31 `CAP_REAL_ORDERING` |
| Traits | trait method calls `m(x, ..)` on records/enums (static dispatch) | MISSING | SUPPORTED | 80a3668 | none |
| Traits | trait method calls on bounded `T: Trait` | MISSING | SUPPORTED (monomorphized) | 80a3668 | none |
| Text | `f"..{expr}.."` interpolation | MISSING | SUPPORTED | 6090279 | none |
| Text | `to_text(f64)` | MISSING | SUPPORTED | 6090279 | none |
| Generics / HOF | inline closure literals as generic arguments (`seq_fold(xs, 0, ((a, b) => a + b))`) | MISSING | SUPPORTED | 227865b | none |
| Native ISA | x86-64 typed instruction model, encoder and catalogs | none | SLICE (see docs/isa/) | 3c71e99 | separate (no SemCode) |

Old programs keep their meaning: every new surface was a compile error before. Artifacts take the lowest header that
covers what they use (rev30/rev31 only when a new builtin appears). A downgrade relabel is rejected by the verifier.

## Remaining P1, dependency order (next waves)

1. **Typing core.** Type-variable locals and `Sequence(T)` locals in generic bodies. This unblocks `seq_map`/`seq_filter` and the `==`-on-T bound (`T: Eq`).
2. **Generic records/enums.** Applied type arguments in `Type::Record`/`Type::Adt` plus monomorphized layouts. Needs a typecheck representation change, so it gets its own wave.
3. **Integer widths i8..u64 and `as`/From conversions.** New `Value` families, which means a SemCode rev and verifier domains.
4. **Patterns.** Nested and tuple patterns, range-arm lowering, `if let` statements, `while let`.
5. **Errors.** `unwrap`/`unwrap_or`/`expect`/`panic` as trap-on-None builtins with explicit trap codes.
6. **Short-circuit `&&`/`||`.** Changes the evaluation order of accepted programs that have side effects. The current spec does not promise eager evaluation. Needs a versioned decision (an edition flag) before it lands.
7. **Recursive enums.** Indirection plus a verifier size bound.
8. **Misc.** Index assignment `xs[i] = v`, `for k in map`, top-level `const`, selective import of records/enums, method syntax `x.m()`, inherent impls, escape decoding, diagnostic spans on E0201.

GAP09 (metaprogramming) is evaluated in the S4 evidence (GAP09_EVALUATION.md). Recommendation there: no macros; generics, traits and f-strings first.
