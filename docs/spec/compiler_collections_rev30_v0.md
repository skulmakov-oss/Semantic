# semantic.compiler.collections-rev30/0.1 — Map removal and structural equality

Status: candidate (SEP-W2, OWNER language expansion GO 2026-12-13). Supersedes the
D-E3-2/3 HOLD; historical HOLD records stay unchanged.

## Surface

| Form | Type | Meaning |
|---|---|---|
| `map_remove(m, k)` | `Map(K, V), K -> Map(K, V)` | `m` without the binding for `k`; a missing key returns an equal map. The source value is unchanged (value semantics). |
| `a == b`, `a != b` on `Bytes` | `bool` | octet-wise equality |
| `a == b`, `a != b` on `Map(K, V)` | `bool` | same key set and pairwise equal values; `V` must support stable equality or be Bytes/Map itself |

`map_remove` is `UserShadowable`: a user function of that name keeps resolving first
(no previously accepted program changes meaning). Only the top-level operand family
is widened for equality: Bytes inside a record, tuple or sequence still lowers to
`CMP_EQ`, which keeps rejecting it.

## Lowering and encoding

- Scalar keys lower to `CALL map_remove`, nominal record keys to `CALL $map_record_remove`.
- Map/Bytes equality lowers to `CALL $structural_eq`; `!=` adds `BOOL_NOT`.
- Any of these calls promotes the artifact to header `SEMCOD29` (rev 30) =
  rev29 capabilities | `CAP_MAP_REMOVE` (bit 32) | `CAP_STRUCTURAL_EQUALITY` (bit 33),
  the first capabilities above the frozen `u32` registry. The executable layout is
  rev29's; programs without these calls keep their previous header floor.

## Verifier

`rev30_builtin` (sm-format) is the single table: arity 2 for all three calls and the
required capabilities above. A call under a header lacking a bit is a
`CapabilityViolation`; a wrong argument count is `CallArgumentCountMismatch`.

## VM semantics and cost

- `map_remove`: persistent AVL delete; nodes on one search path are copied only while
  shared. Charges `height + 2` Steps. Key family mismatch traps `TypeMismatchRuntime`.
- `$map_record_remove`: the record-key size charge of the other structural calls.
- `$structural_eq`: deep comparison, iterative (no host recursion), charging one Step per
  visited value pair plus one per 32 compared text/byte octets. Sub-trees already proven
  equal in the same comparison are not revisited.

## Tests

`tests/w2_collections.rs` (positive O0/O1, header floor, shadowing, malformed uses, a
rev30 artifact relabelled rev28 refused by the verifier), `sem_map` model test
`remove_matches_btreemap_and_preserves_snapshots`,
`tests/pcc_collections_negative.rs` (malformed key stays negative).
