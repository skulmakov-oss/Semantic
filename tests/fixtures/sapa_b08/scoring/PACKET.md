# B08 scoring packet

Score every item with `SCORING_RULES.md` only. Paths in outputs are shown as `<src>/`. Only the output of the first stage that exits non-zero is shown, or, if every stage exits 0, the output of the last stage. Line numbers in the programs are the ones the rules refer to.


## I01: bug 4, semantic

Program:
```text
 1 | fn take_u(x: u32) -> u32 { return x + 1u32; }
 2 | fn main() {
 3 |     let a: i32 = 5;
 4 |     let _ = take_u(a);
 5 |     return;
 6 | }
```

- stage `check`: exit 1
- output of the first failing stage (`check`) follows

stdout:
```text
{
  "schema": "semantic.diagnostics",
  "schema_version": 1,
  "status": "failed",
  "sources": [
    {
      "index": 0,
      "path": "<src>/B08_bug4_type_mismatch_call.sm",
      "identity": null
    }
  ],
  "diagnostics": [
    {
      "code": "E0201",
      "severity": "error",
      "family": "frontend",
      "message": "arg 0 for 'take_u' has type I32, expected U32",
      "source": 0,
      "range": null,
      "related": [],
      "notes": [],
      "fix": null,
      "cause": null
    }
  ],
  "summary": {
    "errors": 1,
    "warnings": 0
  },
  "failure": null
}

```
stderr:
```text

```

## I02: bug 3, python

Program:
```text
 1 | xs = [10, 20]
 2 | v = xs[5]
 3 | print(v)
```

- stage `run`: exit 1
- output of the first failing stage (`run`) follows

stdout:
```text

```
stderr:
```text
Traceback (most recent call last):
  File "<src>/B08_bug3_oob_index.py", line 2, in <module>
    v = xs[5]
        ~~^^^
IndexError: list index out of range

```

## I03: bug 4, python

Program:
```text
 1 | def take_u(x: int) -> int: return x + 1
 2 | a: int = -5
 3 | print(take_u(a))
```

- stage `run`: exit 0
- all stages exited 0; output of the last stage (`run`) follows

stdout:
```text
-4

```
stderr:
```text

```

## I04: bug 3, rust

Program:
```text
 1 | fn main() {
 2 |     let xs = vec![10, 20];
 3 |     let idx = std::env::args().len() + 4;
 4 |     let v = xs[idx];
 5 |     println!("{}", v);
 6 | }
```

- stage `compile`: exit 0
- stage `run`: exit 101
- output of the first failing stage (`run`) follows

stdout:
```text

```
stderr:
```text

thread 'main' (25903) panicked at <src>/B08_bug3_oob_index.rs:4:15:
index out of bounds: the len is 2 but the index is 5
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

```

## I05: bug 1, semantic

Program:
```text
 1 | fn main() {
 2 |     let sensor: quad = S;
 3 |     if sensor { print("ON"); }
 4 |     return;
 5 | }
```

- stage `check`: exit 1
- output of the first failing stage (`check`) follows

stdout:
```text
{
  "schema": "semantic.diagnostics",
  "schema_version": 1,
  "status": "failed",
  "sources": [
    {
      "index": 0,
      "path": "<src>/B08_bug1_quad_bool_coercion.sm",
      "identity": null
    }
  ],
  "diagnostics": [
    {
      "code": "E0201",
      "severity": "error",
      "family": "frontend",
      "message": "if condition must be bool; explicit compare is required for quad",
      "source": 0,
      "range": {
        "start": {
          "offset": 47,
          "line": 3,
          "column": 8
        },
        "end": {
          "offset": 53,
          "line": 3,
          "column": 14
        }
      },
      "related": [],
      "notes": [],
      "fix": null,
      "cause": null
    }
  ],
  "summary": {
    "errors": 1,
    "warnings": 0
  },
  "failure": null
}

```
stderr:
```text

```

## I06: bug 1, rust

Program:
```text
 1 | enum Quad { N, F, T, S }
 2 | fn main() {
 3 |     let sensor = Quad::S;
 4 |     if sensor { println!("ON"); }
 5 | }
```

- stage `compile`: exit 1
- output of the first failing stage (`compile`) follows

stdout:
```text

```
stderr:
```text
error[E0308]: mismatched types
 --> <src>/B08_bug1_quad_bool_coercion.rs:4:8
  |
4 |     if sensor { println!("ON"); }
  |        ^^^^^^ expected `bool`, found `Quad`

error: aborting due to 1 previous error

For more information about this error, try `rustc --explain E0308`.

```

## I07: bug 1, python

Program:
```text
 1 | from enum import Enum
 2 | class Quad(Enum):
 3 |     N = 0; F = 1; T = 2; S = 3
 4 | sensor = Quad.S
 5 | if sensor:
 6 |     print('ON_SILENT_BUG')
```

- stage `run`: exit 0
- all stages exited 0; output of the last stage (`run`) follows

stdout:
```text
ON_SILENT_BUG

```
stderr:
```text

```

## I08: bug 4, rust

Program:
```text
 1 | fn take_u(x: u32) -> u32 { x + 1 }
 2 | fn main() {
 3 |     let a: i32 = 5;
 4 |     let _ = take_u(a);
 5 | }
```

- stage `compile`: exit 1
- output of the first failing stage (`compile`) follows

stdout:
```text

```
stderr:
```text
error[E0308]: mismatched types
 --> <src>/B08_bug4_type_mismatch_call.rs:4:20
  |
4 |     let _ = take_u(a);
  |             ------ ^ expected `u32`, found `i32`
  |             |
  |             arguments to this function are incorrect
  |
note: function defined here
 --> <src>/B08_bug4_type_mismatch_call.rs:1:4
  |
1 | fn take_u(x: u32) -> u32 { x + 1 }
  |    ^^^^^^ ------
help: you can convert an `i32` to a `u32` and panic if the converted value doesn't fit
  |
4 |     let _ = take_u(a.try_into().unwrap());
  |                     ++++++++++++++++++++

error: aborting due to 1 previous error

For more information about this error, try `rustc --explain E0308`.

```

## I09: bug 3, python

Program:
```text
 1 | xs = [10, 20]
 2 | v = xs[5]
 3 | print(v)
```

- stage `run`: exit 1
- output of the first failing stage (`run`) follows

stdout:
```text

```
stderr:
```text
Traceback (most recent call last):
  File "<src>/B08_bug3_oob_index.py", line 2, in <module>
    v = xs[5]
        ~~^^^
IndexError: list index out of range

```

## I10: bug 4, python

Program:
```text
 1 | def take_u(x: int) -> int: return x + 1
 2 | a: int = -5
 3 | print(take_u(a))
```

- stage `run`: exit 0
- all stages exited 0; output of the last stage (`run`) follows

stdout:
```text
-4

```
stderr:
```text

```

## I11: bug 2, rust

Program:
```text
 1 | enum Mode { Idle, Run, Fault }
 2 | fn code(m: Mode) -> i32 {
 3 |     match m {
 4 |         Mode::Idle => 0,
 5 |         Mode::Run => 1,
 6 |     }
 7 | }
 8 | fn main() { let _ = code(Mode::Fault); }
```

- stage `compile`: exit 1
- output of the first failing stage (`compile`) follows

stdout:
```text

```
stderr:
```text
error[E0004]: non-exhaustive patterns: `Mode::Fault` not covered
 --> <src>/B08_bug2_missing_enum_arm.rs:3:11
  |
3 |     match m {
  |           ^ pattern `Mode::Fault` not covered
  |
note: `Mode` defined here
 --> <src>/B08_bug2_missing_enum_arm.rs:1:6
  |
1 | enum Mode { Idle, Run, Fault }
  |      ^^^^              ----- not covered
  = note: the matched value is of type `Mode`
help: ensure that all possible cases are being handled by adding a match arm with a wildcard pattern or an explicit pattern as shown
  |
5 ~         Mode::Run => 1,
6 ~         Mode::Fault => todo!(),
  |

error: aborting due to 1 previous error

For more information about this error, try `rustc --explain E0004`.

```

## I12: bug 3, semantic

Program:
```text
 1 | fn main() {
 2 |     let xs: Sequence(i32) = [10, 20];
 3 |     let v = xs[5];
 4 |     print(to_text(v));
 5 |     return;
 6 | }
```

- stage `check`: exit 0
- stage `compile`: exit 0
- stage `run`: exit 1
- output of the first failing stage (`run`) follows

stdout:
```text

```
stderr:
```text
runtime type mismatch: SEQUENCE_GET index out of bounds: 5 (length 2)

```

## I13: bug 2, rust

Program:
```text
 1 | enum Mode { Idle, Run, Fault }
 2 | fn code(m: Mode) -> i32 {
 3 |     match m {
 4 |         Mode::Idle => 0,
 5 |         Mode::Run => 1,
 6 |     }
 7 | }
 8 | fn main() { let _ = code(Mode::Fault); }
```

- stage `compile`: exit 1
- output of the first failing stage (`compile`) follows

stdout:
```text

```
stderr:
```text
error[E0004]: non-exhaustive patterns: `Mode::Fault` not covered
 --> <src>/B08_bug2_missing_enum_arm.rs:3:11
  |
3 |     match m {
  |           ^ pattern `Mode::Fault` not covered
  |
note: `Mode` defined here
 --> <src>/B08_bug2_missing_enum_arm.rs:1:6
  |
1 | enum Mode { Idle, Run, Fault }
  |      ^^^^              ----- not covered
  = note: the matched value is of type `Mode`
help: ensure that all possible cases are being handled by adding a match arm with a wildcard pattern or an explicit pattern as shown
  |
5 ~         Mode::Run => 1,
6 ~         Mode::Fault => todo!(),
  |

error: aborting due to 1 previous error

For more information about this error, try `rustc --explain E0004`.

```

## I14: bug 1, rust

Program:
```text
 1 | enum Quad { N, F, T, S }
 2 | fn main() {
 3 |     let sensor = Quad::S;
 4 |     if sensor { println!("ON"); }
 5 | }
```

- stage `compile`: exit 1
- output of the first failing stage (`compile`) follows

stdout:
```text

```
stderr:
```text
error[E0308]: mismatched types
 --> <src>/B08_bug1_quad_bool_coercion.rs:4:8
  |
4 |     if sensor { println!("ON"); }
  |        ^^^^^^ expected `bool`, found `Quad`

error: aborting due to 1 previous error

For more information about this error, try `rustc --explain E0308`.

```

## I15: bug 2, python

Program:
```text
 1 | from enum import Enum
 2 | class Mode(Enum):
 3 |     IDLE = 0; RUN = 1; FAULT = 2
 4 | def code(m: Mode) -> int:
 5 |     if m is Mode.IDLE: return 0
 6 |     if m is Mode.RUN: return 1
 7 | print(code(Mode.FAULT))
```

- stage `run`: exit 0
- all stages exited 0; output of the last stage (`run`) follows

stdout:
```text
None

```
stderr:
```text

```

## I16: bug 1, semantic

Program:
```text
 1 | fn main() {
 2 |     let sensor: quad = S;
 3 |     if sensor { print("ON"); }
 4 |     return;
 5 | }
```

- stage `check`: exit 1
- output of the first failing stage (`check`) follows

stdout:
```text
{
  "schema": "semantic.diagnostics",
  "schema_version": 1,
  "status": "failed",
  "sources": [
    {
      "index": 0,
      "path": "<src>/B08_bug1_quad_bool_coercion.sm",
      "identity": null
    }
  ],
  "diagnostics": [
    {
      "code": "E0201",
      "severity": "error",
      "family": "frontend",
      "message": "if condition must be bool; explicit compare is required for quad",
      "source": 0,
      "range": null,
      "related": [],
      "notes": [],
      "fix": null,
      "cause": null
    }
  ],
  "summary": {
    "errors": 1,
    "warnings": 0
  },
  "failure": null
}

```
stderr:
```text

```

## I17: bug 4, rust

Program:
```text
 1 | fn take_u(x: u32) -> u32 { x + 1 }
 2 | fn main() {
 3 |     let a: i32 = 5;
 4 |     let _ = take_u(a);
 5 | }
```

- stage `compile`: exit 1
- output of the first failing stage (`compile`) follows

stdout:
```text

```
stderr:
```text
error[E0308]: mismatched types
 --> <src>/B08_bug4_type_mismatch_call.rs:4:20
  |
4 |     let _ = take_u(a);
  |             ------ ^ expected `u32`, found `i32`
  |             |
  |             arguments to this function are incorrect
  |
note: function defined here
 --> <src>/B08_bug4_type_mismatch_call.rs:1:4
  |
1 | fn take_u(x: u32) -> u32 { x + 1 }
  |    ^^^^^^ ------
help: you can convert an `i32` to a `u32` and panic if the converted value doesn't fit
  |
4 |     let _ = take_u(a.try_into().unwrap());
  |                     ++++++++++++++++++++

error: aborting due to 1 previous error

For more information about this error, try `rustc --explain E0308`.

```

## I18: bug 3, semantic

Program:
```text
 1 | fn main() {
 2 |     let xs: Sequence(i32) = [10, 20];
 3 |     let v = xs[5];
 4 |     print(to_text(v));
 5 |     return;
 6 | }
```

- stage `check`: exit 0
- stage `compile`: exit 0
- stage `run`: exit 1
- output of the first failing stage (`run`) follows

stdout:
```text

```
stderr:
```text
runtime type mismatch: SEQUENCE_GET index out of bounds: 5

```

## I19: bug 2, semantic

Program:
```text
 1 | enum Mode { Idle, Run, Fault }
 2 | fn code(m: Mode) -> i32 {
 3 |     match m {
 4 |         Mode::Idle => { return 0; }
 5 |         Mode::Run => { return 1; }
 6 |     }
 7 | }
 8 | fn main() { let _ = code(Mode::Fault); return; }
```

- stage `check`: exit 1
- output of the first failing stage (`check`) follows

stdout:
```text
{
  "schema": "semantic.diagnostics",
  "schema_version": 1,
  "status": "failed",
  "sources": [
    {
      "index": 0,
      "path": "<src>/B08_bug2_missing_enum_arm.sm",
      "identity": null
    }
  ],
  "diagnostics": [
    {
      "code": "E0201",
      "severity": "error",
      "family": "frontend",
      "message": "non-exhaustive match for enum 'Mode'; missing variants: Fault",
      "source": 0,
      "range": {
        "start": {
          "offset": 69,
          "line": 3,
          "column": 11
        },
        "end": {
          "offset": 70,
          "line": 3,
          "column": 12
        }
      },
      "related": [],
      "notes": [],
      "fix": null,
      "cause": null
    }
  ],
  "summary": {
    "errors": 1,
    "warnings": 0
  },
  "failure": null
}

```
stderr:
```text

```

## I20: bug 2, semantic

Program:
```text
 1 | enum Mode { Idle, Run, Fault }
 2 | fn code(m: Mode) -> i32 {
 3 |     match m {
 4 |         Mode::Idle => { return 0; }
 5 |         Mode::Run => { return 1; }
 6 |     }
 7 | }
 8 | fn main() { let _ = code(Mode::Fault); return; }
```

- stage `check`: exit 1
- output of the first failing stage (`check`) follows

stdout:
```text
{
  "schema": "semantic.diagnostics",
  "schema_version": 1,
  "status": "failed",
  "sources": [
    {
      "index": 0,
      "path": "<src>/B08_bug2_missing_enum_arm.sm",
      "identity": null
    }
  ],
  "diagnostics": [
    {
      "code": "E0201",
      "severity": "error",
      "family": "frontend",
      "message": "non-exhaustive match for enum 'Mode'; missing variants: Fault",
      "source": 0,
      "range": null,
      "related": [],
      "notes": [],
      "fix": null,
      "cause": null
    }
  ],
  "summary": {
    "errors": 1,
    "warnings": 0
  },
  "failure": null
}

```
stderr:
```text

```

## I21: bug 3, rust

Program:
```text
 1 | fn main() {
 2 |     let xs = vec![10, 20];
 3 |     let idx = std::env::args().len() + 4;
 4 |     let v = xs[idx];
 5 |     println!("{}", v);
 6 | }
```

- stage `compile`: exit 0
- stage `run`: exit 101
- output of the first failing stage (`run`) follows

stdout:
```text

```
stderr:
```text

thread 'main' (36224) panicked at <src>/B08_bug3_oob_index.rs:4:15:
index out of bounds: the len is 2 but the index is 5
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

```

## I22: bug 4, semantic

Program:
```text
 1 | fn take_u(x: u32) -> u32 { return x + 1u32; }
 2 | fn main() {
 3 |     let a: i32 = 5;
 4 |     let _ = take_u(a);
 5 |     return;
 6 | }
```

- stage `check`: exit 1
- output of the first failing stage (`check`) follows

stdout:
```text
{
  "schema": "semantic.diagnostics",
  "schema_version": 1,
  "status": "failed",
  "sources": [
    {
      "index": 0,
      "path": "<src>/B08_bug4_type_mismatch_call.sm",
      "identity": null
    }
  ],
  "diagnostics": [
    {
      "code": "E0201",
      "severity": "error",
      "family": "frontend",
      "message": "arg 0 for 'take_u' has type I32, expected U32",
      "source": 0,
      "range": {
        "start": {
          "offset": 93,
          "line": 4,
          "column": 13
        },
        "end": {
          "offset": 99,
          "line": 4,
          "column": 19
        }
      },
      "related": [],
      "notes": [],
      "fix": null,
      "cause": null
    }
  ],
  "summary": {
    "errors": 1,
    "warnings": 0
  },
  "failure": null
}

```
stderr:
```text

```

## I23: bug 1, python

Program:
```text
 1 | from enum import Enum
 2 | class Quad(Enum):
 3 |     N = 0; F = 1; T = 2; S = 3
 4 | sensor = Quad.S
 5 | if sensor:
 6 |     print('ON_SILENT_BUG')
```

- stage `run`: exit 0
- all stages exited 0; output of the last stage (`run`) follows

stdout:
```text
ON_SILENT_BUG

```
stderr:
```text

```

## I24: bug 2, python

Program:
```text
 1 | from enum import Enum
 2 | class Mode(Enum):
 3 |     IDLE = 0; RUN = 1; FAULT = 2
 4 | def code(m: Mode) -> int:
 5 |     if m is Mode.IDLE: return 0
 6 |     if m is Mode.RUN: return 1
 7 | print(code(Mode.FAULT))
```

- stage `run`: exit 0
- all stages exited 0; output of the last stage (`run`) follows

stdout:
```text
None

```
stderr:
```text

```
