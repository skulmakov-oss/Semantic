# Version Map

Status: current-facing reference for the identities of Semantic release lines.
Statuses use the [public status model](roadmap/public_status_model.md). This
page records identities and links to the documents that own each claim; it
does not promote anything.

## Release lines

| Line | Identity | What it is | Platforms | Owning record |
|---|---|---|---|---|
| Published stable | Tag [`v1.2.0`](https://github.com/skulmakov-oss/Semantic/releases/tag/v1.2.0) = `89641da8237f4fcefb50cf1958a50e4d4003aea7` (candidate C1) | Stable Foundation, promoted **with explicit limits**; `std.serde` excluded | Windows x64 assets only, unsigned | [Final verdict](../reports/semantic_stable_foundation_final_verdict.md), [release posture](roadmap/v1_readiness.md) |
| Latest upstream prerelease | Semantic tag [`v1.3.5-beta`](https://github.com/skulmakov-oss/Semantic/releases/tag/v1.3.5-beta) (annotated, tag object `4ab2b0360c1df1e04fecdccd460cbb8a6aaf0132`) = `f9db74b63825f68233db1b9a9e872d140092ea53`, tree `871da2f2521b4a5c2e66f0ff40296580558943d4` | Published GitHub prerelease (2026-12-09), not a stable promotion. The tag message names GodMode C15 (PR #2134), SemCode `SEMCOD22` revision 23, and says published stable remains `v1.2.0` | Release assets not described here | The tag and its release page |
| Latest Semantic-Dist prerelease | Semantic-Dist tag [`v1.3.0-rc.2`](https://github.com/skulmakov-oss/Semantic-Dist/releases/tag/v1.3.0-rc.2) = Semantic-Dist commit `4dd48deaa52cd7b86e262501ad89e57e77f6312d`; upstream Semantic tag `v1.3.0-rc.2` = `98f9db199b28d6b126873f8f445aaff49b83d674` | Published prerelease: unsigned developer preview, not a stable promotion | Prebuilt binaries for Windows x64 only | [Semantic-Dist release policy](https://github.com/skulmakov-oss/Semantic-Dist/blob/ec5c35ec4776050b5016941b85b4dd1a4daecda2/docs/release_policy.md), [upstream anchor](https://github.com/skulmakov-oss/Semantic-Dist/blob/ec5c35ec4776050b5016941b85b4dd1a4daecda2/upstream_anchor.json) |
| Development | `main` of this repository; this page was checked against `main` at `79e6c69de6dcad7e02d09026820ed03f983d3104` | Landed on current `main`, not yet promised; not a release | Built from source | [Feature maturity](status/feature_maturity_matrix.md), [specification index](spec/index.md) |
| Qualified limited release | Gate 1 contour, [Gate 1 scope statement](../reports/g1_release_scope_statement.md) | The authoritative practical-programming qualification verdict for its bounded contour. It is neither the `v1.2.0` stable contour nor a measure of what current `main` covers | Not a release line | [Public status model](roadmap/public_status_model.md#authority-order) |
| Self-hosting bootstrap | [Semantic-Language](https://github.com/skulmakov-oss/Semantic-Language/tree/26cc93f59a3375a428c43ac4ab04eb9364cbec97) at `26cc93f59a3375a428c43ac4ab04eb9364cbec97`; C0 pinned at `1d1e76c7509a03baa0133abaaa5819f5d32582b2` | `C1 = C0(S)` and `C2 = C1(S)` are byte-identical (C1 SHA-256 `2bfd56e161c40c8f746b6fd6530560f55aa026df29e50a81b99ea5ee3da4e939`). Bootstrap Seal: **validated**, not independently reproduced, not accepted | Not a release line | [Semantic-Language README](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/README.md), [Bootstrap Contract v4](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/docs/BOOTSTRAP_CONTRACT.md) |

Both `v1.3.0-rc.2` tags are lightweight; `v1.2.0` is an annotated tag that
dereferences to `89641da8`, and `v1.3.5-beta` is an annotated tag that
dereferences to `f9db74b6`. The two prereleases are separate lines: Semantic
`v1.3.5-beta` is published from this repository, while `v1.3.0-rc.2` is
published from Semantic-Dist and tagged at `98f9db19` here. At the Semantic-Dist tag commit, `upstream_anchor.json`
pins upstream `98f9db19`. The `build_provenance.json` tracked at that commit
still describes `1.3.0-beta.1` with upstream `1d1e76c7`, so it is not the
`v1.3.0-rc.2` build record; this page does not rely on the release's asset
metadata. The Semantic-Dist documentation linked above is at Semantic-Dist commit
`ec5c35ec4776050b5016941b85b4dd1a4daecda2`, which descends from the tag and
changes only `README.md` and files under `docs/`. `f9db74b6` contains
`89641da8` and `98f9db19`, and `main` of this repository contains all three.

## SemCode headers by line

Emission and definition are different things. The current compiler emits
`SEMCOD22` (revision 23) as its floor and promotes a program to the lowest
header whose capability envelope covers what it uses
([SemCode version policy](spec/semcode.md#version-policy)). The older families,
back to `SEMCODE0`, stay defined for decoding older artifacts; the current
compiler does not emit them.

The table below is a source inventory of the header magics defined in
`crates/sm-format/src/local_format.rs` at the three tagged release commits
above and at `main` as inspected (`79e6c69d`), four snapshots in all. It is not a record of what each line emits or admits, it does not cover
other tags, and no release binary was run for it.

| Line | Header magics defined in source |
|---|---|
| `v1.2.0` (`89641da8`) | `SEMCODE0` to `SEMCOD22` (revision 23), 23 magics |
| `v1.3.0-rc.2` (`98f9db19`) | `SEMCODE0` to `SEMCOD26` (revision 27), 27 magics |
| `v1.3.5-beta` (`f9db74b6`) | `SEMCODE0` to `SEMCOD28` (revision 29), 29 magics |
| `main` (`79e6c69d`) | `SEMCODE0` to `SEMCOD31` (revision 32), 32 magics |

So `SEMCOD22` is defined in all four snapshots; `SEMCOD27` and `SEMCOD28` are
defined at `v1.3.5-beta` and on `main` but not at `v1.2.0` or `v1.3.0-rc.2`; and
`SEMCOD29` to `SEMCOD31` are defined, among these four, only on `main`. The version policy requires
a verifier to reject headers it does not support.

The header list in `docs/spec/semcode.md` currently stops at `SEMCOD28`. The
newer headers are described by their own contracts, whose status lines differ:
`SEMCOD29` (revision 30) in [`compiler_collections_rev30_v0.md`](spec/compiler_collections_rev30_v0.md) (candidate),
`SEMCOD30` (revision 31) in [`compiler_bits_real_ordering_rev31_v0.md`](spec/compiler_bits_real_ordering_rev31_v0.md) (candidate),
and `SEMCOD31` (revision 32) in [`compiler_int_widths_rev32_v0.md`](spec/compiler_int_widths_rev32_v0.md)
(status line: implemented on `evo-w4/lang-expansion`).

## Historical qualification

These records stay evidence for their exact commits and scopes. They do not
describe current `main` or a release. (The Gate 1 verdict is not historical in
this sense; it is listed with the release lines above.)

| Record | Scope |
|---|---|
| [SSF-11 cold-start rehearsal](../reports/ssf11_cold_start_rehearsal.md) and [SSF-11 onboarding matrix](roadmap/stable_foundation/ssf11_application_onboarding_matrix.md) | Onboarding commands and corpus dispositions at the SSF-11 closeout |
| Tag `v1.1.1` (`087f2f6dd244221ff0c4c9c00b40683570209643`) | Historical unresolved checkpoint ([feature maturity](status/feature_maturity_matrix.md#current-top-level-posture)) |

## Reading the terms

- **Implemented** or **landed**: the code is on `main`. It is not promised.
- **Qualified**: named evidence passed for an exact commit and scope. It is not
  a publication.
- **Published stable**: only `v1.2.0`, within its explicit limits.
- **Validated** (Bootstrap Seal): the evidence record passes `check_evidence`.
  **Reproduced** additionally needs a matching run by a distinct operator on a
  distinct host; **accepted** needs the owner's acceptance of the reproduced
  Seal ([Bootstrap Contract v4 §10.9](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/docs/BOOTSTRAP_CONTRACT.md#109-bootstrap-seal-states)).
