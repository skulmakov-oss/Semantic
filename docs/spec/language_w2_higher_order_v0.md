# SEP-W2 higher-order collection functions (candidate)

Higher-order collection functions are ordinary generic Semantic functions:

```
fn seq_fold<A, B>(xs: Sequence(A), init: B, f: Closure(B, A -> B)) -> B
fn seq_count<A>(xs: Sequence(A), keep: Closure(A -> bool)) -> i32
```

Since W2, generic call inference types closure-literal arguments last. They get the parameter type
after the other arguments have bound the type variables, so `seq_fold(xs, 0, ((a, b) => a + b))`
works inline. Monomorphization lowers each instance with concrete closure types, so SemCode is
unchanged.

Open (P1, next wave): `seq_map`/`seq_filter` need a local of type `Sequence(B)` in a generic body.
Type-variable locals are not admitted yet (audit gen_6), and neither is a type variable bound only
by a closure's result. Both are typing work in `typecheck.rs`, not VM work.
