# SEP-W3 generic bodies: type-variable locals, Eq bound, sound instance checking (candidate)

- **Local annotations** in a generic function may name its own type parameters: `let out: Sequence(B) = []`,
  `let m: Map(K, i32) = map_empty()`. A type variable that is not the function's own parameter is still an
  unknown type. Lowering substitutes the instance's arguments into every local annotation, so SemCode only
  ever sees concrete types (no format change).
- **Closure-result inference.** In a generic call, a closure-literal argument whose result type variable no
  other argument bound gets that variable from its body type: `seq_map(xs, (x => to_text(x)))` binds
  `B = text`. The closure's parameter type must already be bound.
- **`T: Eq`** is a built-in marker bound. Inside the body, `==`/`!=` are admitted on `T`. At each call site the
  concrete argument must support stable or structural equality, otherwise: "type ... does not implement trait
  'Eq'". Without the bound, `==` on `T` is still rejected.
- **Sound substitution.** The template body is checked once with opaque parameters. That admits operations
  whose validity depends on the argument: Map keys, equality, storage, trait calls. So every instance reachable
  from concrete code is re-checked with concrete types, during type checking (`smc check` included). Generic
  calls recorded inside an instance extend the worklist. A failing instance is a compile error,
  "in generic instance 'f<...>': ...". Recursive expansion is left to lowering's existing diagnostic.
  Instance expansion stops at the specialization limit (64), which lowering enforces itself.
- Library pattern: `seq_map`, `seq_filter` and `key_intern<K>(Map(K, i32), K)` are ordinary Semantic
  functions (tests/w3_language_expansion.rs).
