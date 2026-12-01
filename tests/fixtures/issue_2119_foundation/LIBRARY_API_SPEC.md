# Semantic Foundation Library 0.1 candidate

This version is a reusable local source library at the `#2119` test-fixture boundary. Its executable contract is the current pinned Rust-like Semantic source path and normal verifier admission. The file names and symbols below identify the 0.1 candidate.

## Candidate public API

| Module | API |
|---|---|
| `lib/foundation_sets.sm` | `fl_i32_*`, `fl_quad_*`, `fl_text_*`. Suffixes are `empty()`, `insert(s,x)`, `contains(s,x)`, `union(a,b)`, `equal(a,b)`, `len(s)`, and `items(s)`. Types are concrete `Sequence(i32/quad/text)` carriers. |
| `lib/foundation_text.sm` | `fl_text_less(a:text,b:text) -> bool`. Unsigned UTF-8 byte lexicographic. Proper prefix precedes longer text. Equal bytes compare false in both directions. |
| `lib/foundation_identity.sm` | Nominal `KeyV1 { scope:text, subject:text, predicate:text, epoch:i32 }`. `fl_key_equal`, `fl_key_less`, `fl_key_find(keys,key) -> Option(i32)`, `fl_keys_unique`, `fl_key_items`. |
| P2 `p2_seq_replace.sm` | `p2_replace_i32/u32/bool/text/quad/i32_seq/planes(s,at,x) -> Option(Sequence(T))` and `P2Planes`. |
| P2 `p2_map_adapters.sm` | `p2_ii_*/p2_it_*/p2_iq_*/p2_qi_*`, the existing i32→i32/text/quad and quad→i32 concrete adapter families. |
| `lib/foundation_text_maps.sm` | `fl_ti_*`, `fl_tt_*`, `fl_tq_*` for text→i32/text/quad. Suffixes use the P2 conventions `empty/put/get_present/keys/size/well_formed/equal`. |
| `lib/foundation_planes.sm` | `fl_planes_empty`, `fl_planes_join`, `fl_planes_seed`, `fl_planes_state`, `fl_planes_transfer`. Uses the exact P2 cell carrier, with an independent i32 origin set for each plane. |
| `lib/foundation_graph.sm` | Typed `FoundationGraph`, `FoundationSeed` and `FoundationEdge` records and `fl_graph_closure(g, cap) -> FoundationClosure`. |
| `lib/foundation_observe.sm` | `fl_graph_output(g, cap) -> text` with F1 canonical framing. This is the test application's observation contract. |

## Value and error contracts

Set parameters are API-produced sorted distinct sequences. To admit arbitrary raw input into a set, fold over it from `empty` using `insert`. Membership is exact same-family equality and a duplicate insertion is idempotent. Union is associative, commutative and idempotent with empty identity. Equivalent sets always return identical `items`. Ascending signed numbers, N/F/T/S, and unsigned UTF-8 bytes are the three collection orders. Quad collection order is distinct from the native truth and information orders. Earlier value observations survive each operation. The test surface permits manually forged carrier values, which lie outside these Set preconditions.

Full exact key comparison includes all four typed fields. Ordering visits scope, subject, predicate and epoch in that order. String delimiters, empty strings, composed/decomposed spellings, and input order leave identity unaliased. Find produces a typed Option and returns the first exact position. Check uniqueness before accepting a declaration inventory. Canonical sorted observation preserves the full nominal values.

Replacement yields a new sequence of equal length with one slot changed. Invalid positions return typed None. Unchecked indexing retains the platform diagnostic. Map `put` returns a new value. `get_present` distinguishes absence from a stored value equal to a fallback. Keys are observed in canonical order. For text and i32 families an auxiliary inventory records first insertion. `well_formed` detects duplicate or unstored inventory entries and equality with such a record is false. A stored key omitted from a hand-built inventory is not discoverable by enumeration. The quad→i32 map probes its finite carrier directly.

Provenance is the componentwise union of independent truth and falsity sets. Plane transfer rules are KEEP, SWAP, TRUTH, FALSITY (tags 0, 1, 2, 3). Native quad observation is N for both empty, F for falsity only, T for truth only and S for both. Graph admission checks a nonnegative cap and distinct nodes, then binds seed and edge identities and checks every rule. Invalid input traps. Rounds take every source from the previous immutable snapshot and join into a fresh seeded snapshot. Terminal equality yields least closure. Cap exhaustion returns `done=false` and the F1 observation emits only `F1 UNKNOWN`.

## Resource and compatibility boundary

The modules perform pure value operations. The demo observes its explicit argument before writing via the sanctioned CLI profile. Byte comparison is linear in common-prefix length plus at most one differing-byte inspection. Sorted insert rebuilds a sequence when necessary. i32 union merges two ordered sequences in one forward traversal. Quad union tests a fixed four-value carrier. Text union repeatedly inserts canonical elements. Persistent indexed replacement visits every slot. Text Map inserts append once per absent key, with ordered observation using the text Set helper. Identity resolution scans declarations, and synchronous rounds rebuild updated cells through the exact P2 replacement API. VM resource exhaustion remains observable and produces no successful payload. Qualification and toolchain bounds live in the handoff; they are not language or release guarantees.

Consumers use existing executable local paths, for example `Import "../lib/foundation_observe.sm"`. The tests document the real layout and original P2 imports. Product packaging requires a separate owner-reviewed location and contract under the existing package model. [Module spec](https://github.com/skulmakov-oss/Semantic/blob/a31730c76998f57c76ca35079697fe56574deaab/docs/spec/modules.md)
