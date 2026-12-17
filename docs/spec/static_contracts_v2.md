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
| `P ⊢ fn F: σ fails in context A+ at v⃗` | Method `construct-v1` only. The typed extension preserves every original function. Its admitted arguments cause `⟦A+, F, v⃗⟧_P` to fail at that exact original site. |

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

## 3b. Rules (stage B: method `sym-sat`)

Used for a function scope `fn F` whose parameters have no finite admissible
box (or more than `max_points` points).

**Encoding.** The engine executes the *IR the artifact is emitted from*
(`compile_program_to_semcode_and_ir`; the k-th `Assert` of a function is the
k-th site of that function, the same ordinal correspondence `compile_sites`
already checks against the bytecode). Values: `bool` → a literal; `i32`/`u32`
→ 32 literals; `quad` → 2 literals with the VM's own operator tables
(`sm_vm::quad_op_table`); tuples, records and ADT carriers are structural.
`Option`/`Result` parameters are split into one initial path per variant with
symbolic payloads. Gates are structurally hashed, so equal sub-circuits are one
literal.

**VM semantics carried into the encoding.** i32 `+ - *` wrap. u32 `+ - *`
overflow and every `/ %` by zero or `i32::MIN / -1` **trap**: the encoder adds
"no trap" to the path condition, because a trapping execution ends and can
never fail a later site (a trap is a run-time outcome, not a contract failure).
`JmpIf` forks only into satisfiable branches. Calls to user functions are
inlined (depth ≤ `max_depth`). Any other instruction (host calls, sequences,
maps, text, closures…) aborts the exploration: **unknown**, never proved.

**Judgements at a site** `s` reached with path condition π and condition c:
`F`'s own `requires` sites are assumptions (π := π ∧ c); for every other site
the oracle is asked SAT(π ∧ ¬c).

| outcome | verdict |
|---|---|
| some path SAT, model replays in the VM and fails at `s` | **refuted** (witness = the model's arguments) |
| some path SAT, replay disagrees | unknown (`encoder-disagreement`) |
| some path SAT, model needs an unmodelled value | unknown |
| every path UNSAT and exploration finished | **proved** |
| any limit or unsupported instruction | unknown (`limit-*` / `unsupported*`) |

Limits (part of the certificate): `paths=4096 steps=20000 depth=64
conflicts=100000 vars=4000000 queries=2000`; all deterministic, so the checker
re-derives exactly the prover's sequence of queries.

**Soundness of proved.** Every UNSAT answer is accompanied by a RUP proof
(each lemma follows from the formula plus earlier lemmas by unit propagation,
ending in the empty clause). The checker (`sat::check_rup`, written
independently of the CDCL solver) validates each proof against the CNF it
re-encodes itself. Hence a proved site rests on: (1) the encoder agreeing with
the VM — tested differentially on edge grids (`contract_symbolic::tests`) and
cross-checked by replaying every model; (2) the RUP checker. The CDCL solver is
not trusted.

**Non-linear arithmetic (SEP-W5S / RO-07-3).** Division is encoded
*relationally*: `/` and `%` on the same operands share one fresh pair `(q, r)`
whose definition `def` (added to π after the no-trap condition) is
`a = q·b + r` computed exactly in 64 bits (sign- or zero-extended, no wrap),
`|r| < |b|` and `r = 0 ∨ sign r = sign a` (unsigned: `r < b`). For a divisor that is
non-zero and not `MIN / -1`, exactly one pair satisfies `def`: the truncating
quotient and remainder of the VM. That is the uniqueness of truncated division,
and the encoder-vs-VM edge-grid tests check it differentially. Multiplication operands are
ordered canonically (commutativity), and the 64-bit product reuses the
program's own multiplier rows, so its low half is structurally the circuit of
`q * b`. Consequently `(a/b)*b + a%b == a` (S8 stage-A `law_safe_div`,
previously unknown after 67 s) is proved by unit propagation in 0.4 s,
RUP-checked, **with no budget raised**. Fixture `w5s_nonlinear.sm`: 5 laws
proved, 2 false laws refuted.

**Edge-grid refutation search.** When the solver budget stops a scope, a
deterministic grid of edge values is run in the VM for scalar parameters. The
grid is fixed order and at most 4096 points: i32 {0, ±1, ±2, ±3, ±7, ±16, ±2^16, MAX,
MIN, MAX−1, MIN+1}; u32 {0, 1, 2, 3, 7, 16, 2^16, 2^31, MAX, MAX−1}; bool. The
first point failing the site is reported `refuted`, method `edge-grid`. The
checker replays the witness, and an `edge-grid` line claiming anything but
`refuted` is rejected. The search never yields a proof.

**Remaining limit.** Identities whose two sides share no structure, such as
distributivity or `(a*b)/b == a` under a no-overflow guard, still depend on
the CDCL search within the fixed budget and may be unknown. Raising budgets
remains an OWNER decision.

## 3c. Rules (stage B': method `sym-abs`, SEP-W5S / RO-07-1)

Used only when exact `sym-sat` exploration of a function scope gives up
(`unsupported*` / `limit-*`); every claim `sym-sat` decides keeps its exact
proof. `sym-abs` re-explores the same scope over an **over-approximation** of
the VM state; a site is proved only if it holds on every abstract path, so it
holds on every concrete execution. Partial correctness: a site is an
obligation only when reached, so non-terminating executions need no
termination argument (a run that never reaches a site cannot fail it).

**Abstract values.** `Sequence(T)` → a symbolic 32-bit length `n` (and its
item type, or the shape of a known element). `Map(K,V)` → its value type.
`text` and values of unknown type → `Abs` (any well-typed value; read as a
bool/int/quad it is a fresh unconstrained literal/vector, its fields, payloads
and tag are arbitrary).

**Rules.**
* (seq-len/empty) `len(s)` = `n`; `is_empty(s)` ⇔ `n = 0`.
* (seq-get) `s[i]` adds `0 ≤ i < n` to π (the VM traps otherwise and a trap
  ends the path) and yields a fresh value of the item type, split into one path
  per variant for enum items.
* (seq-push/prepend) length `n + 1`. (seq-pop/contains, map-contains) fresh.
* (map-get) either the default operand or a fresh value of the value type.
* (builtin) a call of a non-IR builtin yields a fresh value of its declared
  return type (`sm_front::builtin_sig`; generic → `Abs`). Builtins read no
  state modelled here; a trap only ends the path.
* (loop) natural loops are found syntactically: a label targeted by a jump at or
  after it is a header; its region ends at the last such jump. At the first
  arrival on a path, every variable stored in the region is replaced by an
  arbitrary value of the same type (enum variables: one path per variant) and
  the region's registers are cleared: this **havoc invariant** holds at every
  iteration because it constrains nothing beyond the type. A later arrival at
  the same header is subsumed by the generalized state and the path ends.
* (recursion) a call of the scope's own function from a deeper frame yields an
  arbitrary value of its declared return type, *only if that function has no
  `requires`*: the deeper frame then has no assumption the root lacks, and
  its sites are the root's sites, explored for all arguments. Otherwise the
  call is inlined (depth limit → unknown). Regression fixture:
  `bad_requires_recursion`.

**Verdicts.** UNSAT on every abstract path, RUP-checked → **proved** (detail
"abstract paths … inductive loop rule"). A SAT failing query on an abstracted
path → **unknown** ("the over-approximation admits a failing state"): no
counterexample is claimed, because the abstract state may be infeasible.
Abstraction never yields `refuted`. Limits and unsupported instructions →
unknown, as in §3b; their reason names the IR position `[at f@ip]`.

**Checker.** A `sym-abs` line is re-explored by the checker in abstract mode
with the log-only oracle (§4); a proof relabelled `sym-sat` (or vice versa)
does not re-check. Elision (§7) treats `sym-abs` like `sym-sat`: builtin
results are arbitrary in the proof, so the site holds whatever they return.

**Limits (honest).** The havoc invariant forgets loop-carried facts (counters,
"seen" flags, element shapes learnt in the loop): such sites stay unknown
(A02 `make_dim_edge`, A06 `eval_formula`). A scope claims every site it
reaches, callees included, so recursion inside a helper is inlined, never cut:
A05 `forward_chain` (recursive `match_body`) stays unknown (`limit-queries`).
An earlier draft cut any recursive call and reported it proved; that was unsound
for callee sites and was removed before commit. A bounded shape-refinement
(re-generalizing from shapes learnt in the body, ≤3 rounds) was tried and
removed: A02 exploration exceeded 14 minutes. Closures are arbitrary values (§3d). An abstract
value's tag is constrained to its declared variants (`AdtTag.adt_name`), so A07
`eval_dsl` is proved. Fields of unmodelled types are arbitrary values. Soundness fixtures:
`tests/fixtures/w5r_scp2/w5s_abs_adversarial.sm` (every `bad_*` scope can fail
and is never proved; `ok_element` is proved).

## 3c'. Helper summaries and counterexample synthesis (SEP-W5T / RO-07-1)

**Method `sym-sum`.** When `sym-abs` itself stops on a query, path, step
or depth limit (typically by inlining a recursive helper), the scope is
re-explored once with every *pure* helper summarized: a call returns an
arbitrary value of the helper's declared return type, forking over its
variants. A helper is pure when no code reachable from it reads or changes
hidden state (the RO-07-5 `hidden_state_reason`: PRNG, clock, host state,
events, IO, closures) and it has no `requires` (so no caller obligation is
dropped). This is sound by type safety: every execution of the helper either
returns such a value or ends the path, and the helper's own sites belong to
its own scope. A summary forgets the helper's `ensures`, so it proves only
claims that hold for every value of the return type (an exhaustive `match`
on the result, say), never a law about the value. The checker re-explores a
`sym-sum` claim with summaries on; relabelling it `sym-abs` makes the
re-exploration abort, and the certificate is rejected.

**Counterexample synthesis.** An abstract failing model is not a
counterexample. From it the engine synthesizes one candidate per site:
scalars and sequence lengths from the model (at most 64 elements), elements,
text and untracked values filled with the type's simplest value (zero,
false, `N`, `""`, `[]`, `None`, the first constructible variant); a map
or closure gives no candidate. The candidate is replayed in the VM: only if
the run fails at that very site is the claim `refuted` (detail `abstract
model concretized by bounded synthesis ... replayed in the VM`); otherwise
it stays `unknown` and says the candidate does not fail. The checker replays
refuted witnesses as it does for every method, so a forged witness is
rejected. Witnesses render text as `"..."` and sequences as `[a, b]`.

**Original witnesses** (SEP-W5T): A02 `make_dim_edge` refuted by `("", 0,
0)` (an empty binding list makes `make_hyperedge` fail); A06
`eval_formula` refuted by `Not([])` and `And([])`; A05 `forward_chain`
proved by `sym-sum`. Adversarial fixture `w5t_ro07_1.sm`: a false law
through a summary is refuted, a PRNG helper is never summarized, a spurious
abstract failure stays unknown.

**Methods `sym-inv`, `sym-sum-inv` (SEP-W5T RO-07-1b) and `sym-inv-aff`, `sym-sum-inv-aff` (SEP-W5 S12).** When `sym-abs` or
`sym-sum` ends with an abstract failure, the scope is re-explored with
checked candidate loop invariants. At a loop header the candidates are every
order `a <= b` between a 32-bit integer variable or sequence length the loop
writes and another term of the same family, 0, or the term's constant entry
value (at most 96 per header, in term order). Every arrival at the header
(entry and back edges) checks each candidate with its own oracle query under
the path condition and the VM fact that sequence lengths are non-negative;
a satisfiable query, or a solver that exceeds 20 000 conflicts (recorded as
`sat`), drops the candidate. The generalized state assumes the remaining
candidates. If a candidate the exploration already assumed fails, the whole
exploration restarts without it (Houdini); each restart has fewer
candidates, so this ends, and the final exploration assumes only facts
checked at every arrival — an inductive invariant. The re-exploration is
kept only if it decides more sites and changes no decided verdict. If
`sym-inv` / `sym-sum-inv` still leaves `unknown` sites, a second fallback
pass (`sym-inv-aff` / `sym-sum-inv-aff`) appends up to 64 bit-exact modular
32-bit affine equality candidates `lhs == coeff * rhs + offset (mod 2^32)`
between loop-written 32-bit terms with constant entry values (using loop
constants with `2 <= |c| <= 16` and small multipliers `{-2, -1, 1, 2, 3, 4}`), verified by the
exact same Houdini check-and-restart discipline. The
checker re-explores with the same flags and replays every query: RUP proofs
for kept candidates and assertions, `sat` records for drops (dropping is
always sound). Relabelling a `sym-inv` or `sym-inv-aff` claim as `sym-abs`
(or `sym-inv-aff` as `sym-inv`) does not re-check.
Old certificates are unaffected: `sym-abs`/`sym-sum`/`sym-inv` explorations are
unchanged. Honest limit: nonlinear loop invariants (e.g. `s == i * i`) and
relations whose bit-blasted chains exceed the solver budget stay `unknown`.

**Method `sym-ind` (SEP-W5 S12 — well-founded recursive induction).** When a
pure directly self-recursive function `f` has a valid `ens_slice`, an eligible
measure parameter (`i32`, `u32`, or `Sequence` length, selected
deterministically from `f`'s IR), and earlier symbolic passes hit a
resource/depth limit or leave `unknown` sites, `sym-ind` explores `f` while checking at every recursive self-call
`f(args')` that the measure strictly decreases (`0 <= m(args') < m(args)` for
signed `i32` / `Sequence` length, `m(args') < m(args)` for `u32`) via a
RUP-checked UNSAT query. Only when strict decrease is proved may the recursive
call assume `f`'s `ens_slice` (`requires -> ensures`). Simultaneous induction
is enforced in both prover and checker: `sym-ind` may mark an own non-`requires`
site `proved` only if *every* `ensures` site of `f` has no failing path and
exploration does not abort; `sym-ind` never proves foreign sites.

**IEEE-754 `sqrt` monotonicity (SEP-W5 S12).** For two or more genuine
unshadowed `sqrt` calls on a symbolic path (never when a user function shadows
`sqrt`), the exact bit-blasted `fp::sqrt` encoding is augmented with the
globally valid IEEE-754 monotonicity implication
`(0.0 <= x && x <= y) ==> (sqrt(x) <= sqrt(y))` (never the converse and never
strict `<`). Single-`sqrt` functions emit identical CNF and `.proof.rup`
streams to S11.

**Bounded counterexample search (RO-07-1c & S12).** For an abstract failure the
candidate synthesized from the model (or, if there is none, the default
arguments) is followed by at most 96 deterministic variants combining:
function-local integer literal ±1 neighbours (`c - 1, c, c + 1`), small/boundary
and short collection samples per parameter, lock-step combinations, and bounded
2-parameter mixed pairs. A variant
refutes the site only if the VM fails at that very site; the witness is
rendered in the certificate (maps as `{key: value}`) and replayed by the
checker.

**Closure witnesses (SEP-W5 S11 / RO-07-1).** A closure parameter's
candidates are the program's own lambdas of exactly its type, each with
default captured values and then each captured value in turn taking its
samples (captured environment witnesses). A lambda's type is taken only from
a type-checked call: its value (the register of its `MakeClosure`, or a local
it was stored in) is argument *k* of a call to a program function whose
parameter *k* has that closure type; a lambda seen with two types, or with a
capture whose runtime family is not a scalar (bool, i32, u32, fx, f64, quad,
text, unit), is not used. Such a witness is the same lambda code under another
binding of its captures, i.e. a value the language can construct; it renders
as `closure NAME(captures)` and the checker parses it only as a lambda of
exactly the parameter's type with captures of their types, then replays it in
the VM. These witnesses use only code present in A. In fixture
`w5t_s11_closure.sm`, `apply` is refuted by
`(closure __closure_4smain_0(7), 0)`, `at_zero` by a captured value
(`closure __closure_4smain_0(64)`). S11 found no `i32 -> bool` lambda for
`pred`. S12 refutes it in a typed context at x = 3.

**Constructive contexts (`construct-v1`, S12).** This method is a separate
function-scope refutation rule. A+ appends private source-level factories to
the bundled source, using deterministic fresh names and the parsed types,
then compiles at the recorded opt level. It must match A's header and ADT
table and preserve the full code block of every original function by name,
including signatures, ownership, operands and local tables. EVR0 is excluded.
Both artifacts must verify with P's quotas. Every invoked entry must resolve
through its verified token. The certified program, program judgements and
elision target remain A. This method makes no claim that `main` can produce
the new closure, that A alone contains its code, or that all extensions have
identical state. It cannot prove, authorize elision or supply helper lemmas.

The closed grammar includes a captured constant and, at equal types, identity.
For i32 it also includes addition, subtraction and multiplication by a capture,
two-capture scale plus bias, equality and less-than predicates. It includes
boolean negation and two-i32 tuple addition. The compiler checks each lambda
at its exact declared closure type. Captures are immutable. No external name,
code fragment or value from a certificate enters generated source. Scalar and
aggregate inputs use the canonical typed value parser on defaults and bounded
samples, with extra i32 values 3 and 6, signed zeros and small finite f64, fx
and quad cases. The two-capture box uses 1, −1, 2 and 7 on each axis.
Construction rejects nested closure inputs and products whose type expansion
exceeds 64 nodes. A missing value or inadmissible extension leaves the ordinary
judgement unchanged.

Search covers up to eight parameters. It grows the Cartesian box one value
per axis per round, stopping at the smaller of 1024 points and the recorded
point limit. All VM invocations use fresh P with host unavailable. Reserve a
full per-invocation Step allowance before starting and debit actual Steps
including failed attempts from the scope's search budget. Factory invocations
return genuine VM closures, including the compiler's capture ordering. The
target receives those values directly, with no wrapper frame or extra Step
allowance. Only a VM assertion trap at the named, attributed, non-requires site
in F counts. Earlier precondition failures, quota, effects that cannot run and
other traps give no such evidence. Exhausting search never proves a property.

Witness syntax is `construct-v1|hash(A+)|indices|factory-steps|target-steps|args`.
Indices are decimal, comma separated, one per argument. The checker rebuilds
the finite domains, checks bounds and exact embedding, constructs only the
selected inputs and independently runs the target. It compares every byte of
the canonical witness, including the total factory cost, target cost and VM
values. It rejects duplicate contextual claims at a site. It never trusts the
prover's search coverage or calls the search algorithm.

**Helper contract reuse (`sym-ens`, SEP-W5 S11 / RO-07-1).** After every
scope has its own verdicts, a scope with an `unknown` symbolic verdict that
directly calls a *reusable* helper is re-explored (length/havoc abstraction,
type summaries for other pure helpers) with each such call replaced by the
helper's contract: the call binds the arguments, evaluates the helper's
`requires` and assumes it (an argument that violates it makes the VM trap in
the helper, so no later site of the caller is reached with it), gives the
result an arbitrary value of the return type and assumes the `ensures` of the
helper's first return. A helper is reusable only if (1) every `ensures` site
of it is `proved` in its own scope by `sym-sat`, `sym-abs`, `sym-sum`,
`sym-inv`, `sym-sum-inv`, `sym-inv-aff`, `sym-sum-inv-aff`, `sym-ind`, or
`eval-enum` with no point stopped by quota (never
by `sym-ens`: no reuse rests on another, so there are no cycles); (2) it reads
no hidden state (effects, PRNG, clock, closures: §RO-07-5), so its result
depends on its arguments only and values are immutable (no aliasing); (3) it
never reassigns a parameter (an `ensures` reads the final value of a
parameter, not the argument; frame rule); and (4) its `requires` prefix and
`ensures` check store nothing, read only parameters and `result`, assert only
their own clauses and do not jump out. Any other call is inlined or
summarized by type as before. Only `unknown` verdicts can change; each new
claim carries method `sym-ens`, its oracle log is the side-file section
`scope fn F ens`, and the checker recomputes the reusable set from the
certificate's own claims (each of which must re-check; an `eval-enum` claim
counts only if its enumeration stops no point by quota) before re-exploring.
Default limits are unchanged. Not covered: contracts reached only through an
inlined helper (direct calls only) and helpers without `ensures`. Fixture
`w5t_s11_ens.sm`: `total` (four calls of a 13-path helper, 28561 paths) and
`pre_trap` (a `requires` helper proved by enumeration) are proved; a caller
that needs more than the contract, a false contract and a reassigned parameter
are refuted or stay unknown.

## 3d. Numeric families and closures (SEP-W5S / RO-07-4)

The engine follows the VM semantics exactly. No numeric semantics change, and
nothing approximate is promoted to a proof.

* **i8/i16/i64/u8/u16/u64** (`$int_*` calls, rev32): values are bit-vectors
  of their own width. `+ - *` are computed exactly in a wider vector, and the
  result must fit the family, else the VM traps (`ArithmeticOverflow`).
  `/ %` use the relational encoding of §3b at the family's width; by zero
  they trap, `MIN / -1` traps, and `MIN % -1 = 0`. `& | ^ ~` are bitwise. A
  shift needs `0 <= amount < width` (else trap) and uses a barrel shifter;
  `>>` is arithmetic for signed families. `as` and `as?` do a checked
  conversion (66-bit exact source; `as?` forks `Some`/`None`).
  `$int_const` needs constant operands.
* **fx** (raw i32 thousandths): `+ -` exact, `*` then `/1000`, `*1000` then
  `/b`, both truncating toward zero in 64 bits; the result must fit i32;
  `/0` traps. A constant operand that makes the scaling exact (`a * k` with
  `k` a multiple of `1.0`, `a / k` with `k` dividing `1.0`) is encoded as
  the exact integer product `a * (k/1000)` or `a * (1000/k)`: the same value
  with no divider circuit (SEP-W5T), which decides `a * 2.0 == a + a`.
* **f64** (SEP-W5T / RO-07-4): bit-precise IEEE 754 binary64 in every mode
  (`crates/smc-cli/src/fp.rs`). `+ - * /` round to nearest, ties to even,
  with subnormals, infinities and signed zero exact and no traps (the VM
  never traps on floats); `==` and `$real_lt`/`$real_le` are IEEE
  (false on NaN; `-0 == +0`); `abs` clears the sign bit. A NaN result is
  the canonical quiet NaN: the VM exposes no NaN payload or NaN sign (no bit
  casts; `to_text` prints every NaN as `NaN`), so no payload is frozen.
  The language has no runtime int/f64 casts (an f64 literal in fx position is
  converted at compile time), so there is no cast to encode. Unary minus
  lowers to `0.0 - x`, so `-(0.0)` is `+0.0`, and the encoding follows it.
  `sqrt` is bit-precisely encoded by IEEE 754 `fp::sqrt` (with the sound
  monotonicity implication of §3c' across `>= 2` unshadowed calls).
  `sin cos tan pow` are the host's libm results:
  outside `sym-abs` they are an explicit `unsupported` limit, and under
  `sym-abs` an arbitrary f64 (so a claim about them is never proved by
  guesswork).
* **Counterexample causes** (RO-07-4b): a solver counterexample names what
  made it fail, from literals that hold in its model: `i32 wrap-around`,
  `fx rounding (truncation toward zero)`, `f64 rounding`, `f64 NaN`,
  `f64 infinity`, `f64 NaN operand (unordered comparison)`, or `exact
  arithmetic`. A solver budget exhaustion is never a counterexample: it is
  `unknown` with `limit-solver: conflict budget exhausted`.
* **Closures** (parameters or values): under `sym-abs` a closure call returns
  an arbitrary value, and a trap only ends the path. Sites inside the closure
  body belong to its own function's scope.

**Differential evidence.** `fp::tests::binary64_encoding_agrees_with_native_f64`
checks `+ - * / == < <= abs` bit-for-bit against Rust `f64` (the VM's
arithmetic) on an edge grid (±0, subnormals, MIN_POSITIVE, MAX, 2^53 ± 1,
±inf, NaN) and 600 deterministic random bit patterns, and checks the inexact
flag with error-free transformations (TwoSum, fma residuals).
`contract_symbolic::tests::wide_and_fx_encodings_agree_with_the_vm`
runs every operation of every family (and every cast pair, and fx) on an edge
grid, comparing each with a real VM execution. Where the VM returns a value,
the encoding is satisfiable and determines exactly that value (checked
unique); where the VM traps, it is unsatisfiable.

**Witnesses** render as `5i64`, `200u8`, `1500fx`, `-0.0`, `5e-324`,
`NaN`, `inf` (shortest round-trip text) and parse back exactly. Fixtures
`w5s_wide.sm`, `w5t_ieee.sm`.

**Limits.** Distributivity of 32-bit multiplication (`a * (b + c) == a * b
+ a * c`) is `unknown` on the fixed solver budget: multiplier equivalence
needs word-level ring normalization, which is not implemented (engineering,
not theory). `<<` discarding high bits is not reported as a wrap cause.
Host libm transcendentals (`sin`, `cos`, `tan`, `pow`) remain unencoded outside
`sym-abs`. The edge-grid refutation
search (§3b) covers i32/u32/bool only.

## 4. Certificates and the independent checker

Stage B adds two lines after `limits`: `sym paths=… queries=…` (must equal the
checker's own limits) and `proofs sha256:<h>`, the hash of the side file
`<cert>.rup` that holds, per proved `sym-sat` scope, the oracle log
(`sat` / `unsat <n>` + n lemma lines). The checker rejects a missing or
mismatching side file; it re-explores the scope with an oracle that answers
**only** from the log and accepts an UNSAT only if its proof checks; a
`refuted` sym-sat claim is re-checked by replaying its witness in the VM.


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
   its own code, sharing the compiler, typed domain and construction grammar,
   artifact checks, verified VM and symbolic semantics with the prover.
   For `construct-v1`, the separate contextual rule above applies.
   * duplicate `(scope, site)` claims are rejected;
   * program claims re-run `main`;
   * function claims re-enumerate the whole box, with no work budget;
   * symbolic and `eval-enum` `proved` claims require attributed sites (`origin` present)
     and never credit a function's own assumed `requires` sites;
   * symbolic `proved` claims never credit unvisited foreign sites, never credit sites
     inside helpers directly or transitively reachable through a `sym-sum` or `sym-ens`
     summary, and reject duplicate scope sections, trailing `.proof.rup` records, or
     unbounded proof lemma counts;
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

## 5. Run-time checks (default paths unchanged; see §7 for opt-in elision)

They are unchanged in stage A. Elision is specified in §7 once delivered.

## 7. Proof-authorized elision (stage C) — contract `semantic.assert-elision/1`

**Contract.** An `ASSERT` site may be elided only for a run in the context its
proof was made in: the certified artifact (re-compiled by the checker and
hash-matched), the certified Step quota of the verified-local profile, no host
(`UnavailableVmHost`), `print` discarded. An elided `ASSERT` is still charged
its Step before dispatch; it skips only reading and checking its condition
register. Hence result, every trap and every resource counter (Steps, calls,
frames) are identical to the unelided run whenever the proof is sound.

**Authorization** (`CheckReport::authorized`, only after the whole
certificate re-checks):
- program-scope `proved` sites, for the run of `main` (the certified run);
- `sym-sat` `proved` sites of fn scope F that lie in F's own body and are not
  F's `requires` (F's `requires` stays checked, so the proof's assumption is
  enforced at run time; sym-sat admits no host or builtin call, so the site's
  value depends only on F's arguments). The same holds for `sym-abs` sites
  (§3c): every builtin result is arbitrary in the proof.
- `eval-enum` `proved` sites of fn scope F in F's own body (not `requires`) authorize
  only if `hidden_state_reason` finds nothing in the code reachable from F (SEP-W5S /
  RO-07-5): no PRNG (`RngSeed`/`RngNextI32`), clock, gate/state/event/pulse
  instruction, closure, or builtin outside the pure allowlist `PURE_BUILTINS`
  (IO, time and random builtins are excluded). The enumeration then covers every
  admissible argument and the site's value depends on nothing else; otherwise
  the proof stays a proof but authorizes nothing. Fixture:
  `w5s_enum_elision.sm` (at 20 Steps, 1 of 3 sites authorized; without the PRNG
  read, 2 of 3).
Refuted and unknown sites are never elided.

**Interface.** `smc contracts-run <input> <cert> [--check-equivalence]`; VM API
`run_verified_function_semcode_eliding_asserts` + `AssertElision` +
`ASSERT_ELISION_CONTRACT`. The VM API trusts its caller; the CLI is the
authorizing path. Tests show a forced, unauthorized elision of a failing site
changes the outcome (why authorization is required) and an authorized one
preserves result and Steps exactly.

**Scope note.** Default `run`/`run-smc` are unchanged (run-time checks stay);
elision is opt-in per certificate.

## 6. Original witnesses

Stage B: P06a `bounded_add`'s ensures is **refuted** by sym-sat at
`(1073741824, 2147483647)` (i32 wrap; replayed). A01 `unwrap_alg` (fn scope):
`assert` refuted at `(None)`, the later site proved unreachable.

### Stage A

| witness | result |
|---|---|
| A01_main (original: records, Sequence tables, closures, Option/match, quad builtins, text) | Default profile: all 17 sites `unknown (limit-quota)`, because the program needs 124 446 Steps (GAP-04). With `--max-steps 200000`, all 17 are proved: the 7 law asserts hold, and the 10 negative-path `assert(false)` and match traps are unreachable. The certificate re-checks. |
| A01_neg_false_law | the original `assert(r.and_comm)` is refuted at its own site |
| A01_counterexample_closure_compose | proved |
| P06a / P06b / P06c | P06a: the call site `requires` and `ensures` are proved. P06b: `requires` is refuted. P06c: proved. P06a's universal `ensures` is `unknown (limit-domain)` in stage A. |
