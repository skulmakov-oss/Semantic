# SEP-W2 text interpolation and to_text(f64) (candidate)

- `f"lit{expr}lit"` (the `f` must touch the quote) is lexed into `("lit" + to_text(expr) + "lit")`.
  `{{` and `}}` are literal braces. Unmatched `}`, an unterminated `{` and an empty `{}` are E0004.
  The interpolated expression can be anything `to_text` admits. It cannot contain a `"` (the string
  ends at the first quote, same as plain literals).
- Plain `"..{x}.."` is unchanged and stays literal, so no accepted program changes meaning. Before W2,
  `f"..."` was a parse error.
- `to_text(f64)` gives the shortest round-trip decimal (Rust `Display`: `1.5`, `0.30000000000000004`,
  `NaN`, `inf`), which is deterministic. It reuses the existing `to_text` builtin with no capability
  change. A pre-W2 VM traps (TypeMismatchRuntime) on an f64 argument and never mis-formats it.
- Not yet: format specs (`{x:.2}`), `to_text` for fx, sequences or records, Display traits.
