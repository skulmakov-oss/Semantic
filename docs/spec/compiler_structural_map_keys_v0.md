# Nominal Map keys 0.1

The executable Map operations admit fixed nominal records as keys. Each
record must declare one to eight fields of type `i32`, `u32`, `bool`, `text`,
or `quad`. Record keys in this revision have depth one. This admits the
four-field `KeyV1` carrying `scope`, `subject`, `predicate` and `epoch`
without changing the semantics of other record values or of scalar maps.

A map's record keys have one nominal type and field shape. The VM stores
the exact nominal name and the exact scalar values in declaration order.
Type and field boundaries are structural. Text bytes are preserved,
including delimiters and distinct Unicode spellings. Comparison orders
nominal names lexicographically by unsigned UTF-8, then values by the
scalar orders in [Map observation](compiler_map_observation_v0.md).
There is no hashing or concatenation. `map_keys` reconstructs ordinary
record values with their original name and field sequence.

The compiler emits internal, arity-checked calls under `SEMCOD28` (epoch
0, revision 29) with `CAP_STRUCTURAL_MAP_KEYS` (bit 31). Earlier headers
retain their existing instructions and builtin meanings. Source checks the
exact declared type and flat field shape. The verifier checks capability,
arity, and ordinary register/control-flow rules. It does not infer a
record schema from registers. The VM checks the runtime key family,
field families, size, and compatibility with the existing map's shape
before lookup or insertion.

Each key's bounded size is four bytes of record overhead, its UTF-8 nominal
name, and the sum of its field sizes. Each field uses one tag byte, plus
four bytes for integer values, one byte for bool or quad, or four length
bytes and the exact UTF-8 length for text. The limit is 16,384 bytes. This
size measures bounded work and is independent of the physical Rust layout.
Map access charges Steps for this size times the existing tree height
plus two, covering construction, shape checks and the AVL traversal.
Enumeration charges its normal cell cost plus each reconstructed record's
size against the same cumulative 1,048,576-byte per-operation cap. A map
clones its root in constant time and updates only one AVL path.

## Rust Public API Note (`sm_vm::MapKey::Record`)

Admitting nominal record keys adds the `MapKey::Record(RecordMapKey)` variant
to the public Rust `sm_vm::MapKey` enum. Because `MapKey` is not marked
`#[non_exhaustive]`, downstream Rust callers performing exhaustive `match`
expressions over `sm_vm::MapKey` must add a `MapKey::Record(_)` arm when
upgrading to this `main` revision. This is a forward-only `main` source API
change tracked in `tests/golden_snapshots/public_api/sm_vm_semcode_vm.txt` and
does not alter any published stable release contract.
