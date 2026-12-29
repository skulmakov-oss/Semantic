import hashlib
import json
import re
import statistics
import subprocess
import time
from pathlib import Path

BASE = Path(r"D:\Semantic_Research\SAPA_DAIX_20261210")
SMC = BASE / r"workspace\cargo-target\release\smc.exe"
BENCH_DIR = BASE / r"results\probes\daix"
BUILD_DIR = BASE / r"workspace\daix_build"
PURE_ROOT = BASE / r"workspace\pure_root"
RAW_OUT = BASE / r"results\raw\daix_benchmarks.json"

BENCH_DIR.mkdir(parents=True, exist_ok=True)
BUILD_DIR.mkdir(parents=True, exist_ok=True)
PURE_ROOT.mkdir(parents=True, exist_ok=True)

# Pre-registered deterministic tokenizer for domain vs plumbing analysis
TOKEN_RE = re.compile(r'"[^"]*"|\b[A-Za-z_][A-Za-z0-9_]*\b|\d+(?:\.\d+)?(?:u32|i32|f64|fx)?|==|!=|<=|>=|&&|\|\||->|\|>|::|[{}()\[\].,;:+\-*/%<>!=]')
PLUMBING_KW = {
    "fn", "let", "mut", "const", "return", "pub", "struct", "enum", "record", "impl", "trait",
    "def", "class", "import", "from", "use", "mod", "match", "if", "else", "for", "in", "while",
    "loop", "break", "continue", "self", "Self", "None", "Some", "Ok", "Err", "Option", "Result",
    "Sequence", "Map", "Closure", "Vec", "BTreeMap", "HashMap", "String", "str", "i32", "u32",
    "bool", "text", "quad", "dataclass", "frozen", "typing", "Tuple", "List", "Dict", "Optional",
    "derive", "Debug", "Clone", "Copy", "PartialEq", "Eq", "PartialOrd", "Ord", "Hash",
    "as", "ref", "move", "where", "with", "assert", "print", "println", "format", "to_text",
    "to_string", "into", "iter", "collect", "unwrap", "expect", "len", "push", "pop",
    "map_empty", "map_get", "map_set", "map_contains", "map_len", "map_keys",
}


def code_metrics(src: str):
    lines = src.splitlines()
    sloc = sum(1 for l in lines if l.strip() and not l.strip().startswith(("//", "#")))
    toks = TOKEN_RE.findall(src)
    punct = sum(1 for t in toks if re.fullmatch(r'[{}()\[\].,;:]|::', t))
    plumb = sum(1 for t in toks if t in PLUMBING_KW) + punct
    domain = len(toks) - plumb
    return {
        "loc": len(lines),
        "sloc": sloc,
        "tokens_total": len(toks),
        "tokens_plumbing": plumb,
        "tokens_domain": domain,
        "domain_ratio": round(domain / max(1, len(toks)), 3),
    }


def run_timed(cmd, n=5):
    times = []
    last = None
    for _ in range(n):
        t0 = time.perf_counter()
        p = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
        dt = (time.perf_counter() - t0) * 1000.0
        times.append(round(dt, 3))
        last = p
    return {
        "exit": last.returncode,
        "stdout": last.stdout,
        "stderr": last.stderr,
        "n": n,
        "median_ms": round(statistics.median(times), 3),
        "min_ms": min(times),
        "max_ms": max(times),
        "all_ms": times,
    }


def parse_sm_metrics(stderr_text):
    for line in stderr_text.splitlines():
        line = line.strip()
        if line.startswith("{") and '"semantic.run.metrics/0.1"' in line:
            try:
                return json.loads(line)
            except Exception:
                return None
    return None


# ===========================================================================
# WORKLOAD DEFINITIONS (B01 - B06 + B07 change request)
# ===========================================================================
WORKLOADS = {}

# --- B01: Ordinary Data Processing (200 synthetic deterministic readings: sum, min, max, over-threshold count) ---
WORKLOADS["B01"] = {
    "title": "Ordinary data processing (200 deterministic readings summary)",
    "expected_stdout": "B01:n=200,sum=9900,min=0,max=99,over80=40",
    "semantic": """fn main() {
    let n: i32 = 200;
    let mut sum: i32 = 0;
    let mut mn: i32 = 999999;
    let mut mx: i32 = -999999;
    let mut over80: i32 = 0;
    for i in 0..n {
        let v: i32 = (i * 37 + 13) % 100;
        sum = sum + v;
        if v < mn { mn = v; }
        if v > mx { mx = v; }
        if v >= 80 { over80 = over80 + 1; }
    }
    assert(sum == 9900 && mn == 0 && mx == 99 && over80 == 40);
    print("B01:n=" + to_text(n) + ",sum=" + to_text(sum) + ",min=" + to_text(mn) + ",max=" + to_text(mx) + ",over80=" + to_text(over80));
    return;
}
""",
    "rust": """fn main() {
    let n: i32 = 200;
    let mut sum: i32 = 0;
    let mut mn: i32 = 999999;
    let mut mx: i32 = -999999;
    let mut over80: i32 = 0;
    for i in 0..n {
        let v: i32 = (i * 37 + 13) % 100;
        sum = sum.wrapping_add(v);
        if v < mn { mn = v; }
        if v > mx { mx = v; }
        if v >= 80 { over80 += 1; }
    }
    assert!(sum == 9900 && mn == 0 && mx == 99 && over80 == 40);
    println!("B01:n={},sum={},min={},max={},over80={}", n, sum, mn, mx, over80);
}
""",
    "python": """def main() -> None:
    n = 200
    vals = [(i * 37 + 13) % 100 for i in range(n)]
    s, mn, mx, over80 = sum(vals), min(vals), max(vals), sum(1 for v in vals if v >= 80)
    assert s == 9900 and mn == 0 and mx == 99 and over80 == 40
    print(f"B01:n={n},sum={s},min={mn},max={mx},over80={over80}")

if __name__ == "__main__":
    main()
""",
}

# --- B02: Parsing & Validation with Structured Errors ---
WORKLOADS["B02"] = {
    "title": "Parsing and validation of key=u32 config entries with structured errors",
    "expected_stdout": "B02:ok=2,err_no_eq=1,err_empty_k=1,err_bad_num=1,err_range=1,err_dup=1",
    "semantic": """record Entry { key: text, val: u32 }

fn parse_u32_strict(s: text) -> Option(u32) {
    let n = text_len(s);
    if n == 0u32 { return Option::None; }
    let mut acc: u32 = 0u32;
    let mut i: u32 = 0u32;
    while i < n {
        match text_byte_at(s, i) {
            Option::Some(b) => {
                if b < 48u32 || b > 57u32 { return Option::None; }
                let d = b - 48u32;
                if acc > 429496729u32 { return Option::None; }
                acc = acc * 10u32 + d;
            }
            Option::None => { return Option::None; }
        }
        i = i + 1u32;
    }
    return Option::Some(acc);
}

fn parse_line(line: text) -> Result(Entry, text) {
    match text_find(line, "=") {
        Option::None => { return Result::Err("no_eq"); }
        Option::Some(pos) => {
            if pos == 0u32 { return Result::Err("empty_key"); }
            let k = match text_slice(line, 0u32, pos) { Option::Some(x) => { x } Option::None => { "" } };
            let v_txt = match text_slice(line, pos + 1u32, text_len(line)) { Option::Some(x) => { x } Option::None => { "" } };
            match parse_u32_strict(v_txt) {
                Option::None => { return Result::Err("bad_num"); }
                Option::Some(v) => {
                    if v > 1000u32 { return Result::Err("out_of_range"); }
                    return Result::Ok(Entry { key: k, val: v });
                }
                _ => { return Result::Err("bad_num"); }
            }
        }
        _ => { return Result::Err("no_eq"); }
    }
}

fn main() {
    let lines: Sequence(text) = [
        "rate=250",
        "badline",
        "=10",
        "rate=abc",
        "limit=5000",
        "rate=300",
        "gain=42",
    ];
    let mut seen: Map(text, u32) = map_empty();
    let mut ok: i32 = 0;
    let mut e_eq: i32 = 0;
    let mut e_k: i32 = 0;
    let mut e_num: i32 = 0;
    let mut e_rng: i32 = 0;
    let mut e_dup: i32 = 0;

    for ln in lines {
        match parse_line(ln) {
            Result::Ok(ent) => {
                if map_contains(seen, ent.key) {
                    e_dup = e_dup + 1;
                } else {
                    seen = map_set(seen, ent.key, ent.val);
                    ok = ok + 1;
                }
            }
            Result::Err(code) => {
                if code == "no_eq" { e_eq = e_eq + 1; }
                else if code == "empty_key" { e_k = e_k + 1; }
                else if code == "bad_num" { e_num = e_num + 1; }
                else if code == "out_of_range" { e_rng = e_rng + 1; }
            }
        }
    }
    assert(ok == 2 && e_eq == 1 && e_k == 1 && e_num == 1 && e_rng == 1 && e_dup == 1);
    print("B02:ok=" + to_text(ok) + ",err_no_eq=" + to_text(e_eq) + ",err_empty_k=" + to_text(e_k)
        + ",err_bad_num=" + to_text(e_num) + ",err_range=" + to_text(e_rng) + ",err_dup=" + to_text(e_dup));
    return;
}
""",
    "rust": """use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
struct Entry { key: String, val: u32 }

fn parse_line(line: &str) -> Result<Entry, &'static str> {
    let pos = line.find('=').ok_or("no_eq")?;
    if pos == 0 { return Err("empty_key"); }
    let k = &line[..pos];
    let v_str = &line[pos + 1..];
    if v_str.is_empty() || !v_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("bad_num");
    }
    let v: u32 = v_str.parse().map_err(|_| "bad_num")?;
    if v > 1000 { return Err("out_of_range"); }
    Ok(Entry { key: k.to_string(), val: v })
}

fn main() {
    let lines = ["rate=250", "badline", "=10", "rate=abc", "limit=5000", "rate=300", "gain=42"];
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    let (mut ok, mut e_eq, mut e_k, mut e_num, mut e_rng, mut e_dup) = (0, 0, 0, 0, 0, 0);
    for ln in lines {
        match parse_line(ln) {
            Ok(ent) => {
                if seen.contains_key(&ent.key) { e_dup += 1; }
                else { seen.insert(ent.key, ent.val); ok += 1; }
            }
            Err("no_eq") => e_eq += 1,
            Err("empty_key") => e_k += 1,
            Err("bad_num") => e_num += 1,
            Err("out_of_range") => e_rng += 1,
            Err(_) => {}
        }
    }
    assert_eq!((ok, e_eq, e_k, e_num, e_rng, e_dup), (2, 1, 1, 1, 1, 1));
    println!("B02:ok={},err_no_eq={},err_empty_k={},err_bad_num={},err_range={},err_dup={}",
        ok, e_eq, e_k, e_num, e_rng, e_dup);
}
""",
    "python": """from dataclasses import dataclass
from typing import Dict, Tuple, Union

@dataclass(frozen=True)
class Entry:
    key: str
    val: int

def parse_line(line: str) -> Tuple[bool, Union[Entry, str]]:
    if "=" not in line:
        return False, "no_eq"
    pos = line.index("=")
    if pos == 0:
        return False, "empty_key"
    k, v_str = line[:pos], line[pos + 1:]
    if not v_str or not (v_str.isascii() and v_str.isdigit()):
        return False, "bad_num"
    v = int(v_str)
    if v < 0 or v > 1000:
        return False, "out_of_range"
    return True, Entry(k, v)

def main() -> None:
    lines = ["rate=250", "badline", "=10", "rate=abc", "limit=5000", "rate=300", "gain=42"]
    seen: Dict[str, int] = {}
    counts = {"ok": 0, "no_eq": 0, "empty_key": 0, "bad_num": 0, "out_of_range": 0, "dup": 0}
    for ln in lines:
        good, payload = parse_line(ln)
        if good:
            assert isinstance(payload, Entry)
            if payload.key in seen:
                counts["dup"] += 1
            else:
                seen[payload.key] = payload.val
                counts["ok"] += 1
        else:
            counts[str(payload)] += 1
    assert counts == {"ok": 2, "no_eq": 1, "empty_key": 1, "bad_num": 1, "out_of_range": 1, "dup": 1}
    print(f"B02:ok={counts['ok']},err_no_eq={counts['no_eq']},err_empty_k={counts['empty_key']},"
          f"err_bad_num={counts['bad_num']},err_range={counts['out_of_range']},err_dup={counts['dup']}")

if __name__ == "__main__":
    main()
""",
}

# --- B03: State Machine & Simulated Industrial Interlock (Quad safety invariants; no actuators) ---
WORKLOADS["B03"] = {
    "title": "State machine and simulated industrial interlock (quad safety)",
    "expected_stdout": "B03:s1=ARMED,s2=RUNNING,s3=TRIPPED_CONFLICT,s4=LOCKOUT_UNKNOWN,s5=IDLE",
    "semantic": """enum MachineState { Idle, Armed, Running, TrippedConflict, LockoutUnknown }
record InterlockInput { cmd: text, door_closed: quad, pressure_ok: quad, e_stop: quad }

fn state_name(s: MachineState) -> text {
    match s {
        MachineState::Idle => { return "IDLE"; }
        MachineState::Armed => { return "ARMED"; }
        MachineState::Running => { return "RUNNING"; }
        MachineState::TrippedConflict => { return "TRIPPED_CONFLICT"; }
        MachineState::LockoutUnknown => { return "LOCKOUT_UNKNOWN"; }
        _ => { return "UNKNOWN"; }
    }
}

fn step(st: MachineState, inp: InterlockInput) -> MachineState {
    // Conflict on ANY safety sensor immediately trips to TrippedConflict (never ignored!)
    if inp.door_closed == S || inp.pressure_ok == S || inp.e_stop == S {
        return MachineState::TrippedConflict;
    }
    // Active E-stop forces Idle unless conflict already tripped
    if inp.e_stop == T {
        return MachineState::Idle;
    }
    // Unknown on any safety sensor blocks Armed/Running and enters LockoutUnknown
    if inp.door_closed == N || inp.pressure_ok == N || inp.e_stop == N {
        if inp.cmd == "reset" { return MachineState::Idle; }
        return MachineState::LockoutUnknown;
    }
    let all_safe = (inp.door_closed == T) && (inp.pressure_ok == T) && (inp.e_stop == F);
    match st {
        MachineState::Idle => {
            if inp.cmd == "arm" && all_safe { return MachineState::Armed; }
            return MachineState::Idle;
        }
        MachineState::Armed => {
            if inp.cmd == "start" && all_safe { return MachineState::Running; }
            if inp.cmd == "reset" { return MachineState::Idle; }
            return MachineState::Armed;
        }
        MachineState::Running => {
            if !all_safe || inp.cmd == "stop" { return MachineState::Idle; }
            return MachineState::Running;
        }
        MachineState::TrippedConflict => {
            if inp.cmd == "reset" && all_safe { return MachineState::Idle; }
            return MachineState::TrippedConflict;
        }
        MachineState::LockoutUnknown => {
            if inp.cmd == "reset" && all_safe { return MachineState::Idle; }
            return MachineState::LockoutUnknown;
        }
        _ => { return MachineState::Idle; }
    }
}

fn main() {
    let s0 = MachineState::Idle;
    let s1 = step(s0, InterlockInput { cmd: "arm", door_closed: T, pressure_ok: T, e_stop: F });
    let s2 = step(s1, InterlockInput { cmd: "start", door_closed: T, pressure_ok: T, e_stop: F });
    let s3 = step(s2, InterlockInput { cmd: "tick", door_closed: S, pressure_ok: T, e_stop: F });
    let s4 = step(s3, InterlockInput { cmd: "start", door_closed: N, pressure_ok: T, e_stop: F });
    let s5 = step(s4, InterlockInput { cmd: "reset", door_closed: T, pressure_ok: T, e_stop: F });
    assert(state_name(s1) == "ARMED" && state_name(s2) == "RUNNING");
    assert(state_name(s3) == "TRIPPED_CONFLICT" && state_name(s4) == "LOCKOUT_UNKNOWN" && state_name(s5) == "IDLE");
    print("B03:s1=" + state_name(s1) + ",s2=" + state_name(s2) + ",s3=" + state_name(s3)
        + ",s4=" + state_name(s4) + ",s5=" + state_name(s5));
    return;
}
""",
    "rust": """#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quad { N, F, T, S }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MachineState { Idle, Armed, Running, TrippedConflict, LockoutUnknown }

struct InterlockInput<'a> { cmd: &'a str, door_closed: Quad, pressure_ok: Quad, e_stop: Quad }

fn state_name(s: MachineState) -> &'static str {
    match s {
        MachineState::Idle => "IDLE",
        MachineState::Armed => "ARMED",
        MachineState::Running => "RUNNING",
        MachineState::TrippedConflict => "TRIPPED_CONFLICT",
        MachineState::LockoutUnknown => "LOCKOUT_UNKNOWN",
    }
}

fn step(st: MachineState, inp: InterlockInput<'_>) -> MachineState {
    if inp.door_closed == Quad::S || inp.pressure_ok == Quad::S || inp.e_stop == Quad::S {
        return MachineState::TrippedConflict;
    }
    if inp.e_stop == Quad::T { return MachineState::Idle; }
    if inp.door_closed == Quad::N || inp.pressure_ok == Quad::N || inp.e_stop == Quad::N {
        return if inp.cmd == "reset" { MachineState::Idle } else { MachineState::LockoutUnknown };
    }
    let all_safe = inp.door_closed == Quad::T && inp.pressure_ok == Quad::T && inp.e_stop == Quad::F;
    match st {
        MachineState::Idle => if inp.cmd == "arm" && all_safe { MachineState::Armed } else { MachineState::Idle },
        MachineState::Armed => if inp.cmd == "start" && all_safe { MachineState::Running } else if inp.cmd == "reset" { MachineState::Idle } else { MachineState::Armed },
        MachineState::Running => if !all_safe || inp.cmd == "stop" { MachineState::Idle } else { MachineState::Running },
        MachineState::TrippedConflict => if inp.cmd == "reset" && all_safe { MachineState::Idle } else { MachineState::TrippedConflict },
        MachineState::LockoutUnknown => if inp.cmd == "reset" && all_safe { MachineState::Idle } else { MachineState::LockoutUnknown },
    }
}

fn main() {
    let s1 = step(MachineState::Idle, InterlockInput { cmd: "arm", door_closed: Quad::T, pressure_ok: Quad::T, e_stop: Quad::F });
    let s2 = step(s1, InterlockInput { cmd: "start", door_closed: Quad::T, pressure_ok: Quad::T, e_stop: Quad::F });
    let s3 = step(s2, InterlockInput { cmd: "tick", door_closed: Quad::S, pressure_ok: Quad::T, e_stop: Quad::F });
    let s4 = step(s3, InterlockInput { cmd: "start", door_closed: Quad::N, pressure_ok: Quad::T, e_stop: Quad::F });
    let s5 = step(s4, InterlockInput { cmd: "reset", door_closed: Quad::T, pressure_ok: Quad::T, e_stop: Quad::F });
    assert_eq!((s1, s2, s3, s4, s5), (MachineState::Armed, MachineState::Running, MachineState::TrippedConflict, MachineState::LockoutUnknown, MachineState::Idle));
    println!("B03:s1={},s2={},s3={},s4={},s5={}", state_name(s1), state_name(s2), state_name(s3), state_name(s4), state_name(s5));
}
""",
    "python": """from dataclasses import dataclass
from enum import Enum

class Quad(Enum):
    N = 0; F = 1; T = 2; S = 3

class MachineState(Enum):
    IDLE = "IDLE"
    ARMED = "ARMED"
    RUNNING = "RUNNING"
    TRIPPED_CONFLICT = "TRIPPED_CONFLICT"
    LOCKOUT_UNKNOWN = "LOCKOUT_UNKNOWN"

@dataclass(frozen=True)
class InterlockInput:
    cmd: str
    door_closed: Quad
    pressure_ok: Quad
    e_stop: Quad

def step(st: MachineState, inp: InterlockInput) -> MachineState:
    if Quad.S in (inp.door_closed, inp.pressure_ok, inp.e_stop):
        return MachineState.TRIPPED_CONFLICT
    if inp.e_stop is Quad.T:
        return MachineState.IDLE
    if Quad.N in (inp.door_closed, inp.pressure_ok, inp.e_stop):
        return MachineState.IDLE if inp.cmd == "reset" else MachineState.LOCKOUT_UNKNOWN
    all_safe = (inp.door_closed is Quad.T and inp.pressure_ok is Quad.T and inp.e_stop is Quad.F)
    if st is MachineState.IDLE:
        return MachineState.ARMED if (inp.cmd == "arm" and all_safe) else MachineState.IDLE
    if st is MachineState.ARMED:
        if inp.cmd == "start" and all_safe: return MachineState.RUNNING
        if inp.cmd == "reset": return MachineState.IDLE
        return MachineState.ARMED
    if st is MachineState.RUNNING:
        return MachineState.IDLE if (not all_safe or inp.cmd == "stop") else MachineState.RUNNING
    return MachineState.IDLE if (inp.cmd == "reset" and all_safe) else st

def main() -> None:
    s1 = step(MachineState.IDLE, InterlockInput("arm", Quad.T, Quad.T, Quad.F))
    s2 = step(s1, InterlockInput("start", Quad.T, Quad.T, Quad.F))
    s3 = step(s2, InterlockInput("tick", Quad.S, Quad.T, Quad.F))
    s4 = step(s3, InterlockInput("start", Quad.N, Quad.T, Quad.F))
    s5 = step(s4, InterlockInput("reset", Quad.T, Quad.T, Quad.F))
    assert (s1, s2, s3, s4, s5) == (MachineState.ARMED, MachineState.RUNNING, MachineState.TRIPPED_CONFLICT, MachineState.LOCKOUT_UNKNOWN, MachineState.IDLE)
    print(f"B03:s1={s1.value},s2={s2.value},s3={s3.value},s4={s4.value},s5={s5.value}")

if __name__ == "__main__":
    main()
""",
}

# --- B04: Generic Relation Algorithms (polymorphic dedup, union, filter via 1-param generics + closures) ---
WORKLOADS["B04"] = {
    "title": "Generic relation algorithms (polymorphic dedup, union, filter)",
    "expected_stdout": "B04:i32_u=5,txt_u=4,edge_f=2",
    "semantic": """record Edge { src: text, dst: text, weight: i32 }

fn empty_like<T>(xs: Sequence(T)) -> Sequence(T) {
    let _ = xs;
    return [];
}

fn contains_by<T>(xs: Sequence(T), v: T, eq: Closure((T, T) -> bool)) -> bool {
    for x in xs { if eq((x, v)) { return true; } }
    return false;
}

fn union_unique<T>(a: Sequence(T), b: Sequence(T), eq: Closure((T, T) -> bool)) -> Sequence(T) {
    let mut out = empty_like(a);
    for x in a {
        if !contains_by(out, x, eq) { out = push(out, x); }
    }
    for y in b {
        if !contains_by(out, y, eq) { out = push(out, y); }
    }
    return out;
}

fn filter_by<T>(xs: Sequence(T), pred: Closure(T -> bool)) -> Sequence(T) {
    let mut out = empty_like(xs);
    for x in xs {
        if pred(x) { out = push(out, x); }
    }
    return out;
}

fn main() {
    let eq_i: Closure((i32, i32) -> bool) = (p => { let (a, b) = p; a == b });
    let eq_t: Closure((text, text) -> bool) = (p => { let (a, b) = p; a == b });
    let heavy: Closure(Edge -> bool) = (e => e.weight >= 5);

    let iu = union_unique([1, 2, 3, 2], [3, 4, 5], eq_i);
    let tu = union_unique(["a", "b", "a"], ["b", "c", "d"], eq_t);
    let edges: Sequence(Edge) = [
        Edge { src: "A", dst: "B", weight: 10 },
        Edge { src: "B", dst: "C", weight: 2 },
        Edge { src: "C", dst: "D", weight: 7 },
    ];
    let fe = filter_by(edges, heavy);
    assert(len(iu) == 5 && len(tu) == 4 && len(fe) == 2);
    print("B04:i32_u=" + to_text(len(iu)) + ",txt_u=" + to_text(len(tu)) + ",edge_f=" + to_text(len(fe)));
    return;
}
""",
    "rust": """#[derive(Debug, Clone, PartialEq, Eq)]
struct Edge { src: &'static str, dst: &'static str, weight: i32 }

fn union_unique<T: Clone, F: Fn(&T, &T) -> bool>(a: &[T], b: &[T], eq: F) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for x in a.iter().chain(b.iter()) {
        if !out.iter().any(|y| eq(y, x)) { out.push(x.clone()); }
    }
    out
}

fn filter_by<T: Clone, F: Fn(&T) -> bool>(xs: &[T], pred: F) -> Vec<T> {
    xs.iter().filter(|x| pred(x)).cloned().collect()
}

fn main() {
    let iu = union_unique(&[1, 2, 3, 2], &[3, 4, 5], |a, b| a == b);
    let tu = union_unique(&["a", "b", "a"], &["b", "c", "d"], |a, b| a == b);
    let edges = [
        Edge { src: "A", dst: "B", weight: 10 },
        Edge { src: "B", dst: "C", weight: 2 },
        Edge { src: "C", dst: "D", weight: 7 },
    ];
    let fe = filter_by(&edges, |e| e.weight >= 5);
    assert_eq!((iu.len(), tu.len(), fe.len()), (5, 4, 2));
    println!("B04:i32_u={},txt_u={},edge_f={}", iu.len(), tu.len(), fe.len());
}
""",
    "python": """from dataclasses import dataclass
from typing import Callable, List, Sequence, TypeVar

T = TypeVar("T")

@dataclass(frozen=True)
class Edge:
    src: str
    dst: str
    weight: int

def union_unique(a: Sequence[T], b: Sequence[T], eq: Callable[[T, T], bool]) -> List[T]:
    out: List[T] = []
    for x in list(a) + list(b):
        if not any(eq(y, x) for y in out):
            out.append(x)
    return out

def filter_by(xs: Sequence[T], pred: Callable[[T], bool]) -> List[T]:
    return [x for x in xs if pred(x)]

def main() -> None:
    iu = union_unique([1, 2, 3, 2], [3, 4, 5], lambda a, b: a == b)
    tu = union_unique(["a", "b", "a"], ["b", "c", "d"], lambda a, b: a == b)
    edges = [Edge("A", "B", 10), Edge("B", "C", 2), Edge("C", "D", 7)]
    fe = filter_by(edges, lambda e: e.weight >= 5)
    assert (len(iu), len(tu), len(fe)) == (5, 4, 2)
    print(f"B04:i32_u={len(iu)},txt_u={len(tu)},edge_f={len(fe)}")

if __name__ == "__main__":
    main()
""",
}

# --- B05: Finite Logic & Contradiction (Belnap Q4 + LP paraconsistent non-explosion + order invariance) ---
WORKLOADS["B05"] = {
    "title": "Finite logic and paraconsistent contradiction handling",
    "expected_stdout": "B05:p=S,q=F,inv=true,lp_explodes=false",
    "semantic": """fn merge_all(xs: Sequence(quad)) -> quad {
    let mut acc: quad = N;
    for x in xs { acc = acc || x; }
    return acc;
}
fn lp_des(q: quad) -> bool = q == T || q == S;
fn main() {
    let p1 = merge_all([T, F, T]);
    let p2 = merge_all([F, T, F]);
    let q = merge_all([F]);
    let inv = p1 == p2 && p1 == S;
    // LP paraconsistent check: p=S, qtruth_not(p)=S are both designated, yet q=F is not designated
    let lp_explodes = !(lp_des(p1) && lp_des(qtruth_not(p1)) && !lp_des(q));
    assert(inv && !lp_explodes && q == F);
    print("B05:p=" + to_text(p1) + ",q=" + to_text(q) + ",inv=" + to_text(inv) + ",lp_explodes=" + to_text(lp_explodes));
    return;
}
""",
    "rust": """#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Quad(u8); // bit1=T, bit0=F: N=0, F=1, T=2, S=3
impl Quad {
    const N: Quad = Quad(0); const F: Quad = Quad(1); const T: Quad = Quad(2); const S: Quad = Quad(3);
    fn k_join(self, rhs: Quad) -> Quad { Quad(self.0 | rhs.0) }
    fn t_not(self) -> Quad { Quad(((self.0 & 1) << 1) | ((self.0 >> 1) & 1)) }
    fn lp_des(self) -> bool { self == Quad::T || self == Quad::S }
    fn name(self) -> &'static str { match self.0 { 0=>"N", 1=>"F", 2=>"T", _=>"S" } }
}
fn merge_all(xs: &[Quad]) -> Quad { xs.iter().copied().fold(Quad::N, Quad::k_join) }
fn main() {
    let p1 = merge_all(&[Quad::T, Quad::F, Quad::T]);
    let p2 = merge_all(&[Quad::F, Quad::T, Quad::F]);
    let q = merge_all(&[Quad::F]);
    let inv = p1 == p2 && p1 == Quad::S;
    let lp_explodes = !(p1.lp_des() && p1.t_not().lp_des() && !q.lp_des());
    assert!(inv && !lp_explodes && q == Quad::F);
    println!("B05:p={},q={},inv={},lp_explodes={}", p1.name(), q.name(), inv, lp_explodes);
}
""",
    "python": """from enum import IntEnum

class Quad(IntEnum):
    N = 0; F = 1; T = 2; S = 3
    def k_join(self, other: "Quad") -> "Quad": return Quad(int(self) | int(other))
    def t_not(self) -> "Quad": return Quad(((int(self) & 1) << 1) | ((int(self) >> 1) & 1))
    def lp_des(self) -> bool: return self in (Quad.T, Quad.S)

def merge_all(xs: list[Quad]) -> Quad:
    acc = Quad.N
    for x in xs: acc = acc.k_join(x)
    return acc

def main() -> None:
    p1 = merge_all([Quad.T, Quad.F, Quad.T])
    p2 = merge_all([Quad.F, Quad.T, Quad.F])
    q = merge_all([Quad.F])
    inv = (p1 == p2 == Quad.S)
    lp_explodes = not (p1.lp_des() and p1.t_not().lp_des() and not q.lp_des())
    assert inv and not lp_explodes and q == Quad.F
    print(f"B05:p={p1.name},q={q.name},inv={str(inv).lower()},lp_explodes={str(lp_explodes).lower()}")

if __name__ == "__main__":
    main()
""",
}

# --- B06: Composed Meaning Workload (A08 equivalent across Semantic, Rust, Python) ---
WORKLOADS["B06"] = {
    "title": "Composed meaning workload (A08: contexts, conflict, provenance, intent equivalence)",
    "expected_stdout": "B06:safe=HALT_CONFLICT,maint=STOP,p2=RUN,eq_safe=true,eq_aud=false",
    "semantic": """record CK { ent: text, ctx: text }
record Obs { ent: text, ctx: text, src: text, q: quad, hi: bool }
record St { q: quad, cnt: i32, hi: bool }

fn agg(xs: Sequence(Obs)) -> Map(CK, St) {
    let mut m: Map(CK, St) = map_empty();
    let empty_st = St { q: N, cnt: 0, hi: true };
    for o in xs {
        let k = CK { ent: o.ent, ctx: o.ctx };
        let c = map_get(m, k, empty_st);
        m = map_set(m, k, St { q: c.q || o.q, cnt: c.cnt + 1, hi: c.hi && o.hi });
    }
    return m;
}

fn interp(m: Map(CK, St), ent: text, ctx: text, intent: text) -> text {
    let empty_st = St { q: N, cnt: 0, hi: true };
    let st = map_get(m, CK { ent, ctx }, empty_st);
    if intent == "safety" {
        match st.q {
            T => { return "RUN"; } F => { return "STOP"; }
            N => { return "HOLD"; } S => { return "HALT_CONFLICT"; }
            _ => { return "HOLD"; }
        }
    }
    return to_text(st.q) + "|" + to_text(st.cnt) + "|" + to_text(st.hi);
}

fn main() {
    let m1 = agg([
        Obs { ent: "P1", ctx: "norm", src: "S1", q: T, hi: true },
        Obs { ent: "P1", ctx: "norm", src: "S2", q: F, hi: true },
        Obs { ent: "P1", ctx: "maint", src: "SL", q: F, hi: true },
        Obs { ent: "P2", ctx: "norm", src: "S3", q: T, hi: true },
    ]);
    let m2 = agg([Obs { ent: "P2", ctx: "norm", src: "S9", q: T, hi: false }]);
    let s_p1 = interp(m1, "P1", "norm", "safety");
    let s_m1 = interp(m1, "P1", "maint", "safety");
    let s_p2 = interp(m1, "P2", "norm", "safety");
    let eq_safe = interp(m1, "P2", "norm", "safety") == interp(m2, "P2", "norm", "safety");
    let eq_aud = interp(m1, "P2", "norm", "audit") == interp(m2, "P2", "norm", "audit");
    assert(s_p1 == "HALT_CONFLICT" && s_m1 == "STOP" && s_p2 == "RUN" && eq_safe && !eq_aud);
    print("B06:safe=" + s_p1 + ",maint=" + s_m1 + ",p2=" + s_p2 + ",eq_safe=" + to_text(eq_safe) + ",eq_aud=" + to_text(eq_aud));
    return;
}
""",
    "rust": """use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Quad(u8);
impl Quad {
    const N: Quad = Quad(0); const F: Quad = Quad(1); const T: Quad = Quad(2); const S: Quad = Quad(3);
    fn k_join(self, rhs: Quad) -> Quad { Quad(self.0 | rhs.0) }
    fn name(self) -> &'static str { match self.0 { 0=>"N", 1=>"F", 2=>"T", _=>"S" } }
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CK { ent: &'static str, ctx: &'static str }
struct Obs { ent: &'static str, ctx: &'static str, _src: &'static str, q: Quad, hi: bool }
#[derive(Clone, Copy)]
struct St { q: Quad, cnt: i32, hi: bool }

fn agg(xs: &[Obs]) -> BTreeMap<CK, St> {
    let mut m: BTreeMap<CK, St> = BTreeMap::new();
    for o in xs {
        let k = CK { ent: o.ent, ctx: o.ctx };
        let c = m.get(&k).copied().unwrap_or(St { q: Quad::N, cnt: 0, hi: true });
        m.insert(k, St { q: c.q.k_join(o.q), cnt: c.cnt + 1, hi: c.hi && o.hi });
    }
    m
}

fn interp(m: &BTreeMap<CK, St>, ent: &'static str, ctx: &'static str, intent: &str) -> String {
    let st = m.get(&CK { ent, ctx }).copied().unwrap_or(St { q: Quad::N, cnt: 0, hi: true });
    if intent == "safety" {
        return match st.q {
            Quad::T => "RUN", Quad::F => "STOP", Quad::N => "HOLD", _ => "HALT_CONFLICT"
        }.to_string();
    }
    format!("{}|{}|{}", st.q.name(), st.cnt, st.hi)
}

fn main() {
    let m1 = agg(&[
        Obs { ent: "P1", ctx: "norm", _src: "S1", q: Quad::T, hi: true },
        Obs { ent: "P1", ctx: "norm", _src: "S2", q: Quad::F, hi: true },
        Obs { ent: "P1", ctx: "maint", _src: "SL", q: Quad::F, hi: true },
        Obs { ent: "P2", ctx: "norm", _src: "S3", q: Quad::T, hi: true },
    ]);
    let m2 = agg(&[Obs { ent: "P2", ctx: "norm", _src: "S9", q: Quad::T, hi: false }]);
    let s_p1 = interp(&m1, "P1", "norm", "safety");
    let s_m1 = interp(&m1, "P1", "maint", "safety");
    let s_p2 = interp(&m1, "P2", "norm", "safety");
    let eq_safe = interp(&m1, "P2", "norm", "safety") == interp(&m2, "P2", "norm", "safety");
    let eq_aud = interp(&m1, "P2", "norm", "audit") == interp(&m2, "P2", "norm", "audit");
    assert!(s_p1 == "HALT_CONFLICT" && s_m1 == "STOP" && s_p2 == "RUN" && eq_safe && !eq_aud);
    println!("B06:safe={},maint={},p2={},eq_safe={},eq_aud={}", s_p1, s_m1, s_p2, eq_safe, eq_aud);
}
""",
    "python": """from dataclasses import dataclass
from enum import IntEnum
from typing import Dict, Tuple

class Quad(IntEnum):
    N = 0; F = 1; T = 2; S = 3
    def k_join(self, other: "Quad") -> "Quad": return Quad(int(self) | int(other))

@dataclass(frozen=True)
class Obs:
    ent: str; ctx: str; src: str; q: Quad; hi: bool

@dataclass(frozen=True)
class St:
    q: Quad; cnt: int; hi: bool

def agg(xs: list[Obs]) -> Dict[Tuple[str, str], St]:
    m: Dict[Tuple[str, str], St] = {}
    for o in xs:
        c = m.get((o.ent, o.ctx), St(Quad.N, 0, True))
        m[(o.ent, o.ctx)] = St(c.q.k_join(o.q), c.cnt + 1, c.hi and o.hi)
    return m

def interp(m: Dict[Tuple[str, str], St], ent: str, ctx: str, intent: str) -> str:
    st = m.get((ent, ctx), St(Quad.N, 0, True))
    if intent == "safety":
        return {Quad.T: "RUN", Quad.F: "STOP", Quad.N: "HOLD", Quad.S: "HALT_CONFLICT"}[st.q]
    return f"{st.q.name}|{st.cnt}|{str(st.hi).lower()}"

def main() -> None:
    m1 = agg([
        Obs("P1", "norm", "S1", Quad.T, True),
        Obs("P1", "norm", "S2", Quad.F, True),
        Obs("P1", "maint", "SL", Quad.F, True),
        Obs("P2", "norm", "S3", Quad.T, True),
    ])
    m2 = agg([Obs("P2", "norm", "S9", Quad.T, False)])
    s_p1, s_m1, s_p2 = interp(m1, "P1", "norm", "safety"), interp(m1, "P1", "maint", "safety"), interp(m1, "P2", "norm", "safety")
    eq_safe = interp(m1, "P2", "norm", "safety") == interp(m2, "P2", "norm", "safety")
    eq_aud = interp(m1, "P2", "norm", "audit") == interp(m2, "P2", "norm", "audit")
    assert s_p1 == "HALT_CONFLICT" and s_m1 == "STOP" and s_p2 == "RUN" and eq_safe and not eq_aud
    print(f"B06:safe={s_p1},maint={s_m1},p2={s_p2},eq_safe={str(eq_safe).lower()},eq_aud={str(eq_aud).lower()}")

if __name__ == "__main__":
    main()
""",
}

# --- B07: Change Request on B03 (Add MaintenanceBypass state + dual-channel disarm invariant) ---
WORKLOADS["B07"] = {
    "title": "Change request on B03: add MaintenanceBypass state with conflict-still-trips invariant",
    "expected_stdout": "B07:b1=MAINT_BYPASS,b2=TRIPPED_CONFLICT,b3=IDLE",
    "semantic": WORKLOADS["B03"]["semantic"].replace(
        "enum MachineState { Idle, Armed, Running, TrippedConflict, LockoutUnknown }",
        "enum MachineState { Idle, Armed, Running, TrippedConflict, LockoutUnknown, MaintBypass }"
    ).replace(
        '        MachineState::LockoutUnknown => { return "LOCKOUT_UNKNOWN"; }',
        '        MachineState::LockoutUnknown => { return "LOCKOUT_UNKNOWN"; }\n        MachineState::MaintBypass => { return "MAINT_BYPASS"; }'
    ).replace(
        '        MachineState::Idle => {\n            if inp.cmd == "arm" && all_safe { return MachineState::Armed; }\n            return MachineState::Idle;\n        }',
        '        MachineState::Idle => {\n            if inp.cmd == "maint_bypass" && inp.e_stop == F { return MachineState::MaintBypass; }\n            if inp.cmd == "arm" && all_safe { return MachineState::Armed; }\n            return MachineState::Idle;\n        }\n        MachineState::MaintBypass => {\n            if inp.cmd == "reset" { return MachineState::Idle; }\n            return MachineState::MaintBypass;\n        }'
    ).replace(
        '    print("B03:s1=" + state_name(s1) + ",s2=" + state_name(s2) + ",s3=" + state_name(s3)\n        + ",s4=" + state_name(s4) + ",s5=" + state_name(s5));',
        '    let b1 = step(MachineState::Idle, InterlockInput { cmd: "maint_bypass", door_closed: F, pressure_ok: F, e_stop: F });\n    let b2 = step(b1, InterlockInput { cmd: "tick", door_closed: S, pressure_ok: F, e_stop: F });\n    let b3 = step(b2, InterlockInput { cmd: "reset", door_closed: T, pressure_ok: T, e_stop: F });\n    assert(state_name(b1) == "MAINT_BYPASS" && state_name(b2) == "TRIPPED_CONFLICT" && state_name(b3) == "IDLE");\n    print("B07:b1=" + state_name(b1) + ",b2=" + state_name(b2) + ",b3=" + state_name(b3));'
    ),
    "rust": WORKLOADS["B03"]["rust"].replace(
        "enum MachineState { Idle, Armed, Running, TrippedConflict, LockoutUnknown }",
        "enum MachineState { Idle, Armed, Running, TrippedConflict, LockoutUnknown, MaintBypass }"
    ).replace(
        '        MachineState::LockoutUnknown => "LOCKOUT_UNKNOWN",',
        '        MachineState::LockoutUnknown => "LOCKOUT_UNKNOWN",\n        MachineState::MaintBypass => "MAINT_BYPASS",'
    ).replace(
        '        MachineState::Idle => if inp.cmd == "arm" && all_safe { MachineState::Armed } else { MachineState::Idle },',
        '        MachineState::Idle => if inp.cmd == "maint_bypass" && inp.e_stop == Quad::F { MachineState::MaintBypass } else if inp.cmd == "arm" && all_safe { MachineState::Armed } else { MachineState::Idle },\n        MachineState::MaintBypass => if inp.cmd == "reset" { MachineState::Idle } else { MachineState::MaintBypass },'
    ).replace(
        '    println!("B03:s1={},s2={},s3={},s4={},s5={}", state_name(s1), state_name(s2), state_name(s3), state_name(s4), state_name(s5));',
        '    let b1 = step(MachineState::Idle, InterlockInput { cmd: "maint_bypass", door_closed: Quad::F, pressure_ok: Quad::F, e_stop: Quad::F });\n    let b2 = step(b1, InterlockInput { cmd: "tick", door_closed: Quad::S, pressure_ok: Quad::F, e_stop: Quad::F });\n    let b3 = step(b2, InterlockInput { cmd: "reset", door_closed: Quad::T, pressure_ok: Quad::T, e_stop: Quad::F });\n    assert_eq!((b1, b2, b3), (MachineState::MaintBypass, MachineState::TrippedConflict, MachineState::Idle));\n    println!("B07:b1={},b2={},b3={}", state_name(b1), state_name(b2), state_name(b3));'
    ),
    "python": WORKLOADS["B03"]["python"].replace(
        '    LOCKOUT_UNKNOWN = "LOCKOUT_UNKNOWN"',
        '    LOCKOUT_UNKNOWN = "LOCKOUT_UNKNOWN"\n    MAINT_BYPASS = "MAINT_BYPASS"'
    ).replace(
        '    if st is MachineState.IDLE:\n        return MachineState.ARMED if (inp.cmd == "arm" and all_safe) else MachineState.IDLE',
        '    if st is MachineState.IDLE:\n        if inp.cmd == "maint_bypass" and inp.e_stop is Quad.F: return MachineState.MAINT_BYPASS\n        return MachineState.ARMED if (inp.cmd == "arm" and all_safe) else MachineState.IDLE\n    if st is MachineState.MAINT_BYPASS:\n        return MachineState.IDLE if inp.cmd == "reset" else MachineState.MAINT_BYPASS'
    ).replace(
        '    print(f"B03:s1={s1.value},s2={s2.value},s3={s3.value},s4={s4.value},s5={s5.value}")',
        '    b1 = step(MachineState.IDLE, InterlockInput("maint_bypass", Quad.F, Quad.F, Quad.F))\n    b2 = step(b1, InterlockInput("tick", Quad.S, Quad.F, Quad.F))\n    b3 = step(b2, InterlockInput("reset", Quad.T, Quad.T, Quad.F))\n    assert (b1, b2, b3) == (MachineState.MAINT_BYPASS, MachineState.TRIPPED_CONFLICT, MachineState.IDLE)\n    print(f"B07:b1={b1.value},b2={b2.value},b3={b3.value}")'
    ),
}

# ===========================================================================
# B08: Seeded Bug Diagnosis (4 equivalent bugs across Semantic, Rust, Python)
# ===========================================================================
SEEDED_BUGS = {
    "B08_bug1_quad_bool_coercion": {
        "desc": "Using 4-valued quad/state directly in if condition",
        "semantic": "fn main() {\n    let sensor: quad = S;\n    if sensor { print(\"ON\"); }\n    return;\n}\n",
        "rust": "enum Quad { N, F, T, S }\nfn main() {\n    let sensor = Quad::S;\n    if sensor { println!(\"ON\"); }\n}\n",
        "python": "from enum import Enum\nclass Quad(Enum):\n    N = 0; F = 1; T = 2; S = 3\nsensor = Quad.S\nif sensor:\n    print('ON_SILENT_BUG')\n",
    },
    "B08_bug2_missing_enum_arm": {
        "desc": "Omitted enum variant in match / dispatch",
        "semantic": "enum Mode { Idle, Run, Fault }\nfn code(m: Mode) -> i32 {\n    match m {\n        Mode::Idle => { return 0; }\n        Mode::Run => { return 1; }\n    }\n}\nfn main() { let _ = code(Mode::Fault); return; }\n",
        "rust": "enum Mode { Idle, Run, Fault }\nfn code(m: Mode) -> i32 {\n    match m {\n        Mode::Idle => 0,\n        Mode::Run => 1,\n    }\n}\nfn main() { let _ = code(Mode::Fault); }\n",
        "python": "from enum import Enum\nclass Mode(Enum):\n    IDLE = 0; RUN = 1; FAULT = 2\ndef code(m: Mode) -> int:\n    if m is Mode.IDLE: return 0\n    if m is Mode.RUN: return 1\nprint(code(Mode.FAULT))\n",
    },
    "B08_bug3_oob_index": {
        "desc": "Out-of-bounds sequence/array indexing at runtime",
        "semantic": "fn main() {\n    let xs: Sequence(i32) = [10, 20];\n    let v = xs[5];\n    print(to_text(v));\n    return;\n}\n",
        "rust": "fn main() {\n    let xs = vec![10, 20];\n    let idx = std::env::args().len() + 4;\n    let v = xs[idx];\n    println!(\"{}\", v);\n}\n",
        "python": "xs = [10, 20]\nv = xs[5]\nprint(v)\n",
    },
    "B08_bug4_type_mismatch_call": {
        "desc": "Passing i32 where u32 is expected",
        "semantic": "fn take_u(x: u32) -> u32 { return x + 1u32; }\nfn main() {\n    let a: i32 = 5;\n    let _ = take_u(a);\n    return;\n}\n",
        "rust": "fn take_u(x: u32) -> u32 { x + 1 }\nfn main() {\n    let a: i32 = 5;\n    let _ = take_u(a);\n}\n",
        "python": "def take_u(x: int) -> int: return x + 1\na: int = -5\nprint(take_u(a))\n",
    },
}

results = {"workloads": {}, "b08_seeded_bugs": {}}

for wid, spec in WORKLOADS.items():
    wdir = BENCH_DIR / wid
    wdir.mkdir(parents=True, exist_ok=True)
    wbld = BUILD_DIR / wid
    wbld.mkdir(parents=True, exist_ok=True)

    sm_src = wdir / f"{wid}.sm"
    rs_src = wdir / f"{wid}.rs"
    py_src = wdir / f"{wid}.py"
    sm_src.write_text(spec["semantic"], encoding="utf-8")
    rs_src.write_text(spec["rust"], encoding="utf-8")
    py_src.write_text(spec["python"], encoding="utf-8")

    wrec = {
        "title": spec["title"],
        "expected_stdout": spec["expected_stdout"],
        "semantic": {"metrics": code_metrics(spec["semantic"]), "src_sha256": hashlib.sha256(sm_src.read_bytes()).hexdigest()},
        "rust": {"metrics": code_metrics(spec["rust"]), "src_sha256": hashlib.sha256(rs_src.read_bytes()).hexdigest()},
        "python": {"metrics": code_metrics(spec["python"]), "src_sha256": hashlib.sha256(py_src.read_bytes()).hexdigest()},
    }

    # --- Semantic ---
    smc_out = wbld / f"{wid}.smc"
    sm_comp = run_timed([str(SMC), "compile", str(sm_src), "-o", str(smc_out), "--opt-level", "O1"], n=5)
    wrec["semantic"]["compile"] = sm_comp
    if sm_comp["exit"] == 0 and smc_out.exists():
        h = hashlib.sha256(smc_out.read_bytes()).hexdigest()
        wrec["semantic"]["artifact_bytes"] = smc_out.stat().st_size
        wrec["semantic"]["artifact_sha256"] = h
        wrec["semantic"]["header"] = smc_out.read_bytes()[:8].decode("ascii", errors="replace")
        sm_ver = run_timed([str(SMC), "verify", str(smc_out)], n=5)
        wrec["semantic"]["verify"] = sm_ver
        sm_app = run_timed([str(SMC), "run-smc", str(smc_out), "--expect-sha256", f"sha256:{h}", "--profile", "pure", "--root", str(PURE_ROOT), "--metrics", "json"], n=5)
        wrec["semantic"]["run_app"] = sm_app
        wrec["semantic"]["vm_metrics"] = parse_sm_metrics(sm_app["stderr"])
        sm_obs = run_timed([str(SMC), "run-smc", str(smc_out)], n=5)
        wrec["semantic"]["run_obs"] = sm_obs
        wrec["semantic"]["stdout_match"] = (sm_obs["stdout"].strip() == spec["expected_stdout"])

    # --- Rust ---
    rs_exe = wbld / f"{wid}_rs.exe"
    rs_comp = run_timed(["rustc", "-O", str(rs_src), "-o", str(rs_exe)], n=3)
    wrec["rust"]["compile"] = rs_comp
    if rs_comp["exit"] == 0 and rs_exe.exists():
        wrec["rust"]["artifact_bytes"] = rs_exe.stat().st_size
        rs_run = run_timed([str(rs_exe)], n=5)
        wrec["rust"]["run"] = rs_run
        wrec["rust"]["stdout_match"] = (rs_run["stdout"].strip() == spec["expected_stdout"])

    # --- Python ---
    wrec["python"]["artifact_bytes"] = py_src.stat().st_size
    py_run = run_timed(["python", str(py_src)], n=5)
    wrec["python"]["run"] = py_run
    wrec["python"]["stdout_match"] = (py_run["stdout"].strip() == spec["expected_stdout"])

    results["workloads"][wid] = wrec
    sm_ms = wrec["semantic"].get("run_app", {}).get("median_ms", -1)
    rs_ms = wrec["rust"].get("run", {}).get("median_ms", -1)
    py_ms = wrec["python"].get("run", {}).get("median_ms", -1)
    sm_st = (wrec["semantic"].get("vm_metrics") or {}).get("counters", {}).get("steps", "-")
    print(f"{wid} | SM: ok={wrec['semantic'].get('stdout_match')} sloc={wrec['semantic']['metrics']['sloc']:2d} tok={wrec['semantic']['metrics']['tokens_total']:3d} run={sm_ms:6.2f}ms steps={str(sm_st):5s} | RS: ok={wrec['rust'].get('stdout_match')} sloc={wrec['rust']['metrics']['sloc']:2d} tok={wrec['rust']['metrics']['tokens_total']:3d} run={rs_ms:5.2f}ms | PY: ok={wrec['python'].get('stdout_match')} sloc={wrec['python']['metrics']['sloc']:2d} tok={wrec['python']['metrics']['tokens_total']:3d} run={py_ms:6.2f}ms")

# --- B08 Seeded Bug Diagnostics ---
b08_dir = BENCH_DIR / "B08"
b08_dir.mkdir(parents=True, exist_ok=True)
b08_bld = BUILD_DIR / "B08"
b08_bld.mkdir(parents=True, exist_ok=True)

print("\n=== B08 Seeded Bug Diagnostics ===")
for bid, bspec in SEEDED_BUGS.items():
    sm_p = b08_dir / f"{bid}.sm"; sm_p.write_text(bspec["semantic"], encoding="utf-8")
    rs_p = b08_dir / f"{bid}.rs"; rs_p.write_text(bspec["rust"], encoding="utf-8")
    py_p = b08_dir / f"{bid}.py"; py_p.write_text(bspec["python"], encoding="utf-8")

    # Semantic check + compile/run
    sm_chk = run_timed([str(SMC), "check", str(sm_p), "--format", "json"], n=1)
    sm_run = None
    if sm_chk["exit"] == 0:
        smc_f = b08_bld / f"{bid}.smc"
        c = run_timed([str(SMC), "compile", str(sm_p), "-o", str(smc_f), "--opt-level", "O1"], n=1)
        if c["exit"] == 0:
            sm_run = run_timed([str(SMC), "run-smc", str(smc_f)], n=1)

    # Rust compile + run
    rs_exe = b08_bld / f"{bid}_rs.exe"
    rs_c = run_timed(["rustc", str(rs_p), "-o", str(rs_exe)], n=1)
    rs_run = run_timed([str(rs_exe)], n=1) if rs_c["exit"] == 0 else None

    # Python run
    py_run = run_timed(["python", str(py_p)], n=1)

    results["b08_seeded_bugs"][bid] = {
        "desc": bspec["desc"],
        "semantic_check": sm_chk,
        "semantic_run": sm_run,
        "rust_compile": rs_c,
        "rust_run": rs_run,
        "python_run": py_run,
    }
    sm_stage = "compile_caught" if sm_chk["exit"] != 0 else ("runtime_caught" if (sm_run and sm_run["exit"] != 0) else "ESCAPED")
    rs_stage = "compile_caught" if rs_c["exit"] != 0 else ("runtime_caught" if (rs_run and rs_run["exit"] != 0) else "ESCAPED")
    py_stage = "runtime_caught" if py_run["exit"] != 0 else "ESCAPED_SILENT"
    print(f"  {bid:30s} | SM={sm_stage:14s} | RS={rs_stage:14s} | PY={py_stage:14s}")

RAW_OUT.write_text(json.dumps(results, indent=2), encoding="utf-8")
print(f"\nSaved to {RAW_OUT}")
