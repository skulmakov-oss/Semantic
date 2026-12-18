# SEP-W3 control surface: and/or short-circuit, while let, method calls (candidate)

- **Short-circuit is explicit and opt-in.** `a and b` ≡ `if a { b } else { false }` and `a or b` ≡ `if a { true } else { b }`.
  Both operands must be bool, and `b` is evaluated only when needed. `&&` and `||` are unchanged: they keep
  eager evaluation, and on quad they keep the knowledge-lattice meet/join. No accepted program is reinterpreted:
  `and`/`or` are contextual words recognized only in infix position, where an identifier was never valid, so
  they remain usable as names. No SemCode change: they lower through the existing `if` path. Precedence: `and`
  binds like `&&`, `or` like `||`.
- **`while let P = e { body }`** desugars to `loop { match e { P => { body } _ => { break; } } }`. `e` is
  re-evaluated every iteration, and `break`/`continue` refer to the loop.
- **Method calls.** `x.m(a, ..)` is `m(x, a, ..)` (existing UFCS). Together with W2 static trait dispatch, that
  makes `shape.area()` call the receiver's impl method.
