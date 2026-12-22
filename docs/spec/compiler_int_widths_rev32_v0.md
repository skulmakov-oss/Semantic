# semantic.compiler.int_widths/0.1 — i8/i16/i64/u8/u16/u64 (SEMCOD31 / rev32)

SEP-W4 (OWNER continuation GO 2026-12-13, Priority 2). Status: implemented on
`evo-w4/lang-expansion`; qualification evidence lives in the S6 evidence root.

## Surface

- Types `i8 i16 i64 u8 u16 u64` join the existing `i32`/`u32` (unchanged).
- Literal suffixes `7i8 7i16 7i64 7u8 7u16 7u64` (decimal or `0x` hex,
  `_` separators). The magnitude is range-checked by the checker, so
  `-128i8` is admitted and `200i8` is rejected.
- Unsuffixed literals stay `i32` by default. They take a wider family only from
  context: an expected type (`let x: u64 = 18446744073709551615;`, arguments,
  returns, fields, sequence items) or the other operand of a binary operator
  (`x + 1`, `1 < x`). An unsuffixed literal outside i32 with no integer
  context is rejected ("does not fit i32").
- No implicit conversions between families; mixed operands are rejected.
- `e as T` — explicit conversion between integer families (including i32/u32);
  traps `ArithmeticOverflow` when the value does not fit `T` (no wrapping,
  no truncation). `e as? T` returns `Option(T)` (`None` when out of range).
  `as` binds tighter than `*` and looser than unary operators. Real-number
  casts are rejected (non-integer target at parse, non-integer source at check).

## Semantics (per family)

- `+ - * / %`: exact; any result outside the family range traps
  `ArithmeticOverflow`; division/remainder by zero traps `DivisionByZero`;
  `/` truncates toward zero, `%` has the dividend's sign; `MIN / -1` traps.
- Unary `-` on signed families only (`-MIN` traps); `~` on every family.
- `& | ^` on the two's-complement bit pattern of the width; `<< >>` need a
  same-family amount with `0 <= amount < width`, else trap (no masking);
  `>>` is arithmetic for signed and logical for unsigned families; `<<`
  discards bits shifted out of the width.
- `< <= > >=` numeric order; `== !=` value equality (records, ADTs, tuples,
  sequences and generic instances compose structurally).
- `to_text` renders the exact decimal value.

## Portable encoding

No new opcodes. Header `SEMCOD31` (rev 32) = rev31 capabilities |
`CAP_INTEGER_WIDTHS` (bit 36), selected only when a program uses a `$int_*`
call or an integer-width parameter; every other program keeps its previous
header byte-for-byte. Native calls (`rev32_builtin`):

| call | arity | meaning |
|---|---|---|
| `$int_const(code, hi, lo)` | 3 | value from a u32 width code and the two u32 halves of its 64-bit two's-complement pattern; out-of-range traps |
| `$int_add/sub/mul/div/mod` | 2 | checked arithmetic |
| `$int_lt/le` | 2 | ordering (`>`/`>=` swap operands) |
| `$int_and/or/xor/shl/shr` | 2 | bit operations |
| `$int_neg/not` | 1 | negation / complement |
| `$int_cast(v, code)` | 2 | checked conversion (source i32/u32/wide) |
| `$int_try_cast(v, code)` | 2 | `Option` conversion |

Width codes: 1 i8, 2 i16, 3 i32, 4 i64, 5 u8, 6 u16, 7 u32, 8 u64 (3/7 produce
the existing I32/U32 values). The verifier checks arity and the capability bit.
Callable signatures use the new family byte `Int = 16`; the VM's
`Value::Int(WideInt { code, bits })` holds canonical bits (sign-extended for
signed, zero-extended for unsigned), so derived equality is value equality, and
every `$int_*` operation re-checks that both operands share one width.

## Not in this wave

Map keys, `contains`, `match` literal patterns and ranges over the new
families; closures capturing them (the closure family table is unchanged);
the PROMETHEUS host ABI (rejected at the boundary); Logos semantic types.
