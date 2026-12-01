# Foundation Collections 0.1 (`stdlib/foundation_collections`)

Production Semantic Foundation Collections package for issue #2119. This package
resides on current `main` as a forward-only Foundation library distribution; it
is **not** a published stable release promotion.

## Package identity and boundary

- **Manifest:** `Semantic.package` (`format 1`, `package foundation_collections`, `module_root src`)
- **Version:** `0.1.0` (`semantic.toml`)
- **License:** Apache 2.0 (`LICENSE`)
- **Capabilities:** Pure deterministic collection and graph operations; carries no host capability grants and zero dependency on `tests/fixtures/`.

## Public module inventory (`src/`)

- `foundation_generic.sm` — bounded executable generic collection helpers (`empty_like`, `member_by`, `set_equal_by`, `insert_by`, `union_by`, `checked_replace`, `put`).
- `foundation_sets.sm` — deterministic `i32`, `quad`, and `text` sets (`fl_i32_*`, `fl_quad_*`, `fl_text_*`).
- `foundation_text.sm` — unsigned UTF-8 byte comparator (`fl_text_less`).
- `foundation_identity.sm` — exact four-field nominal identity `KeyV1(scope, subject, predicate, epoch)` (`fl_key_*`).
- `p2_seq_replace.sm` — persistent checked sequence replacement routed through `foundation_generic.sm`.
- `p2_map_adapters.sm` & `foundation_text_maps.sm` — concrete typed Map adapters backed by native `map_len`/`map_keys` observation and explicitly typed value equality.
- `foundation_planes.sm` — independent truth and falsity origin planes preserving `N`, `F`, `T`, and `S`.
- `foundation_graph.sm` — bounded four-valued graph closure using nominal `KeyV1` structural Map keys.
- `foundation_observe.sm` — canonical F1 observation renderer (`fl_graph_output`, `fl_graph_reverse`).

See `ACCEPTED_API.md` for the accepted concrete API surface and value/error contracts.

## Consuming the package

Declare a local dependency in a consumer's `Semantic.package`:

```text
format 1
package my_app
manifest_dir .
module_root src
dep foundation foundation_collections ../stdlib/foundation_collections
```

Then import modules via standard Semantic package syntax:

```semantic
Import "foundation::foundation_observe.sm"
```

Validate and execute consumers through the canonical verifier-first pipeline:
`smc package inspect`, `smc check`, `smc compile -o <art.smc>`, `smc verify <art.smc>`,
and SHA-256-bound `smc run-smc <art.smc> --expect-sha256 sha256:<hex>`.
