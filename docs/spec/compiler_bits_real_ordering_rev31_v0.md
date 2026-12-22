# semantic.compiler.bits/0.1 and real ordering (rev31, candidate)

SEP-W2, OWNER language expansion GO 2026-12-13.

## Surface and precedence

`~x`, `a & b`, `a | b`, `a ^ b`, `a << n`, `a >> n` on two operands of the same plain
family `i32` or `u32` (no implicit literal widening: `x & 255u32`). Precedence follows
Rust, tight to loose: unary, `* / %`, `+ -`, `<< >>`, ranges, `&`, `^`, `|`,
comparisons, `==`/`!=`, `&&`, `||`. So `a & 1 == 0` is `(a & 1) == 0`.

`<`, `<=`, `>`, `>=` additionally admit two plain `f64` (IEEE: any NaN operand makes
all four false) or two `fx` operands (exact fixed-point order). Text ordering stays
rejected.

## Semantics

- `&`/`|`/`^`/`~`: two's-complement bitwise; total.
- Shifts: amount must satisfy `0 <= n < 32`, otherwise the deterministic trap
  `ArithmeticOverflow` (no silent masking as in release Rust). `i32 >>` is arithmetic,
  `u32 >>` logical. `<<` discards high bits (no overflow trap), as in Rust.

## Encoding

Native calls `$bit_not` (1), `$bit_and`, `$bit_or`, `$bit_xor`, `$bit_shl`, `$bit_shr`,
`$real_lt`, `$real_le` (2), table `rev31_builtin`. `>`/`>=` swap operands onto
`$real_lt`/`$real_le`. Header `SEMCOD30` (rev 31) = rev30 | `CAP_INTEGER_BITS` (bit 34)
| `CAP_REAL_ORDERING` (bit 35). The call encoding costs one CALL; dedicated opcodes
are a later optimization that would need their own revision.

## Lexer change

Single `&`, `^`, `~`, `<<`, `>>` are tokens; E0002 is retired. `|` was already a token
(or-patterns) and is the bit-or operator in expression position.
