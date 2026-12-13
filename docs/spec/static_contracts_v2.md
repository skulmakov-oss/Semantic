# Contract proof calculus scp-2 (SEP-W5R / GAP-07)

Status: delivered in stages; this document is normative for what is implemented.
Code:
- `crates/smc-cli/src/contract_proof.rs` (prover and checker);
- `sm_vm::run_verified_function_semcode_observing_asserts` and `sm_vm::semcode_assert_sites`;
- `sm_ir::AssertOrigin` and `sm_ir::compile_program_to_semcode_with_assert_origins`;
- `sm_front::contract_static::finite_param_points`.

CLI:
- `smc contracts <in> --calculus scp-2 [--json] [--cert F] [--deny refuted] [--opt-level O0|O1] [--max-steps N]`
- `smc contracts-verify <in> <F>`

`scp-1` (`static_contracts_v1.md`) remains the default calculus, unchanged.

## 1. Objects

* **Artifact** `A` is the SemCode the input compiles to, at the given opt level. It is
  byte-identical to the artifact `smc compile` publishes, and a test pins the hash.
* **Site** `σ = (f, pc)` is an `ASSERT` instruction of `A`. Every run-time check the
  compiler emits is an `ASSERT`, so the sites are a complete enumeration of A's checks.
  Each site carries an **origin**, recorded by lowering on the IR instruction and carried
  through every pass: `assert`, `requires#i`, `ensures#i`, `invariant-entry#i`,
  `invariant-exit#i`, `panic`, `adt-payload` or `match-fallthrough`.
  * The origin is used only for reporting; soundness never depends on it.
  * If lowering and the artifact disagree on a function's assert count, its sites are
    `unattributed`.
  * Source positions are best effort and refer to the bundled source. The digest of that
    source is recorded.
* **Profile** `P` is the verified-local execution profile of `smc run-smc`, with an
  optional explicit Step quota (`--max-steps`). It includes the cost model (legacy-v1).
* **Execution** `⟦A, F, v⃗⟧_P` is the run of the trusted VM on `A` from entry `F` with
  arguments `v⃗` under `P`, with the host unavailable and `print` discarded.
  * The VM is deterministic: no host input, and the PRNG is seeded by the program. So an
    execution is a function of `(A, F, v⃗, P)`.
  * It ends in exactly one of:
    * a normal return;
    * an assertion failure at one site;
    * another trap (division by zero, overflow, borrow conflict);
    * a quota stop;
    * a host-input failure;
    * another VM error.

## 2. Judgements

| judgement | meaning |
|---|---|
| `P ⊢ program: σ holds` | the execution `⟦A, main, ()⟧_P` never fails at `σ` |
| `P ⊢ program: σ fails` | that execution fails at `σ` |
| `P ⊢ fn F: σ holds` | for every admissible `v⃗` (one on which `F`'s own `requires` sites do not fail), `⟦A, F, v⃗⟧_P` never fails at `σ` |
| `P ⊢ fn F: σ fails at v⃗` | `v⃗` is admissible and `⟦A, F, v⃗⟧_P` fails at `σ` |

These are **partial-correctness claims relative to `P`**: "never fails" includes never
reaching `σ`. Every proof names its profile, so a claim cannot be transferred to
another quota.

## 3. Rules (stage A: evaluation)

Write `E = ⟦A, main, ()⟧_P`, with `held(σ)` (executions of `σ` whose condition was true) and
`end(E)`.

* **(closed-fail)** If `E` ends in an assertion failure at `σ`, then `σ fails`.
* **(closed-held)** If `held(σ) > 0` and `end(E)` is neither a host-input failure nor a VM
  error, then `σ holds`.
* **(closed-unreached)** If `held(σ) = 0`, `E` does not fail at `σ`, and `end(E)` is a normal
  return, an assertion failure elsewhere or another trap, then `σ holds`, vacuously. The
  detail says "unreachable".
* Otherwise the verdict is `unknown`. The two classes are:
  * `limit-quota`: a quota stop before `σ` was reached;
  * `input-dependent` or `vm-error`.

For a function `F` whose parameters have a finite candidate box `D` (`finite_param_points`):
- `bool` and `quad` are enumerated completely;
- an integer parameter gets the interval read from literal comparisons in the top-level `&&`
  conjuncts of `requires`, clipped to its type.

* **(enum-box)** `D ⊇` the admissible arguments. Each conjunct holds for every admissible
  argument, so the interval read from it contains every admissible value.
* **(enum-fail)** If some `v⃗ ∈ D` is admissible and `⟦A, F, v⃗⟧_P` fails at `σ`, then
  `σ fails at v⃗`. The first such `v⃗` in enumeration order (first parameter fastest) is
  reported.
* **(enum-held)** Suppose all of the following hold:
  1. every point of `D` was run;
  2. no admissible run failed at `σ`;
  3. no run ended in a host-input failure or VM error;
  4. `σ` was executed, or no admissible run stopped on a quota.

  Then `σ holds`.
* Otherwise the verdict is `unknown`. The classes are:
  * `limit-domain`: no finite box, or more than 65 536 points;
  * `limit-work`: more than 2·10^8 Steps in total;
  * `limit-quota`;
  * `input-dependent`.

### Soundness

* **(closed-*)** `E` is the only execution under `P`, by determinism, so the observed
  outcome *is* the semantics.
* **(enum-held)** combines (enum-box) with determinism per point. The claim quantifies over
  admissible arguments, every admissible argument is in `D`, and every point of `D` was
  executed.
* **(enum-fail)** exhibits a concrete admissible execution.

No rule turns an `unknown` into a claim.

## 4. Certificates and the independent checker

```
SEMANTIC-CONTRACT-PROOF/2
calculus scp-2
source sha256:<bundled source>
artifact sha256:<A> opt=<O0|O1>
exec context=verified-local max_steps=<n> max_calls=… max_stack_depth=… max_frames=… max_effect_calls=… cost_model=legacy-v1
limits points=<n> steps=<n>
s	<i>	<function>	<pc>	<kind>	<clause|->        (every site of A, in order)
p	<scope>	<i>	<verdict>	<method>	<witness|->	<detail>
digest sha256:<all preceding bytes>
```

`contracts-verify` accepts only if every check below passes:

1. The digest matches and the format and calculus are known.
2. The source hash equals the bundled input.
3. Recompiling at the recorded opt level gives exactly the recorded artifact hash.
4. The profile is verified-local, with only `max_steps` free.
5. The `s` lines equal the artifact's sites, all of them and in order.
6. Every `proved` or `refuted` claim **re-checks**. The checker applies the rules of §3 with
   its own code, sharing with the prover only the compiler (for identity), the domain box
   and the VM:
   * program claims re-run `main`;
   * function claims re-enumerate the whole box, with no work budget;
   * a refutation's witness must be the first failing admissible point.

`unknown` lines claim nothing. Tests cover all of the following, each with a recomputed
digest:
- a forged refutation and a forged proof;
- a moved witness;
- a dropped site;
- a changed opt level;
- a changed profile, where the same claims under 100k Steps do not re-check for A01;
- a different source;
- tampering without resealing.

## 5. Run-time checks

They are unchanged in stage A. Elision is specified in §7 once delivered.

## 6. Original witnesses (stage A)

| witness | result |
|---|---|
| A01_main (original: records, Sequence tables, closures, Option/match, quad builtins, text) | Default profile: all 17 sites `unknown (limit-quota)`, because the program needs 124 446 Steps (GAP-04). With `--max-steps 200000`, all 17 are proved: the 7 law asserts hold, and the 10 negative-path `assert(false)` and match traps are unreachable. The certificate re-checks. |
| A01_neg_false_law | the original `assert(r.and_comm)` is refuted at its own site |
| A01_counterexample_closure_compose | proved |
| P06a / P06b / P06c | P06a: the call site `requires` and `ensures` are proved. P06b: `requires` is refuted. P06c: proved. P06a's universal `ensures` is `unknown (limit-domain)` in stage A. |
