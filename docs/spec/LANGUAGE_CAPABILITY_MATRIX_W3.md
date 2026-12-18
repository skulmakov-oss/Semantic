# Semantic vs Rust: capability matrix after SEP-W3 (candidate)

Supersedes the "remaining" list of LANGUAGE_CAPABILITY_MATRIX_W2.md. Branch evo-w3/lang-expansion from S4 dd613e2c.

## Closed or advanced in W3

| Area | Feature | Before | After | Commit | Format |
|---|---|---|---|---|---|
| Generics | type-variable and `Sequence(T)`/`Map(K, V)` locals in generic bodies | MISSING | SUPPORTED | 2a6fd26 | none |
| Generics | closure result inferred to a type parameter (`seq_map<A, B>`) | MISSING | SUPPORTED | 2a6fd26 | none |
| Generics | `T: Eq` bound; `==`/`!=` on bounded T; `Map(K, _)` with type-parameter K | MISSING | SUPPORTED | 2a6fd26 | none |
| Generics | soundness: each concrete instance re-typechecked (`in generic instance 'f<..>'`) | substitution only checked at the signature | SUPPORTED | 2a6fd26 | none |
| Stdlib | `seq_map`, `seq_filter`, `seq_fold`, `seq_contains<T: Eq>`, generic `key_intern<K>` | PARTIAL | SUPPORTED | 19fce2e | none |
| Control | explicit short-circuit `and`/`or` (opt-in; `&&`/`||` unchanged) | MISSING | SUPPORTED | 1850b6b | none |
| Patterns | `while let P = e { .. }` | MISSING | SUPPORTED | 1850b6b | none |
| Methods | `x.m(..)` UFCS method calls, chained | PARTIAL (undocumented) | SUPPORTED, tested | 1850b6b | none |
| Performance | literal range loops use a single-bound test (-29% loop overhead) | — | DONE | ca4551a | none (new artifacts only) |
| Native ISA | x86-64 memory operands, ALU immediates, rel32 branches; 563-case LLVM oracle | slice | R2 encoding | 5c10e6d | separate |

## Still open, with an assessed plan

1. **Generic records/enums (P03c).** `Type::Record(SymbolId)`/`Type::Adt(SymbolId)` carry no type arguments (about 110 match
   sites). Chosen design: instance-symbol interning. `Pair<i32, text>` resolves to a synthesized nominal `Pair<i32,text>` symbol
   whose record/ADT table entry is the substituted declaration, created on demand in a growable table before typecheck. This
   keeps `Type` unchanged (every match site stays valid) and gives monomorphized layouts for free. Prerequisites:
   - type-application syntax `Name<T, ..>` in type position (the parser has none today);
   - a pre-typecheck pass that collects applications from signatures, annotations and constructor expected types;
   - a cap on instances, like MAX_INSTANCES.

   Estimate: a dedicated wave, not started in W3.
2. **Integer widths i8..u64 and checked/explicit conversions.** These need new `Value` families, opcodes and verifier domains
   (a SemCode revision with a capability bit), plus `as` (explicit, wrapping is spelled `wrapping_as`) and checked
   `try_into` returning Option. Not started.
3. **Patterns.** Nested and tuple patterns, `if let` without else (statement form), range arms.
4. **Errors.** `unwrap_or` is expressible today as a generic stdlib function. `unwrap`/`expect`/`panic` need a Never type and a
   trap code (VM/format decision).
5. **Recursive enums, `for k in map`, `xs[i] = v`, inherent impls, `continue` inside `for`.** `continue` in for-range/for-each is
   currently rejected; it was found while writing the W3 range tests.
