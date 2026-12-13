# Generic nominal types (SEP-W4)

## Surface

```
record Pair<A, B> { first: A, second: B }
enum Opt<T> { Some(T), None }

fn swap<A, B>(p: Pair<A, B>) -> Pair<B, A> {
    return Pair { first: p.second, second: p.first };
}

let p: Pair<i32, text> = Pair { first: 1, second: "x" };
let o: Opt<Pair<i32, text>> = Opt::Some(p);     // nested; `>>` closes both
let w = Pair { first: true, second: 2 };        // inferred Pair<bool, i32>
```

- `Name<T1, .., Tn>` is an applied type in any type position (signatures, annotations, fields,
  payloads, collection items, closure types).
- Literals and constructors keep the template name (`Pair { .. }`, `Opt::Some(..)`). The instance
  is the expected type's instance when the context gives one; otherwise it is inferred from
  the member values. A member that constrains no parameter (`Opt::None`) needs a typed context.
- Patterns also name the template (`Opt::Some(v)`, `let Pair { first, second } = p`).

## Semantics

- **Identity.** Each concrete application is its own nominal type, with the deterministic name
  `Pair<i32,text>`. `Pair<i32, text>` and `Pair<i32, i32>` never unify.
- **Layout.** Each instance is materialized as an ordinary record or enum declaration: the
  template with its parameters substituted (monomorphized). Equality, Map keys, `T: Eq` and
  storage checks apply to the instance exactly as to a hand-written declaration.
- **Generic functions.** A template body refers to symbolic instances (`Pair<?A>`). A
  function instance maps them to concrete instances, and an instance first revealed by inference
  is materialized and the program re-checked (at most 64 rounds).
- **Limits.**
  - A program may materialize at most 256 nominal instances (concrete and symbolic). A type
    whose fields grow its own arguments (`G<T> { g: Option(G<Wrap<T>>) }`) has no finite layout
    and is rejected.
  - A recursive generic layout (`L<T> { next: L<T> }`) is rejected like any recursive record.
- **Diagnostics.**
  - A bare template used as a type: `generic type 'Pair' requires type arguments`.
  - Wrong arity: `expects 2 type argument(s), got 1`.
  - Arguments on a non-generic type: `is not generic`.
  - An unknown base: `unknown generic type 'Foo'`.
  - An argument that cannot be inferred: `cannot infer type argument 'T'`.
- **Modules.** Whole-module `Import "m.sm"` composes generic declarations like any other.
  Selected imports (`Import "m.sm" { .. }`) remain function-only, a pre-existing restriction.

## Format

The SemCode format is unchanged. An instance is an ordinary record name in `MakeRecord`, or an
ADT descriptor in `ADT0`, named `Opt<i32>`. Templates and symbolic instances emit nothing.

## Not in this wave

- Explicit type arguments on literals (`Pair::<i32, text> { .. }`).
- Generic `impl` blocks.
- Trait bounds on record/enum type parameters.
