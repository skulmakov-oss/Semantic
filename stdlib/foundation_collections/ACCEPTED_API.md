# Semantic Foundation Library 0.1 (`stdlib/foundation_collections`)

This package is the reusable Foundation Collections 0.1 source library on current `main` (delivered under `#2119` P0–P6). It is a forward-only Foundation library distribution on `main`, **not** a published stable release promotion and not part of `v1.2.0`. Its executable contract is the current pinned Rust-like Semantic source path and normal verifier-first admission.

## Package public API (`src/`)

| Module | API |
|---|---|
| `src/foundation_generic.sm` | Bounded executable generic collection helpers: `empty_like`, `member_by`, `set_equal_by`, `insert_by`, `union_by`, `checked_replace`, `put`; SEP-W3: `seq_map`, `seq_filter`, `seq_fold`, `seq_contains` (`T: Eq`) and `key_intern(Map(K, i32), K) -> (Map(K, i32), i32)`. |
| `src/foundation_sets.sm` | `fl_i32_*`, `fl_quad_*`, `fl_text_*`. Suffixes are `empty()`, `insert(s,x)`, `contains(s,x)`, `union(a,b)`, `equal(a,b)`, `len(s)`, and `items(s)`. Concrete `Sequence(i32/quad/text)` carriers backed by `foundation_generic.sm`. |
| `src/foundation_text.sm` | `fl_text_less(a:text,b:text) -> bool`. Unsigned UTF-8 byte lexicographic order. Proper prefix precedes longer text. Equal bytes compare false in both directions. |
| `src/foundation_identity.sm` | Nominal `KeyV1 { scope:text, subject:text, predicate:text, epoch:i32 }`. `fl_key_equal`, `fl_key_less`, `fl_key_find(keys,key) -> Option(i32)`, `fl_keys_unique`, `fl_key_items`. |
| `src/p2_seq_replace.sm` | `p2_replace_i32/u32/bool/text/quad/i32_seq/planes(s,at,x) -> Option(Sequence(T))` and `P2Planes`, routed through `foundation_generic.sm::checked_replace`. |
| `src/p2_map_adapters.sm` | `p2_ii_*`, `p2_it_*`, `p2_iq_*`, `p2_qi_*`, concrete `i32 -> i32/text/quad` and `quad -> i32` adapter families. |
| `src/foundation_text_maps.sm` | `fl_ti_*`, `fl_tt_*`, `fl_tq_*` for `text -> i32/text/quad`. Suffixes follow `empty/put/get_present/keys/size/well_formed/equal`. |
| `src/foundation_planes.sm` | `fl_planes_empty`, `fl_planes_join`, `fl_planes_seed`, `fl_planes_state`, `fl_planes_transfer`. Uses `P2Planes` with an independent `i32` origin set for each plane. |
| `src/foundation_graph.sm` | Typed `FoundationGraph`, `FoundationSeed`, and `FoundationEdge` records and `fl_graph_closure(g, cap) -> FoundationClosure`, using native nominal `KeyV1` structural `Map(KeyV1, i32)` keys (`SEMCOD28`). |
| `src/foundation_observe.sm` | `fl_graph_output(g, cap) -> text` and `fl_graph_reverse(g, cap) -> text` with canonical F1 observation framing. |
| `src/foundation_quad.sm` | Named quad families (SEP-EVO-W1-C): knowledge lattice `fl_quad_know_meet/join` (`&&`/`||`), truth map `fl_quad_truth_and/or/not/impl` (`qtruth_*`) and material implication `fl_quad_truth_material_impl` (`qtruth_or(qtruth_not(a), b)`, T -> T == T), evidence observers `fl_quad_has_truth/has_falsity/has_evidence/is_conflict/is_determinate`, `fl_quad_from_evidence(truth, falsity)`, and the LP reading `fl_quad_lp_in_domain/lp_designated`. Pure; no operator table changes. |
| `src/foundation_text_parse.sm` | SEP-EVO-W1-E: strict `fl_parse_u32/fl_parse_i32(s) -> Option(...)` (ASCII digits, optional leading `-` for i32, no `+`/whitespace, out-of-range is `None`, never traps), `fl_text_join(parts, sep)`, `fl_text_split(s, sep)` (join inverts split), `fl_text_slice_or_empty`, `fl_is_ascii_digit`; SEP-EVO-W1-G `fl_text_format(template, args) -> Option(text)` (each `{}` replaced by the next arg, verbatim; count mismatch is `None`; no escape syntax). |
| `src/foundation_seq.sm` | SEP-EVO-W1-E: typed `fl_seq_map<A, B>`, `fl_seq_filter<T>`, `fl_seq_fold<T, A>` over `Sequence`, monomorphized (two type parameters per SEP-EVO-W1-E2); `fl_seq_empty_like<T>(items)`/`fl_seq_empty_of<T>(witness)` type empty results without local type-variable annotations. |
| `src/foundation_bytes.sm` | SEP-EVO-W1-G: pure `fl_bytes_equal(a: Bytes, b: Bytes) -> bool` (equal length and equal octets, `compiler_bytes_v0.md` §8). A function, not `==`. Source-level Bytes `==`/`!=` is admitted since SEP-W2 rev30; see `docs/spec/compiler_collections_rev30_v0.md`. |
| `src/main.sm` | Package entry module exporting/exercising the library surface. |

## Library vs. native VM boundary

- Pure collection logic in `src/` runs on top of the language-owned runtime without host capability grants.
- Native VM Map observation (`map_len`, `map_keys`, `SEMCOD27`) and nominal flat-record structural Map keys (`SEMCOD28`) are implemented in the compiler, verifier, and VM on `main` (`docs/spec/compiler_map_observation_v0.md`, `docs/spec/compiler_structural_map_keys_v0.md`).
- Concrete library adapters in `src/p2_map_adapters.sm` and `src/foundation_text_maps.sm` preserve their explicit `inventory`-backed P2 record shapes (`P2IntIntMap`, `P2TextI32Map`, etc.) for compatibility with existing consumers, while `src/foundation_graph.sm` uses native `Map(KeyV1, i32)` directly.
- Generic helpers in `src/foundation_generic.sm` execute via bounded whole-program monomorphization; unconstrained generic records/ADTs remain outside the executable profile (`docs/spec/foundation_source_profile_v1.md`).

## Value and error contracts

Set parameters are API-produced sorted distinct sequences. To admit arbitrary raw input into a set, fold over it from `empty` using `insert`. Membership is exact same-family equality and a duplicate insertion is idempotent. Union is associative, commutative, and idempotent with empty identity. Equivalent sets always return identical `items`. Ascending signed numbers, `N/F/T/S`, and unsigned UTF-8 bytes are the three collection orders. Quad collection order is distinct from the native truth and information orders. Earlier value observations survive each operation. Callers constructing raw carrier sequences manually lie outside these Set preconditions.

Full exact key comparison includes all four typed fields. Ordering visits `scope`, `subject`, `predicate`, and `epoch` in that order. String delimiters, empty strings, composed/decomposed spellings, and input order leave identity unaliased. `fl_key_find` produces a typed `Option(i32)` and returns the first exact position. Check uniqueness before accepting a declaration inventory. Canonical sorted observation preserves the full nominal values.

Replacement yields a new sequence of equal length with one slot changed. Invalid positions return typed `Option::None`. Unchecked indexing retains the platform diagnostic. Map `put` returns a new value. `get_present` distinguishes absence from a stored value equal to a fallback. Keys are observed in canonical order. For `src/p2_map_adapters.sm` (`i32` families) and `src/foundation_text_maps.sm` (`text` families), an auxiliary `inventory` sequence records first insertion; `well_formed` detects duplicate or unstored inventory entries and equality with such a record is false. A stored key omitted from a hand-built inventory is not discoverable by adapter enumeration. The `quad -> i32` adapter probes its finite four-value carrier directly.

Provenance is the componentwise union of independent truth and falsity sets. Plane transfer rules are `KEEP`, `SWAP`, `TRUTH`, `FALSITY` (tags `0`, `1`, `2`, `3`). Native quad observation is `N` for both empty, `F` for falsity only, `T` for truth only, and `S` for both. Graph admission checks a nonnegative cap and distinct nodes, then binds seed and edge identities and checks every rule. Invalid input traps. Rounds take every source from the previous immutable snapshot and join into a fresh seeded snapshot. Terminal equality yields least closure. Cap exhaustion returns `done = false` and the F1 observation emits only `F1 UNKNOWN`.

## Resource and compatibility boundary

The modules perform pure value operations with no ambient host effects. Byte comparison is linear in common-prefix length plus at most one differing-byte inspection. Sorted insert rebuilds a sequence when necessary. `i32` union merges two ordered sequences in one forward traversal. Quad union tests a fixed four-value carrier. Text union merges or inserts canonical elements deterministically. Persistent indexed replacement visits every slot. Adapter map inserts append once per absent key, with ordered observation sorting via the corresponding set helper. Graph index binding uses native structural `Map(KeyV1, i32)`, and synchronous rounds rebuild updated cells through `src/p2_seq_replace.sm`. VM resource exhaustion remains observable and produces no successful payload.

Consumers declare `foundation_collections` as a local package dependency in `Semantic.package` (see `README.md`) and import modules with package-qualified syntax such as `Import "foundation::foundation_observe.sm"`. See [Module spec](../../docs/spec/modules.md) for the canonical import and package resolution contract.
