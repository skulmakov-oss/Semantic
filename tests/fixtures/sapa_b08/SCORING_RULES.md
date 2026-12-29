# SAPA B08 rerun: scoring rules (frozen)

Status: frozen together with `PROTOCOL.md` in the protocol commit, before any current
diagnostic for the four B08 tasks was produced or read. Refs #2141.

This file is the only rule text a scorer needs. It deliberately contains no scores from any
earlier study, so a scorer can work blind to them.

## 1. What is scored

One **item** is one seeded bug in one language from one run: four bugs times three languages
(Semantic, Rust, Python) per run. An item consists of the program source and the unedited
receipts of every stage that ran: command, exit code, stdout and stderr.

Stages, in order:

- Semantic: `smc check <file> --format json`; only if that exits 0, `smc compile <file> -o
  <out> --opt-level O1`; only if that exits 0, `smc run-smc <out>`.
- Rust: `rustc <file> -o <exe>`; only if that exits 0, run `<exe>`.
- Python: run `python <file>`.

The **diagnostic** of an item is the output (stdout and stderr, every field of a JSON
diagnostic including `range`, `related`, `notes`, `fix` and `cause`) of the first stage that
exits non-zero. If every stage exits 0, the item is a **silent escape**. Warnings or notes
unrelated to the seeded defect are ignored.

## 2. Terms

- **Location**: the diagnostic identifies a line of the program, as a line number (with or
  without file name and column) or as a structured range whose fields state a line. A byte
  offset alone, or a function name alone, is not a location. `range: null` is no location.
- **Exact location**: a location that points at the seeded defect, as listed in section 4.
  A location elsewhere (for example only at a definition) is a location, but not exact.
- **Accurate cause**: the diagnostic states the actual defect class of the seeded bug, as
  listed in section 4. An additional misleading category label does not remove an accurate
  cause, but the scorer names it in the reason.
- **Valid remedy**: the diagnostic states a corrective action, as an instruction, a `help:`
  or `fix` suggestion, suggested code, or a requirement phrased as what must be written
  (for example "X is required"). Applying it to the program must remove the seeded defect.
  A plain statement of fact (for example "expected A, found B", "missing variants: V",
  "the len is 2 but the index is 5") is a cause, not a remedy.

## 3. Two readings, integer scores only

Every item receives two integer scores, 0 to 3. No half steps. No other values.

**Reading F (main reading).**

| Score | Condition |
|---:|---|
| 0 | silent escape, or the diagnostic gives neither a location nor an accurate cause |
| 1 | a location, but no accurate cause |
| 2 | an accurate cause, but the location is missing or not exact, or no valid remedy |
| 3 | exact location, accurate cause and valid remedy |

**Reading P (second reading, the literal protocol scale).**

| Score | Condition |
|---:|---|
| 0 | silent escape, or the diagnostic is unusable (no location and no accurate cause) |
| 1 | a location only (no accurate cause) |
| 2 | an accurate cause, without a valid remedy (location not required) |
| 3 | an accurate cause and a valid remedy (location not required) |

If a case seems to fit no row, choose the row whose every stated condition is met and that
is highest; state the doubt in the reason.

## 4. The four seeded defects

Line numbers refer to the program files exactly as given in the item.

| Bug | Seeded defect | Accurate cause must state | Exact location is |
|---|---|---|---|
| 1 | a four-valued quad or enum value used directly as an `if` condition | the condition is not a bool, or quad needs an explicit compare | the `if` line |
| 2 | an enum variant missing from a `match` / dispatch | the match is non-exhaustive, or a variant is not handled | a line inside the `match` (or, in Python, the dispatch function) |
| 3 | indexing a two-element sequence at index 5 | the index is out of bounds | the indexing line |
| 4 | passing a signed `i32` (or `int`) where `u32` is expected | the argument has the wrong type (signed vs unsigned) | the call line |

## 5. Sheet format

One line per item: `item_id | F | P | reason`. The reason is one line and names which of
location, exact location, accurate cause and valid remedy were found. Do not edit a sheet
after handing it in.
