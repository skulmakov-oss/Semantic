# Semantic Project Model v0

Status: SSF-05 candidate contract; not a Stable release claim
Contract: `semantic.foundation.project/0.1`

## Canonical layout

```text
project-root/
  semantic.toml
  src/
    main.sm
    lib.sm        # optional module source; not a second entrypoint
  examples/       # explicit runnable programs
  tests/          # standalone test programs
```

`semantic.toml` is the only canonical Project Model v0 manifest. The older
`Semantic.package` form remains a compatibility input and the SSF-06 local
package baseline; when both files exist, `semantic.toml` wins.

The minimal manifest is:

```toml
[package]
name = "hello"

[project]
entry = "src/main.sm"
```

`[project].entry` defaults to `src/main.sm`. It must be a relative path inside
the project root. Absolute paths, `..`, missing entries, unknown sections, and
unknown fields are rejected deterministically. `[package].version` is accepted
as descriptive compatibility metadata and does not grant capabilities or
change verifier admission.

### Optional `[profile]` (SEP-W5 M2, explicit per-package opt-in)

    [profile]
    opt = "O1"                    # "O0" | "O1"
    cost_model = "calibrated-v3"  # "legacy-v1" | "calibrated-v2" | "calibrated-v3" | "calibrated-v4-effects"

- Both keys are optional strings. Unknown keys or values and duplicate keys are manifest
  errors. There are no keys for envelopes, quotas, capabilities or trust.
- Precedence: CLI flag (`--opt-level`, `--cost-model`) > `[profile]` > default (`O0`,
  `legacy-v1`). Only project-root inputs (`smc compile|run <dir>`) read the table.
- Admission is unchanged. `calibrated-v2`/`calibrated-v3`/`calibrated-v4-effects` still require
  `--envelope trusted-compiler`, whichever source selected them. A profile cannot select an
  envelope.
- Identity: when the table is present, the companion provenance records `profile` (`id`
  `<opt>+<cost_model>`, with the source of each part). `smc run-smc` applies the recorded cost
  model when no `--cost-model` is given, refuses a conflicting one, and refuses a
  profile-bearing provenance whose `artifact_hash` is not the declared artifact.
- No table means no change: artifact bytes, provenance and Steps are identical to pre-M2.
  Rollback is removing the table.


## Source and discovery rules

- The manifest directory is the project root.
- The entry's parent directory is its module root. `src/lib.sm`, when present,
  is an importable module source; it is not discovered as another executable.
- `examples/**/*.sm` are explicit programs and run only when named by path.
- `smc test <project-root>` discovers regular `tests/**/*.sm` files,
  recursively, in normalized relative-path order. Each file is a standalone
  program with `fn main()`, compiled, verified, and executed under the `pure`
  application profile. Empty test sets fail explicitly.
- Discovered test source paths must be valid UTF-8 relative to the project
  root; a non-UTF-8 path is rejected deterministically at discovery, before
  sorting. Ordering is computed from the exact UTF-8 relative path, never from
  a lossy Unicode conversion, so distinct non-UTF-8 paths can never be
  conflated into the same sort position.
- Symbolic-link/reparse discovery paths and paths resolving outside the project
  root are rejected. Filesystem enumeration order is never observable.
- A direct `.sm` input remains the single-file form and needs no manifest.

## Command agreement

```text
smc check <file.sm|project-root>
smc compile <file.sm|project-root> -o <artifact.smc>
smc verify <artifact.smc|project-root>
smc run <file.sm|project-root>
smc test <project-root>
```

Project-root `check`, `compile`, `verify`, and `run` resolve the same canonical
entry and executable module bundle. Project-root `verify` compiles the resolved
source in memory and performs verifier admission without persisting or running
the artifact. `test` uses the separate bounded discovery rule above.

## Identity boundary

`[package].name` is a descriptive project identifier, not trust. The existing
`smc hash-smc <project-root>` output is the reproducible content identity of the
resolved source/module graph and selected compiler options. `smc verify`
records the SemCode header epoch/revision, which is the currently admitted
artifact-format/toolchain compatibility identity. Manifest spelling, package
names, and hashes do not grant capabilities and cannot override verification.

Project Model v0 makes no signing, cryptographic provenance, registry identity,
or source-compatibility promise. SSF-10 owns those contracts.

## Manual cold-start flow

Create the three required files shown above, put this in `src/main.sm`:

```semantic
fn main() {
    assert(true);
    return;
}
```

Then run:

```text
smc check .
smc compile . -o app.smc
smc verify .
smc verify app.smc
smc run .
smc test .
```

For the last command, add `tests/smoke.sm` containing the same program. From a
repository checkout, use `cargo run --bin smc --` before each argument list.

## SSF-06 entry boundary

SSF-06 may add only reproducible local path dependencies, deterministic graph
ordering/cycle rejection, package hashes, capability-request inventory, and a
minimal provenance/lock record if evidence requires it. Registry access,
remote solving, build/install hooks, implicit capability propagation, and a
broad workspace model remain excluded.
