# Native Map observation 0.1

`map_len(Map(K,V))` returns the exact number of distinct keys as `i32`.
Overwriting a key retains its cardinality. A stored key remains visible
regardless of the associated value. Cardinalities above `i32::MAX` trap with
`ArithmeticOverflow`. The operation inspects the persistent map's cached length.

`map_keys(Map(K,V))` returns a fresh `Sequence(K)` with each stored key exactly
once. It enumerates the persistent root without mutating the input or reading
the associated values. The order is signed numeric for `i32`, unsigned numeric
for `u32`, false before true for `bool`, N/F/T/S for `quad`, and ascending
unsigned UTF-8 bytes for `text`. Text uses exact bytes and a shorter prefix
sorts before its extension. Source programs use homogeneous key families.
Enumeration rejects a dynamically heterogeneous raw map.

Both calls take one positional argument. Source and artifact resolution give
an internal function precedence over a same-named builtin. The emitter
promotes external observation calls to `SEMCOD27` (epoch 0, revision 28),
which inherits revision 26's executable layout and capabilities and adds
`CAP_MAP_OBSERVATION` (bit 30). The verifier requires this bit, Map support,
and Sequence support for `map_keys`, and verifies the one-argument arity.
The VM enforces the argument's dynamic value family. Revision 27
(`SEMCOD26`) retains its mandatory EVR0 section and structural-only status.

The output is capped at 65,536 cells and 1,048,576 copied text bytes per
operation. The runtime charges the execution-wide Steps budget one unit
per output cell before reserving the buffer and one unit per copied text
byte before cloning that key. The opcode dispatch still costs one Step.
Stock and adaptive Step enforcement use the same charge path. A failure
returns no partial result. The output buffer and AVL iterator are bounded
by the entry limit and the map's logarithmic traversal stack.

Native Map equality is outside this contract. The concrete P2 adapters
retain their explicitly typed value comparisons. Native cardinality and
key observation can detect keys stored outside a P2 auxiliary inventory.
