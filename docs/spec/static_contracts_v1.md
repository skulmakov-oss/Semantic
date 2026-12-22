# Static contract verification v1 (SEP-W5 / GAP-07)

Status: delivered, report-only. Implementation: `crates/sm-front/src/contract_static.rs`;
CLI: `smc contracts`, `smc contracts-verify` (`crates/smc-cli/src/app.rs`);
tests: unit tests in `contract_static.rs`, VM-differential tests in `tests/w5_static_contracts.rs`.

## Obligations

| kind | generated for | claim |
|---|---|---|
| `call-requires` | each call of a user function with clauses, per `requires` clause | the clause holds for this site's arguments |
| `call-invariant-entry` | per `invariant` that does not mention `result` | holds at entry for this site |
| `call-ensures` / `call-invariant-exit` | per `ensures` / `invariant` | holds after running the callee on this site's arguments |
| `fn-ensures` / `fn-invariant-entry` / `fn-invariant-exit` | each function with `ensures`/`invariant` | holds for **every** input of a finite domain that satisfies `requires` |

Call-site obligations are decided only when every argument is a constant expression
(evaluated with no locals in scope). Otherwise they are `unknown` ("non-constant argument").

A finite domain is: `bool` (2 points); an integer parameter whose interval, read from
literal comparisons `x op c` / `c op x` in the `&&`-conjuncts of `requires`, has fewer than
2^20 values; or a narrow type (`i8`/`u8`). The product must be at most `max_domain`
(default 65 536). Every enumerated point is filtered through the real `requires`, so the
interval only needs to over-approximate. Other domains give `unknown` ("not finite").

## Verdicts

* `proved`: the clause evaluated to `true` (at every admitted point for `fn-*`).
* `refuted`: it evaluated to `false`. The detail carries the arguments or the first
  counterexample in enumeration order (last parameter varies slowest).
* `unknown`: anything else. That covers a trap, fuel or depth exhaustion, a construct outside
  the fragment, any builtin call, or an undecided `requires`. The detail names the reason.

Claims are conditional on reaching the site. Reachability is not analysed, so a refuted site
in dead code is reported and the program is still admitted.

## Evaluated fragment and semantics

The fragment is a bounded, effect-free interpreter of the VM's deterministic semantics:

* Values: `bool`; integers by family (`i32`, `u32`, `i8..u64`), stored as `i128`.
  Unsuffixed literals adopt their peer's family, as the type checker does.
* `i32` `+ - *` and unary `-` **wrap** (two's complement), per the frozen policy in
  `foundation_source_profile_v1.md`. Every other width **traps** on overflow.
  `/` and `%` trap on zero, and on `MIN / -1` and `MIN % -1` in all signed widths.
  Shifts are outside the fragment.
* Binary operators evaluate both operands, as the VM does. A trap in either operand is a
  trap even when `&&`/`||` would not need it.
* Statements: `let`, `const`, assignment, `if`, `guard`, `while`, `for` over an integer
  range literal (`break`/`continue` inside `for` are not modeled, see #2045), `return`,
  expression statements; block and `if` expressions.
* Calls: non-generic user functions with positional arguments. The callee's own
  `requires`, entry invariants, `ensures` and exit invariants are checked as at run time,
  and a failure is a trap. Builtins are never evaluated, so no effect can happen.
* Limits (`ProverLimits`): fuel 200 000 steps per obligation (per point for `fn-*`),
  call depth 64, domain 65 536.

## Proof certificates

`smc contracts <in> --cert <out>` writes:

```
SEMANTIC-CONTRACT-PROOF/1
source sha256:<hex of the bundled source>
limits fuel=<n> depth=<n> domain=<n>
o<TAB><kind><TAB><caller|-><TAB><callee><TAB><clause><TAB><site|-><TAB><verdict><TAB><detail>
...
digest sha256:<hex of all preceding bytes>
```

`smc contracts-verify <in> <cert>` accepts the certificate only if all four checks pass:

1. the digest matches;
2. the header and format are known;
3. the source hash equals the bundled input;
4. re-running the prover with the recorded limits reproduces every line byte for byte.

The checker is therefore the prover itself re-executed, not a smaller kernel. The digest
detects accidental corruption only. It is not a signature, so anyone can recompute it, and
forgery resistance comes from step 4. Tests cover a stale digest, a forged verdict with a
recomputed digest, a different source, and truncation.

## Relation to run-time checks

Run-time contract checks are **always** emitted and executed. No artifact or VM field
carries a proof, and the verifier sees none, so nothing is skipped on the compiler's word.
Eliding a check would require a versioned, verifier-visible proof chain for the exact
obligation that preserves traps and effects. That chain does not exist, and it is future work.
`--deny refuted` fails only the `smc contracts` command. Compilation and admission are
unchanged.

## Known limits

* No symbolic reasoning: unbounded parameters (plain `i32` with no literal bounds) are only
  checked at constant call sites.
* Closures, sequences, records, ADTs, text and quad values are outside the fragment. Laws
  over those carriers (the original A01 closure/table witnesses) stay `unknown`. They must be
  restated over integer encodings, as in the W5 `A01_contract_laws.sm` witness.
