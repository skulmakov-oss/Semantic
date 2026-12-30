<p align="center">
  <img width="902" height="817" alt="Screenshot 2026-10-09 015304" src="https://github.com/user-attachments/assets/454026e4-6667-4daa-9c74-b2a244252dec" />
</p>
# Semantic Language

**A deterministic, verifier-first programming language and execution platform with native four-state logic.**

Semantic exists to make reasoning, semantic state transitions, and policy decisions explicit and reproducible. Its fundamental `quad` domain preserves all four states `N/F/T/S`; null and conflict remain visible instead of silently becoming Boolean decisions. Programs compile to versioned SemCode, cross a verifier admission gate, and execute under deterministic rules and explicit resource limits.

The current compiler, verifier, and VM are implemented in Rust. Rust is the host and bootstrap implementation; Semantic's source semantics and artifact contracts are defined by this repository's [specifications](docs/spec/index.md). The next engineering program is self-hosting: closing the language foundations needed for a compiler written in Semantic, with compiler source and bootstrap qualification in [Semantic-Language](https://github.com/skulmakov-oss/Semantic-Language).

[Getting started](docs/getting_started.md) · [Specifications](docs/spec/index.md) · [Architecture](ARCHITECTURE.md) · [Self-hosting program](https://github.com/skulmakov-oss/Semantic/issues/1910) · [Historical SHF-R research](https://github.com/skulmakov-oss/skulmakov-oss/blob/d4bfd57580bdf2f27404f281eb867bb7ab7e5167/docs/research/semantic/shf-r/README.md)

## Four-state semantics

`quad` is a native semantic domain with the encoding defined by [Quad Logic Frame v1](docs/spec/quad_logic_frame_v1.md):

| State | Encoding | Meaning |
| --- | --- | --- |
| `N` | `00` | Null |
| `F` | `01` | Strict False |
| `T` | `10` | Strict True |
| `S` | `11` | Conflict / Super |

`bool` is the binary condition type used by `if`; `quad` carries four-state semantic values. A quad value selects control flow through an explicit comparison such as `signal == T` or through `match`. There is no implicit quad-to-bool conversion: `N` is not `false`, and `S` is not silently resolved into a Boolean value; `if state { ... }` on a quad is rejected with `E0201`. On quad values, `&&` and `||` are the meet and join of the two-bit encoding, not Boolean and/or: `T && F` is `N` and `T || F` is `S`. See [types](docs/spec/types.md), [quad algebra](docs/core/quad_algebra.md), and [source semantics](docs/spec/source_semantics.md).

## Verifier-first execution

```text
Semantic source (.sm)
  -> frontend and semantic analysis
  -> deterministic IR and lowering
  -> SemCode (.smc)
  -> verifier admission
  -> deterministic VM execution
  -> capability-controlled host boundary when effects are requested
```

Compilation constructs an artifact; verification admits it. The verifier checks the artifact's supported format, structure, instruction and capability contracts before canonical trusted execution. The VM executes admitted SemCode with explicit quotas and deterministic traps. Identical inputs, configuration, capability context, and execution budget produce deterministic outcomes. Explicitly documented raw/diagnostic APIs remain outside this trusted route.

The deterministic core does not perform direct filesystem, network, process, or OS effects. The CLI handles host I/O for source and artifacts. PROMETHEUS owns the host ABI, capabilities, gate policy, runtime sessions, rules, and audit/replay contracts. External runtime effects require explicit authority; missing capability means no effect. The [controlled application boundary](docs/spec/controlled_application_boundary_v0.md) defines the bounded text I/O and command-line contour, including root confinement and audit records.

## Try it

Repository development requires Git, the pinned Rust toolchain, and a C linker. Linux and macOS also need OpenBLAS for the Hub dependency; see [platform prerequisites](docs/getting_started.md#prerequisites).

```bash
git clone https://github.com/skulmakov-oss/Semantic.git
cd Semantic
cargo build --bin smc

cargo run --bin smc -- check examples/qualification/ssf11/f01_minimal/main.sm
cargo run --bin smc -- compile examples/qualification/ssf11/f01_minimal/main.sm -o minimal.smc
cargo run --bin smc -- verify minimal.smc
cargo run --bin smc -- run-smc minimal.smc
```

`run-smc` verifies the artifact before executing it. For the combined source workflow:

```bash
cargo run --bin smc -- run examples/canonical/rule_state_decision/src/main.sm
```

`rule_state_decision` applies an explicit author policy. An override of `T` or `F` decides directly; any other override, including `S`, falls through to the camera and readiness rules in order. Its input has `override_state: S`, `camera: T` and `ready: true`, so the program settles on `T`. With `camera: N` it would return `Err(N)` before readiness is checked, and with `ready: false` it would return `Err(S)`. The example shows one program's own rules; it is not a general way to resolve conflicts.

Explore [canonical examples](examples/canonical/), the [example index](docs/examples_index.md), and the [CLI contract](docs/spec/cli.md) for project-root workflows, diagnostics, disassembly, and artifact inspection.

## Architecture

| Layer | Owner | Responsibility |
| --- | --- | --- |
| Source | `sm-front`, `sm-sema` | Parsing, AST, semantic analysis, type checking, diagnostics |
| IR | `sm-ir` | Deterministic IR, lowering, producer policy |
| Artifact | `sm-format`, `sm-emit` | SemCode format/decode and producer-facing emission facade |
| Admission | `sm-verify` | Structural, instruction, and capability admission |
| Execution | `sm-runtime-core`, `sm-vm` | Runtime vocabulary, quotas, deterministic verified execution |
| CLI | `smc-cli` | Public commands and authorized host I/O |
| Host boundary | `prom-*` | ABI, capability policy, gates, sessions, state, rules, audit |
| Bootstrap compiler | [Semantic-Language](https://github.com/skulmakov-oss/Semantic-Language) | Compiler source `S` written in Semantic and bootstrap qualification |

Language semantics, SemCode, verifier, VM, and PROMETHEUS authority remain in this repository. Semantic-Language consumes those contracts; it is not a second specification or a verifier/VM rewrite. The current executable source profile is called Rust-like in the specifications; Logos is a separate experimental declarative inspection profile, without that execution authority.

See [SemCode](docs/spec/semcode.md), [verifier](docs/spec/verifier.md), [VM](docs/spec/vm.md), and the [module ownership map](docs/architecture/module_ownership_map.md).

The legacy perimeter (`crates/ton618-core`, `src/bin/ton618_core.rs`, `ton618_legacy/`) remains compatibility-only; canonical development belongs to the owners above. See the [legacy map](docs/legacy-map.md).

## Current status

Status snapshot: **2026-10-09**; self-hosting status updated **2026-11-25**; prerelease entries checked **2026-12-29** (Semantic `v1.3.5-beta` and Semantic-Dist `v1.3.0-rc.2`, below). Implementation, qualification, and publication are separate states; see the [public status model](docs/roadmap/public_status_model.md).

### Implemented and qualified

- **Published Stable Foundation:** [v1.2.0](https://github.com/skulmakov-oss/Semantic/releases/tag/v1.2.0), from `89641da8237f4fcefb50cf1958a50e4d4003aea7`, qualified and promoted **with explicit limits**, for Windows x64 only. Assets are unsigned. Its exact contour and exclusions are in the [final verdict](reports/semantic_stable_foundation_final_verdict.md) and [release posture](docs/roadmap/v1_readiness.md).
- **Executable foundation:** functions and control flow; quad, bool, numeric values, records, tuples and nominal ADTs; `Option`/`Result`; bounded sequences/maps; local project/package workflows; and the source-to-SemCode-to-verifier-to-VM path. The [Foundation source contract](docs/spec/foundation_source_profile_v1.md) bounds the language surface. The [Gate 1 verdict](reports/g1_release_scope_statement.md) separately records its narrower practical-programming qualification contour.
- **Post-release compiler foundations on main:** compiler-grade UTF-8 text inspection and checked plain-`u32` arithmetic/ordering are implemented and qualified; the tiny Semantic-written lexer probe has landed; `Bytes` values and little-endian helpers have also landed. The checkpoint table under [Self-hosting and bootstrap](#self-hosting-and-bootstrap) gives each addition's landing PR and qualification record. These SHF additions are outside the v1.2.0 promise.

Current `main` is development beyond the published release. Landing or passing tests does not promote a feature to published stable.

**Using Semantic:** start with the canonical [Getting Started](https://github.com/skulmakov-oss/Semantic-Dist/blob/main/docs/getting_started.md) and the [status glossary](https://github.com/skulmakov-oss/Semantic-Dist/blob/main/docs/status_glossary.md) in Semantic-Dist.

**Latest upstream prerelease:** Semantic [v1.3.5-beta](https://github.com/skulmakov-oss/Semantic/releases/tag/v1.3.5-beta), published as a GitHub prerelease on 2026-12-09. Its annotated tag points to commit `f9db74b6` (GodMode C15 integration, PR #2134). It is a prerelease, not a stable promotion; the published stable line remains v1.2.0. Its release assets are not described here.

**Latest Semantic-Dist prerelease:** [v1.3.0-rc.2](https://github.com/skulmakov-oss/Semantic-Dist/releases/tag/v1.3.0-rc.2) (2026-11-26) is an unsigned Windows x64 developer preview. It is published from [Semantic-Dist](https://github.com/skulmakov-oss/Semantic-Dist), whose `upstream_anchor.json` pins upstream commit `98f9db19`, tagged `v1.3.0-rc.2` in this repository. The provenance of the release assets themselves is not established here: the `build_provenance.json` tracked at the Semantic-Dist tag still describes `1.3.0-beta.1` (see [`build_provenance.json` at the tag commit](https://github.com/skulmakov-oss/Semantic-Dist/blob/4dd48deaa52cd7b86e262501ad89e57e77f6312d/build_provenance.json)). It is a prerelease, not a stable promotion. The self-hosting Bootstrap Seal stays `validated`; it has not been independently reproduced or accepted.
- **Built from source:** the qualified native test matrix at that commit passes with 0 failures on macOS arm64, Linux x86_64, Linux arm64 and Windows x64 ([Native Matrix run](https://github.com/skulmakov-oss/Semantic/actions/runs/45747674708)).
  - 14 tests are `#[ignore]` on every target, covering manual GUI checks, `winit` test limitations, blocking event-loop cases and a benchmark.
  - On macOS, 2 file-system cases are reported as unsupported, because APFS rejects non-UTF-8 file names.
- **Prebuilt binaries:** Windows x64 only.
- **Limitations:** listed in the release notes.

### In progress

The [Self-Hosting Foundation program (#1910)](https://github.com/skulmakov-oss/Semantic/issues/1910) reached its self-hosting milestone on 2026-11-25. Under [Bootstrap Contract v4](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/docs/BOOTSTRAP_CONTRACT.md):

- The compiler written in Semantic ([Semantic-Language](https://github.com/skulmakov-oss/Semantic-Language)) reaches a byte-identical fixed point: `C1 = C0(S)`, `C2 = C1(S)` and `C3 = C2(S)` are identical (339,746 bytes, SHA-256 `2bfd56e161c40c8f746b6fd6530560f55aa026df29e50a81b99ea5ee3da4e939`).
- Every generation is admitted by `sm-verify` before it runs, and the stored compiler executes on `smc run-smc --expect-sha256` at `825deca4`.
- **The Bootstrap Seal is validated, not independently reproduced or accepted.**
- The verifier and VM remain Rust components.
- SHF-17 (cross-platform qualification) is open.
- The self-hosted compiler covers the bootstrap subset, not the full language.

### Planned

Remaining self-hosting work: independent reproduction and owner acceptance of the Bootstrap Seal, SHF-17 cross-platform qualification, and language coverage beyond the bootstrap subset. Open upstream foundation items remain tracked in [#1910](https://github.com/skulmakov-oss/Semantic/issues/1910). See the [bootstrap roadmap](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/docs/ROADMAP.md).

Native UI, Workbench, and Semantic Studio are [retired from the active roadmap](docs/roadmap/ui_workbench_studio_retirement.md). Their historical implementation does not imply current qualification or planned promotion.

## Self-hosting and bootstrap

The two repositories have complementary roles:

- **Semantic:** Rust reference compiler C0, upstream language/runtime foundations, SemCode authority, verifier, VM, and capability boundary.
- **[Semantic-Language](https://github.com/skulmakov-oss/Semantic-Language):** compiler source `S` in Semantic and the construction, comparison, and qualification of bootstrap generations.

The [frozen bootstrap contract](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/docs/BOOTSTRAP_CONTRACT.md) defines:

```text
C0 = qualified Rust-hosted reference compiler at an exact pinned SHA
S  = source set of the compiler written in Semantic

C0(S) -> C1.smc
C1(S) -> C2.smc

C1.smc == C2.smc   (frozen comparison rule: byte-equality-v1)
```

Both C1 and C2 require verifier admission. Admitted C1 runs on the existing VM to produce C2; C2 is admitted and compared. The Bootstrap Seal additionally requires recorded provenance and independent reproduction. Fixed-point equality never bypasses verification, and Rust may continue to own verifier, VM, and host mechanics after the first self-hosting proof.

The [C0 reference manifest](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/reference/semantic-reference.toml) pins `1d1e76c7509a03baa0133abaaa5819f5d32582b2`; new upstream SHF work does not silently repin C0 or inherit its qualification. The Stable Foundation report's release-candidate name **C1** is unrelated to the bootstrap artifact **C1.smc**, which has already been produced and is attached to the Semantic-Dist `v1.3.0-rc.2` prerelease ([Semantic-Language README](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/README.md)).

| Checkpoint | Verified state | Evidence |
| --- | --- | --- |
| SHF-0 bootstrap protocol | Qualified / complete in Semantic-Language (Bootstrap Contract v4 in force) | [Contract](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/bootstrap/contract.toml), [#11](https://github.com/skulmakov-oss/Semantic-Language/issues/11) |
| SHF-1A / SHF-1B text contract and primitives | Complete; implementation and qualification landed on main | [Text contract](docs/spec/compiler_text_v0.md), [PR #2005](https://github.com/skulmakov-oss/Semantic/pull/2005) |
| SHF-3A arithmetic / ordering | Complete; implementation and qualification landed on main. The formal SHF-3B bit-operations checkpoint remains deferred; separately, SEP-W2 implements plain `i32`/`u32` bit operators and shifts on main under the [rev31 contract](docs/spec/compiler_bits_real_ordering_rev31_v0.md) (candidate), which does not close SHF-3B | [u32 contract](docs/spec/compiler_u32_v0.md), [PR #2009](https://github.com/skulmakov-oss/Semantic/pull/2009) |
| SHF-1C lexer probe / SHF-1 completion | Qualified and landed; a byte-scanning probe, not the SHF-10 compiler lexer | [Text qualification](docs/spec/compiler_text_v0.md#94-lexer-probe), [PR #2011](https://github.com/skulmakov-oss/Semantic/pull/2011), [#2010](https://github.com/skulmakov-oss/Semantic/issues/2010) |
| SHF-2A1 / SHF-2A2 Bytes contract and implementation | Landed on main through PR #2017 (closeout #2019). Qualified within the contract's own scope: §10 of the contract and the suite `tests/shf2a_bytes_qualification.rs` | [Bytes contract](docs/spec/compiler_bytes_v0.md#10-qualification-requirements-and-shf-2a2-evidence), [PR #2017](https://github.com/skulmakov-oss/Semantic/pull/2017), [closeout #2019](https://github.com/skulmakov-oss/Semantic/pull/2019) |
| SHF-2B endian helpers | Landed on main through PR #2023. Qualified within the contract's own scope: the suite `tests/shf2b_endian_qualification.rs` and golden `tests/fixtures/shf2b/endian_golden.sm` | [Endian contract](docs/spec/compiler_endian_v0.md#ownership-and-qualification-boundary), [PR #2023](https://github.com/skulmakov-oss/Semantic/pull/2023) |
| SHF-2C binary filesystem | Deferred | [Bytes non-goals](docs/spec/compiler_bytes_v0.md#9-non-goals-and-deferred-capabilities), [#1910](https://github.com/skulmakov-oss/Semantic/issues/1910) |
| SHF-9 SemCode model and encoder in Semantic | Owned by Semantic-Language; this repository records no status for it | [SHF-9 in the bootstrap roadmap](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/docs/ROADMAP.md#shf-9--semantic-owned-semcode-model--canonical-encoder) |
| SHF-10 through SHF-16 (compiler, C0 builds C1, fixed point) | Implemented in Semantic-Language; `C1 = C2 = C3` byte-identical under Bootstrap Contract v4; Seal validated, not reproduced or accepted | [Semantic-Language README](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/README.md), [Bootstrap roadmap](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/docs/ROADMAP.md) |
| SHF-17 cross-platform qualification | Open | [Bootstrap roadmap](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/docs/ROADMAP.md) |

In this table, "landed" means merged into `main`, and "qualified" means the contract records qualification evidence (the named suite and section) for its own scope; the [specification index](docs/spec/index.md) summarises each contract's status line. None of these SHF additions is part of published stable v1.2.0. The text and u32 documents retain some pre-merge probe wording; the merged PR and closed checkpoint establish its landed state.

In the bootstrap subset of Semantic-Language at `26cc93f59a3375a428c43ac4ab04eb9364cbec97`, `BSF-101` (text, `semantic.compiler.text/0.1`) and `BSF-103` (`u32`, `semantic.compiler.u32/0.1`) are **ADMITTED**, each through its own upstream contract at C0 `1d1e76c7`; `BSF-102` and `BSF-104` to `BSF-107` remain CANDIDATE ([bootstrap contract](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/bootstrap/contract.toml), [bootstrap subset registry](https://github.com/skulmakov-oss/Semantic-Language/blob/26cc93f59a3375a428c43ac4ab04eb9364cbec97/docs/BOOTSTRAP_SUBSET.md)). ADMITTED approves a construction for use in the compiler source `S` and in differential work; it is not a production-readiness claim and does not change the Seal state.

## Specifications and development

| Read about | Source |
| --- | --- |
| Language surface | [Foundation source profile](docs/spec/foundation_source_profile_v1.md), [syntax](docs/spec/syntax.md), [types](docs/spec/types.md), [source semantics](docs/spec/source_semantics.md) |
| Quad | [Quad Logic Frame](docs/spec/quad_logic_frame_v1.md), [quad algebra](docs/core/quad_algebra.md) |
| Artifacts and trusted execution | [SemCode](docs/spec/semcode.md), [verifier](docs/spec/verifier.md), [VM](docs/spec/vm.md) |
| Compiler foundations | [Text](docs/spec/compiler_text_v0.md), [Bytes](docs/spec/compiler_bytes_v0.md), [u32](docs/spec/compiler_u32_v0.md) |
| Host effects | [Capabilities](docs/spec/capabilities.md), [controlled application boundary](docs/spec/controlled_application_boundary_v0.md) |
| Threats and provenance | [Threat model](docs/security/threat_model_v0.md), [artifact provenance policy](docs/security/artifact_provenance_and_signing_policy_v0.md) |
| Complete contracts | [Specification index](docs/spec/index.md) |

Contributions should preserve ownership boundaries, deterministic behavior, verifier-first execution, and the distinction between implemented, qualified, and published behavior. Read [AGENTS.md](AGENTS.md), [CONSTRAINTS.md](CONSTRAINTS.md), and the [verification guide](docs/agents/VERIFICATION.md) before changing the repository. Keep each PR focused and add contract evidence for behavior changes.

## License

[Apache License 2.0](LICENSE). Copyright 2026 Said Kulmakov. See [NOTICE](NOTICE) for attribution and third-party scope.
