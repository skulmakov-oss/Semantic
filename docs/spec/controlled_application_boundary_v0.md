# Controlled Application Boundary v0

Status: Foundation candidate; not Published Stable

Contract ID: `semantic.foundation.application/0.1`

This contract admits a small, verifier-first host boundary for ordinary
command-line and file-transform programs. It does not grant ambient host
access. Source syntax requests an operation, the SemCode header declares the
required bit, the verifier admits the artifact, the runtime manifest grants or
denies the exact capability, and only then may the host adapter act.

## Capability catalog

| Capability ID | Source builtin | Input | Result | Class |
|---|---|---|---|---|
| `args.read` | `args_read(index)` | `u32` | `text` | captured observation |
| `stdin.read_text` | `stdin_read_text()` | none | `text` | captured observation |
| `stdout.write` | `stdout_write(text)` | `text` | `unit` | host write |
| `stderr.write` | `stderr_write(text)` | `text` | `unit` | host write |
| `path.inspect` | `path_inspect(path)` | relative `text` | `bool` | captured observation |
| `fs.read` | `fs_read_text(path)` | relative `text` | UTF-8 `text` | captured observation |
| `fs.write` | `fs_write_text(path, text)` | relative `text`, UTF-8 `text` | `unit` | host write |
| `time.duration` | `time_duration_ms()` | explicit injected value | `u32` milliseconds | captured observation |

The dotted names are capability identities. Foundation Source 1.2 remains
flat and Rust-like, so they are not source namespaces.

Every source builtin identifier in the capability catalog is reserved for the
application boundary. A function declaration using one of these identifiers is
rejected before lowering, so an ordinary local call cannot acquire host
authority through a name collision.

## Profiles

| Profile | Grants |
|---|---|
| `Pure` | none of the application capabilities |
| `CliReadOnly` | args, stdin, stdout, stderr, path inspection, file read, explicit duration |
| `CliFileTransform` | `CliReadOnly` plus file write |
| `UiBounded` | controlled observation plus explicit duration; catalogued only, not a CLI execution mode |

Profiles build a deny-by-default `CapabilityManifest`. A program request,
SemCode capability bit, package declaration, or UI intent is never a grant.

## Path and write policy

- Every filesystem path is relative to one canonical root supplied by the
  caller.
- Absolute paths, parent traversal, root/prefix components, symlinks, Windows
  reparse points, and resolved root escape are denied.
- Read targets must already exist. Write parents must already exist and resolve
  inside the root.
- File reads and writes require a regular non-reparse file with exactly one
  hard link, verified on the same opened handle used for data access. Even
  multiple names wholly inside the root are rejected; the adapter cannot prove
  that every name of a multiply linked object is inside the authorized root.
  Existing files are not truncated until handle admission succeeds; absent
  files are created exclusively. Windows alternate data streams are denied.
  A file write is not atomic (B3-03, existing behaviour stated, not
  changed): if writing fails after handle admission (for example a full
  disk, a quota or a file-size limit), an exclusively created file may remain
  empty or partially written, and an existing file may remain truncated or
  partially written. The adapter does not remove or restore the entry by
  name afterwards, because a name-based cleanup could remove or replace an
  unrelated entry that was raced in. Publish-on-success creation and atomic
  replacement change crash, inode and metadata semantics and are a separate
  proposal (ADR-GM15-01), not part of this policy.
- `path.inspect` observes name existence, not file-content admission. A true
  result does not authorize a subsequent read or write.
- Linux x86-64 and AArch64 candidate policy: the caller authorizes a directory
  object at host construction. The adapter captures that object using a
  non-following directory descriptor; later pathname replacement does not
  transfer authority to another directory. Every application path lookup uses
  kernel `openat2` relative to the captured descriptor, with beneath-root,
  no-symlink, no-magic-link and no-mount-crossing resolution. Existing files
  are inspected without data access and the identity (device, inode) of the
  actual data handle must match the inspected object. Exclusive creation is
  also root-relative. Kernel rejection or unavailable `openat2` (requires
  Linux 5.6 or later and permitting syscall policy) fails closed; there is no
  weaker path-based fallback. Root admission also rejects symlink ancestors.
  These stricter restrictions are proposed for independent review and OWNER
  acceptance; they can reject previously admitted symlink-containing root
  paths or subordinate mounts.
  Linux filesystem-semantics admission (GM-13/C13R candidate): descriptor
  authority is claimed only when the admitted root descriptor's `fstatfs` type
  is the EXT family magic (shared by ext2, ext3 and ext4; only ext4 has
  execution evidence, and ext2/ext3 are not claimed as qualified) or tmpfs.
  xfs, btrfs, f2fs and every other type are denied pending evidence. The
  magic number selects a supported kernel filesystem driver; it does not by
  itself prove object stability, and the guarantee holds only under trusted
  native kernel syscall semantics. Translated syscall layers (for example
  PRoot or user-mode emulation) are not qualified and are not detected; a
  hostile host is outside the threat model. Network, translated and stacked
  filesystems (9p/WSL drvfs, NFS, SMB/CIFS, FUSE, overlayfs) and any unknown
  type can bind descriptors to pathnames, so for such a root every path
  inspection, read, write and create fails closed as a host fault with an
  explicit diagnostic; programs that use no file capability still run. An
  error reading the filesystem type fails admission and is reported as itself
  rather than as a link denial. The allowlist and this scoping require OWNER
  acceptance (ADR-GM13-01/02).
- Windows x86-64 candidate policy: admit a local fixed or removable drive
  directory object by opening each root component without following reparse
  points. For every application lookup, open literal single components via
  `NtCreateFile` relative to the preceding directory handle, with
  `OBJ_DONT_REPARSE` and `FILE_OPEN_REPARSE_POINT`; reject reparse metadata on
  the returned handle. Root and intermediate directory handles exclude
  `FILE_SHARE_DELETE`; an open data file retains the root and intermediate
  handles until the operation is complete. Data handles also exclude shared
  writes and deletes. File admission and link-count checks use the very handle
  used for data access, before truncation. An absent leaf is created with
  `FILE_CREATE` only after a not-found result; collisions and all other errors
  fail closed. No absolute-path retry is used. UNC, network and drive-relative
  roots, alternate streams, and trailing dot/space components are denied.
  These stricter compatibility and concurrency restrictions require independent
  review and OWNER acceptance. macOS retains the existing final-component
  protection and needs equivalent descriptor-relative work.
- Implementation limitation (open security work): this does not freeze the
  namespace or establish an OS sandbox against a hostile host process.
  Moving an already admitted root object preserves its authority; moving an
  admitted descendant or creating another hard link after handle admission,
  concurrent changes to file contents, and raced-in device objects are not
  fully contained on all supported filesystems. On Windows, handle-relative
  resolution and sharing restrictions block the tested root and intermediate
  rename scenarios, but do not establish containment against arbitrary host
  processes, drivers, mutable reparse metadata or concurrent hard-link
  creation. On macOS ancestor-directory and root pathname replacement remain
  uncontained. This is not an exemption
  from the root-escape prohibition. Do not represent the adapter as a
  hostile-host sandbox. Native qualification is required for each platform.
- Text observations and writes are limited to 16 MiB per call. Path inputs are
  limited to 4096 UTF-8 bytes.
- At least one host-bound observation must be captured before any stdout,
  stderr, or filesystem write.
- Network, child process, ambient environment, wall-clock, and unrestricted
  filesystem operations are absent.

## Determinism, replay, and audit

Args, stdin, path results, file contents, and duration are host-bound
observations. A replay implementation must supply their captured values in the
same call order. `time.duration` never reads wall-clock time; the CLI exposes it
only through `--duration-ms`.

The CLI emits ordered audit records for admitted and denied operations under
`semantic.foundation.application.audit/0.1`. Records contain sequence,
capability ID, byte length, and deterministic path/payload hashes. Raw paths,
arguments, stdin, file contents, and output payloads are not written to the
audit stream. A denied operation has `decision=deny`, no payload hashes, and is
also returned as a structured runtime or ABI error. Records for any preceding
admitted operations are still emitted.

Application-controlled `stderr_write` payload and the CLI's own audit records
share process stderr, so untrusted application text is never written raw.
Every physical line the application writes to stderr is prefixed with
`application| ` and always newline-terminated, regardless of whether the
application's own text ended in a newline. Audit records always start with
`schema=` and are never prefixed that way. This keeps the two evidence
classes unambiguous even if application text embeds newlines or literally
contains audit-schema-looking text, and prevents an unterminated application
write from concatenating onto a following audit line.

## CLI contour

The existing one-argument `smc run <input>` behavior remains the controlled
observation path. Explicit application execution uses:

```text
smc run <input.sm|project-root> \
  --profile <pure|cli-read-only|cli-file-transform> \
  --root <directory> \
  [--duration-ms <u32>] \
  [-- <application-args...>]
```

`examples/qualification/ssf04_file_transform.sm` is the canonical
args -> read -> transform -> write flow.

## Authority and exclusions

`HostCallId`, `CapabilityKind`, SemCode capability bits, verifier admission,
VM capability checks, and `ApplicationHostAbi` are the authority chain.
`PrometheusHostAbi` v1 is unchanged. `print(text)` remains the separate
controlled-observation operation and is not an alias for `stdout.write`.

This phase adds no UI behavior, network/process/environment access, package
grant semantics, Stable promotion, or release publication.
