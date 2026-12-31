# Getting Started

Status: current-main onboarding guide for the public toolchain surface
(SSF-11 / #1582 external onboarding path)

## Purpose

This guide is the shortest honest route from a fresh clone to:

- building the public `smc` CLI;
- checking, compiling, verifying and running a minimal program;
- inspecting and hashing the verified `.smc` artifact;
- running the canonical examples and the SSF-11 application corpus;
- using a project root and a local package;
- running a capability-controlled file transform;
- understanding failures, compatibility and release status.

You do not need any knowledge that lives outside this repository. The POSIX
commands that this page had at commit `396a0a0c` were executed on Linux during
the SSF-11 cold-start rehearsal (`reports/ssf11_cold_start_rehearsal.md`).
Later additions to this page, and the PowerShell form in section 6, were not
part of that rehearsal.

> **Release status.** Current `main` is **not** a published stable release.
> This guide builds `main` from source; landed work there is not
> release-promised. The published stable line is `v1.2.0` (Stable Foundation,
> commit `89641da8`, unsigned Windows x64 assets, explicit limits; see
> `reports/semantic_stable_foundation_final_verdict.md`). The latest upstream
> prerelease is Semantic `v1.3.5-beta` (published 2026-12-09, commit
> `f9db74b6`). The latest Semantic-Dist prerelease is `v1.3.0-rc.2`, an
> unsigned Windows x64 developer preview pinned to upstream `98f9db19`.
> Neither is a stable promotion. `docs/version_map.md` gives the
> exact identities, and `docs/roadmap/public_status_model.md` defines the
> status terms.

## Prerequisites

| Requirement | Why | Check |
|---|---|---|
| Git | clone | `git --version` |
| `rustup` | the repository pins its toolchain in `rust-toolchain.toml` (Rust `1.97.1`, with `rustfmt` and `clippy`); `rustup` installs it automatically on first `cargo` use | `rustup --version` |
| C toolchain/linker | ordinary Rust linking | Linux/macOS: `cc --version`; Windows (MSVC Build Tools): `cl` from a Developer prompt |
| **Linux:** OpenBLAS development library | the workspace links `-lopenblas` through a Hub dependency (BLAS is enabled on Linux and macOS, not Windows); without it the `smc` link step fails with `unable to find library -lopenblas` | Debian/Ubuntu: `sudo apt-get install -y libopenblas-dev` (rehearsed) |
| **macOS:** OpenBLAS | same link requirement as Linux | `brew install openblas`; if the linker still cannot find it, `export LIBRARY_PATH="$(brew --prefix openblas)/lib:$LIBRARY_PATH"`. Not yet rehearsed on macOS. |

Run all commands from the repository root. The one exception is the file
transform in section 6, which runs inside the `sandbox/` scratch directory
that it creates there.

## 1. Clone and build

```bash
git clone https://github.com/skulmakov-oss/Semantic.git
cd Semantic
cargo --version            # triggers the pinned 1.97.1 toolchain install
rustc -Vv
cargo build --bin smc
```

The binary is `target/debug/smc` (`target\debug\smc.exe` on Windows).
`cargo run --bin smc -- <args>` is equivalent. The examples below use
`cargo run --bin smc --`, which behaves the same in every shell; the one
step that creates files (section 6) gives both POSIX and PowerShell forms.

```bash
cargo run --bin smc -- --help
cargo run --bin smc -- version
```

## 2. Minimal program: check, compile, verify, run

The minimal program already exists at
`examples/qualification/ssf11/f01_minimal/main.sm`:

```semantic
fn main() {
    assert(1 + 1 == 2);
    return;
}
```

```bash
cargo run --bin smc -- check examples/qualification/ssf11/f01_minimal/main.sm
cargo run --bin smc -- compile examples/qualification/ssf11/f01_minimal/main.sm -o minimal.smc
cargo run --bin smc -- verify minimal.smc
cargo run --bin smc -- run-smc minimal.smc
```

Expected:

- `check` prints `smc check passed: 0 warning(s), 0 scheduled law(s)`;
- `compile` writes `minimal.smc` and reports its size;
- `verify` prints `verified 'minimal.smc' (1 function(s), header=SEMCOD22, epoch=0.23)`;
- `run-smc` re-verifies the artifact, executes it and exits `0` silently.
  A failing `assert` exits non-zero with `assertion failed`.

`SEMCOD22` (revision 23) is the header floor: every artifact the current
compiler emits carries at least that header. A program that uses a newer feature gets the lowest header that
covers it, so the header depends on the program and on the `smc` build. On
current `main`, a program that uses `u8` arithmetic, for example, verifies as
`header=SEMCOD31, epoch=0.32`. A verifier rejects headers it does not support
(`docs/spec/semcode.md`); `docs/version_map.md` lists the header magics defined
at each named release line.

Compiling is **not** verification. `run-smc` always passes the artifact
through the verifier before execution; an inadmissible artifact never runs.
`smc run <file.sm>` is the source workflow command. It compiles, verifies and
executes in one step.

To write your own file, create `program.sm` with the content above in any
editor and use the same commands.

## 3. Inspect and hash the artifact

```bash
cargo run --bin smc -- artifact inspect minimal.smc
cargo run --bin smc -- artifact hash minimal.smc
cargo run --bin smc -- disasm minimal.smc
```

`artifact inspect` reports the SemCode header, capabilities, functions, ADT
descriptors, verifier admission and `Signing State: unsigned`. `artifact
hash` prints `sha256:<64 hex>`. Artifacts are unsigned by design (SSF-10).
The digest is an identity, not a trust signature.

## 4. Canonical examples

```bash
cargo run --bin smc -- run examples/canonical/cli_batch_core/src/main.sm
cargo run --bin smc -- run examples/canonical/match_control_flow/src/main.sm
```

What each example proves, its profile, maturity and command:
`docs/examples_index.md`.

## 5. Project root and local package

A project root is a directory with `semantic.toml`
(`docs/spec/project_model_v0.md`):

```bash
cargo run --bin smc -- check examples/qualification/ssf11/f06_project
cargo run --bin smc -- run examples/qualification/ssf11/f06_project
cargo run --bin smc -- test examples/qualification/ssf11/f06_project
```

`smc test` prints `ok tests/double.sm` and `test result: ok. 1 passed`.

A local package graph uses `Semantic.package` with an explicit relative
dependency (`docs/spec/package_baseline_v0.md`):

```bash
cargo run --bin smc -- run examples/qualification/ssf11/f06_packages/app
cargo run --bin smc -- package inspect examples/qualification/ssf11/f06_packages/app
```

`package inspect` prints the deterministic
`semantic.foundation.package.provenance/0.1` record. It is read-only. There
is no registry, network fetch or implicit dependency search.

## 6. Controlled file transform (capabilities)

Host effects exist only through an explicit profile and root
(`docs/spec/controlled_application_boundary_v0.md`). Every file argument after
`--` is resolved inside the `--root` directory, not the current directory, and
absolute paths, parent traversal and symlinks are denied.

This step is the one place in this guide that does not run from the
repository root. Start at the repository root; the commands create a scratch
directory `sandbox/` there, write `sandbox/input.txt` with exactly the six bytes
`hello` and a line feed (hex `68 65 6c 6c 6f 0a`), change into `sandbox/`, run
the program with `--root .` (the scratch directory itself), and return. This
is the form recorded as step 16 of the SSF-11 rehearsal; the corpus runs the
same profile, `--root .` and file arguments with a temporary scratch directory
as the working directory and the entry path resolved from the repository root.

POSIX shells (bash, zsh):

```bash
mkdir -p sandbox && printf 'hello\n' > sandbox/input.txt
cd sandbox
cargo run --bin smc -- run ../examples/qualification/ssf11/f08_file_transform/main.sm \
  --profile cli-file-transform --root . -- input.txt output.txt
cat output.txt            # transformed:hello
cd ..
```

PowerShell (Windows):

```powershell
New-Item -ItemType Directory -Force sandbox | Out-Null
[System.IO.File]::WriteAllText("$PWD/sandbox/input.txt", "hello`n")
Set-Location sandbox
cargo run --bin smc -- run ../examples/qualification/ssf11/f08_file_transform/main.sm `
  --profile cli-file-transform --root . -- input.txt output.txt
Get-Content output.txt    # transformed:hello
Set-Location ..
```

The PowerShell `WriteAllText` call writes the same six bytes (UTF-8 without a
byte-order mark).

stdout carries the program's own output (`transform complete`). stderr carries
one `semantic.foundation.application.audit/0.1` line per capability decision.
Try `--profile cli-read-only` (write denied, `MissingCapability`) or the output
path `../escaped.txt` (denied: parent traversal). Nothing is written in either
case.

On Linux, current `main` gives file authority only on 64-bit x86_64 and
aarch64. There it resolves every application path with the kernel `openat2`
call beneath the root directory, with no fallback: it needs Linux 5.6 or later
and a syscall policy that permits `openat2`. On any other Linux target the
application root is not admitted (`application root has no qualified Linux
openat2 ABI on this target`). File effects are also admitted only when the root directory is on
a filesystem in the allowlist: the EXT family (one kernel magic shared by
ext2, ext3 and ext4) or tmpfs. Execution evidence covers ext4 and tmpfs only;
ext2 and ext3 are not claimed as qualified. On any other filesystem, including
overlayfs, 9p (WSL drvfs), NFS, SMB/CIFS and FUSE, every path inspection,
read, write and create fails closed with an explicit diagnostic, while
programs that use no file capability still run. A `sandbox/` inside a
container's overlay filesystem is therefore denied. This is implemented
policy that `docs/spec/controlled_application_boundary_v0.md` marks as a
candidate pending owner acceptance. The October 2026 rehearsal predates it.

## 7. The SSF-11 application corpus

`examples/qualification/ssf11/corpus.json` indexes 31 cases across the twelve
#1582 families: 14 positive, 16 negative and 1 historical. The 30 positive and
negative cases each carry command steps with an exact expected observable
result; the historical case (F12, retired native UI) has none. The family-by-family explanation is
`docs/roadmap/stable_foundation/ssf11_application_onboarding_matrix.md`.

```bash
cargo test --test ssf11_canonical_applications
cargo test --test ssf11_onboarding_docs
cargo test --test canonical_examples
```

On Linux, `ssf11_canonical_applications` runs the F08 cases in a scratch root
under the system temporary directory (Rust `std::env::temp_dir()`, which
honours `TMPDIR`), wherever the repository itself is checked out. That
directory must be on a supported filesystem (ext4 or tmpfs); on overlayfs or
9p, for example, the F08 file steps fail closed.

Deterministic failures you can reproduce by hand. The two `run` commands for
`f10_runtime_failure` are source-workflow shortcuts, recorded as steps 18 and 19
of the SSF-11 rehearsal; the corpus itself runs those cases as `compile`, then
`verify`, then `run-smc` (see the F10 row in `docs/examples_index.md`).

```bash
cargo run --bin smc -- verify examples/qualification/ssf11/f09_verifier_rejection/unsupported_header.smc
#   verify error [UnsupportedVersion] ...   (exit 1; the artifact never runs)
cargo run --bin smc -- run examples/qualification/ssf11/f10_runtime_failure/division_by_zero.sm
#   runtime trap: DivisionByZero
cargo run --bin smc -- run examples/qualification/ssf11/f10_runtime_failure/step_quota.sm
#   quota exceeded: Steps limit=100000 used=100001
```

The step-quota case as the corpus runs it (expected exits 0, 0 and 1):

```bash
cargo run --bin smc -- compile examples/qualification/ssf11/f10_runtime_failure/step_quota.sm -o f10_quota.smc
cargo run --bin smc -- verify f10_quota.smc
cargo run --bin smc -- run-smc f10_quota.smc
#   quota exceeded: Steps limit=100000 used=100001
```

## 8. Diagnostics

```bash
cargo run --bin smc -- check examples/qualification/ssf11/f02_quad_bare_condition/main.sm --format json
cargo run --bin smc -- explain E0201
```

`--format json` emits the versioned `semantic.diagnostics` v1 schema
(`docs/spec/diagnostics_machine_schema_v1.md`). Compare diagnostics by `code`,
not by message wording.

## 9. Compatibility and migration

- Policy: `docs/roadmap/compatibility_statement.md`. Verifier admission
  comes first: an artifact that `sm-verify` rejects is `Incompatible`, whatever
  its header. For example, a `SEMCODE0` to `SEMCOD21` artifact that contains the
  ADT opcodes `MAKE_ADT`, `ADT_TAG` or `ADT_GET` is rejected with
  `AdtRequiresDescriptorHeader`; recompile it with the current toolchain. An
  admitted artifact with an older header is `Deprecated`; an unknown header is
  rejected. The current compiler emits at least `SEMCOD22` (revision 23), and
  feature-dependent headers above that floor follow `docs/spec/semcode.md`; on
  current `main` the newest is `SEMCOD31`
  (`docs/spec/compiler_int_widths_rev32_v0.md`).
- Artifacts: check a compiled `.smc` file with `smc verify`, which decodes the
  header and runs verifier admission without executing anything. For example,
  `cargo run --bin smc -- verify examples/qualification/ssf11/f09_verifier_rejection/unsupported_header.smc`
  is expected to exit 1 with `[UnsupportedVersion]` (section 7).
- Source and projects: `migrate check` inspects a source file or a project
  directory (manifest format, source admission, deprecation markers) and never
  writes, for example
  `cargo run --bin smc -- migrate check examples/qualification/ssf11/f06_project --json`.
  It does not decode SemCode or check verifier admission, so it is not an
  artifact check: given an artifact such as `unsupported_header.smc`, it reads
  no header and can report `Compatible` with exit 0. For a completed migration
  report, the CLI treats `Incompatible` and `Unsupported` as failures. Invalid
  arguments, missing paths and inspection errors can also cause exit 1 before a
  report is produced.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `unable to find library -lopenblas` | Linux or macOS without OpenBLAS (see Prerequisites) | Linux: `sudo apt-get install -y libopenblas-dev`; macOS: `brew install openblas` (see Prerequisites) |
| `cargo` downloads a toolchain on first use | `rust-toolchain.toml` pins `1.97.1` | expected; let it finish |
| `capability ... denied ... MissingCapability` | the profile does not grant that effect (`pure` grants none) | pick the profile the program needs; see `docs/spec/controlled_application_boundary_v0.md` |
| `path must be relative and must not contain parent traversal` | an application path escaped `--root` | keep file arguments inside the root |
| `recursive executable generic expansion through '...' is not supported` | `compile` monomorphises generic functions, but not recursive generic templates | use a non-recursive generic or a concrete function; see the F05 rows in `docs/examples_index.md` |
| `quota exceeded: Steps ...` | the default execution envelope bounds work deterministically | expected for unbounded loops; `examples/benchmarks/snake_learning.sm` fails closed under `smc run` by design |
| `verify error [...]` | the artifact is malformed or from an incompatible SemCode revision | recompile with the current `smc`; see the compatibility statement |
| `"\n"` in a string literal prints a backslash and `n` | string literals have no escape processing in the current contract | write literal text; tracked as an SSF-01 return in the SSF-11 matrix |

## Where to go next

| Topic | Owner |
|---|---|
| Language tour | `docs/LANGUAGE.md`, `docs/spec/source_semantics.md` |
| Semantic by example | `docs/examples_index.md` |
| Standard library | `docs/spec/foundation_stdlib_v0.md` |
| CLI | `docs/spec/cli.md` |
| Diagnostics | `docs/spec/diagnostics.md` |
| Verifier / runtime | `docs/spec/verifier.md`, `docs/spec/runtime.md`, `docs/spec/quotas.md` |
| Release status | `docs/roadmap/public_status_model.md`, `docs/status/feature_maturity_matrix.md` |

## Boundary reminder

`examples/canonical/boundary_alias_import/` shows a real current limit
(top-level alias import on the executable path), not a supported workflow.
The F07 corpus case marks serialization as a boundary.

On current `main`, generic functions are monomorphised at compile time (corpus
case `ssf11.f05.generic_helper_executable`), and recursive generic expansion is
rejected at compile time. Contracts on `main` describe further generic and
trait features, each with its own exclusions (the W2 and W3 contracts are
marked candidate; the W4 contract has no status line):

- `docs/spec/language_w2_traits_dispatch_v0.md`: static trait-method dispatch,
  including type parameters bounded as `T: Trait`, which are monomorphised.
  It lists trait objects and dynamic dispatch, associated types, generic impls
  and default method bodies as not yet supported.
- `docs/spec/language_w3_control_v0.md`: `x.m(a, ..)` method-call syntax (a call
  `x.m(a, ..)` means `m(x, a, ..)`); the W2 contract records that this syntax
  reaches its impl methods since SEP-W3.
- `docs/spec/language_w3_generic_bodies_v0.md`: the `T: Eq` bound.
- `docs/spec/language_w4_generics_v0.md`: generic records and enums; generic
  `impl` blocks and trait bounds on type parameters of records and enums are
  outside that wave.

The commit that added these contracts (`0f5228e4`) is not an ancestor of the
`v1.2.0`, `v1.3.0-rc.2` or `v1.3.5-beta` tag commits listed in
`docs/version_map.md`.
