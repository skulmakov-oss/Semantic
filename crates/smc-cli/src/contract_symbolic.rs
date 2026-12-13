//! SEP-W5R / GAP-07: method `sym-sat` of scp-2.
//!
//! Bounded symbolic execution of the IR the artifact is emitted from, for one
//! function scope with symbolic parameters. Integers are 32-bit vectors with the
//! VM's semantics: i32 `+ - *` wrap; u32 arithmetic and every division trap
//! as in the VM; a trapping execution ends, so it never fails a later site.
//! Quad operators use the VM's own tables (`sm_vm::quad_op_table`).
//!
//! Every satisfiability question goes to an [`Oracle`]. The prover's oracle
//! runs the CDCL solver and logs each answer, with a RUP proof for UNSAT. The
//! checker's oracle answers from that log and accepts UNSAT only after
//! `sat::check_rup` validates the proof. A site is proved only if every path
//! reaching it has a validated UNSAT for its negated condition, and exploration
//! finished without hitting a limit or an unsupported instruction.

use std::collections::BTreeMap;

use sm_front::types::{Program, SymbolId, Type};
use sm_ir::{AssertOrigin, IrFunction, IrInstr};
use sm_runtime_core::{AdtCarrier, RecordCarrier};
use sm_vm::{QuadVal, Value};

use crate::sat::{self, not, Answer, Cnf, Lit, FALSE, TRUE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SymLimits {
    pub max_paths: usize,
    pub max_steps_per_path: usize,
    pub max_depth: usize,
    pub max_conflicts: u64,
    pub max_vars: u32,
    /// Total solver queries per scope; with `max_conflicts` it bounds the work.
    pub max_queries: usize,
}

impl Default for SymLimits {
    fn default() -> Self {
        Self {
            max_paths: 4096,
            max_steps_per_path: 20_000,
            max_depth: 64,
            max_conflicts: 100_000,
            max_vars: 4_000_000,
            max_queries: 2_000,
        }
    }
}

/// Answers "is the conjunction of `assume` satisfiable together with `cnf`?".
/// `Ok(None)`: UNSAT (proof recorded or verified). `Ok(Some(model))`: possibly
/// SAT (the checker returns an empty model).
pub(crate) trait Oracle {
    fn query(&mut self, cnf: &Cnf, assume: &[Lit]) -> Result<Option<Vec<bool>>, String>;
}

fn with_units(cnf: &Cnf, assume: &[Lit]) -> Vec<Vec<Lit>> {
    let mut clauses = cnf.clauses.clone();
    clauses.extend(assume.iter().map(|l| vec![*l]));
    clauses
}

pub(crate) struct ProverOracle {
    pub log: String,
    pub max_conflicts: u64,
}

impl Oracle for ProverOracle {
    fn query(&mut self, cnf: &Cnf, assume: &[Lit]) -> Result<Option<Vec<bool>>, String> {
        if assume.contains(&FALSE) {
            self.log.push_str("unsat 1\n\n");
            return Ok(None);
        }
        match sat::solve(cnf.vars, &with_units(cnf, assume), self.max_conflicts) {
            Answer::Sat(model) => {
                self.log.push_str("sat\n");
                Ok(Some(model))
            }
            Answer::Unsat(proof) => {
                self.log.push_str(&format!("unsat {}\n", proof.len()));
                for lemma in &proof {
                    let line: Vec<String> = lemma.iter().map(u32::to_string).collect();
                    self.log.push_str(&line.join(" "));
                    self.log.push('\n');
                }
                Ok(None)
            }
            Answer::Unknown => Err("limit-solver: conflict budget exhausted".to_string()),
        }
    }
}

pub(crate) struct CheckerOracle<'a> {
    pub lines: std::str::Lines<'a>,
}

impl Oracle for CheckerOracle<'_> {
    fn query(&mut self, cnf: &Cnf, assume: &[Lit]) -> Result<Option<Vec<bool>>, String> {
        match self.lines.next() {
            Some("sat") => Ok(Some(Vec::new())),
            Some(line) if line.starts_with("unsat ") => {
                let n: usize = line[6..]
                    .parse()
                    .map_err(|_| "bad proof record".to_string())?;
                let mut proof = Vec::with_capacity(n);
                for _ in 0..n {
                    let l = self.lines.next().ok_or("proof stream ends early")?;
                    let lemma: Result<Vec<Lit>, _> =
                        l.split_whitespace().map(str::parse::<u32>).collect();
                    proof.push(lemma.map_err(|_| "bad lemma".to_string())?);
                }
                if assume.contains(&FALSE)
                    || sat::check_rup(cnf.vars, &with_units(cnf, assume), &proof)
                {
                    Ok(None)
                } else {
                    Err("a RUP proof does not check".to_string())
                }
            }
            _ => Err("proof stream does not match the exploration".to_string()),
        }
    }
}

#[derive(Debug, Clone)]
enum Sv {
    B(Lit),
    /// A 32-bit integer; `signed` selects i32 (else u32) for witnesses.
    I(Vec<Lit>, bool),
    Q([Lit; 2]),
    Tup(Vec<Sv>),
    Rec {
        name: String,
        fields: Vec<Sv>,
    },
    Adt {
        name: String,
        variant: String,
        tag: u16,
        fields: Vec<Sv>,
    },
    /// A value of a type the engine does not model; it may only be moved.
    Opaque(String),
    Unit,
}

#[derive(Debug, Clone)]
struct Frame {
    func: String,
    ip: usize,
    regs: BTreeMap<u16, Sv>,
    vars: BTreeMap<String, Sv>,
    ret_dst: Option<u16>,
}

#[derive(Debug, Clone)]
struct Path {
    frames: Vec<Frame>,
    pc: Vec<Lit>,
    steps: usize,
}

/// The outcome of exploring one function scope.
#[derive(Debug, Default)]
pub(crate) struct Exploration {
    /// `(function, assert ordinal)` -> number of paths that reached it.
    pub reached: BTreeMap<(String, usize), u64>,
    /// Sites whose negated condition was satisfiable on some path, with the
    /// arguments of the first model when they are constructible.
    pub failing: BTreeMap<(String, usize), Option<Vec<Value>>>,
    pub aborted: Option<String>,
    pub paths: usize,
}

struct Code<'f> {
    f: &'f IrFunction,
    labels: BTreeMap<&'f str, usize>,
    ordinal: BTreeMap<usize, usize>,
}

/// User type declarations, by name: ADT variants (name, payload types) and
/// record field types.
#[derive(Debug, Default)]
pub(crate) struct Decls {
    adts: BTreeMap<String, Vec<(String, Vec<Type>)>>,
    records: BTreeMap<String, Vec<Type>>,
    /// Declared names by symbol, to resolve `Type::Record`/`Type::Adt`.
    names: Vec<(SymbolId, String)>,
}

pub(crate) fn decls(program: &Program) -> Decls {
    let name = |s| program.arena.symbol_name(s).to_string();
    Decls {
        adts: program
            .adts
            .iter()
            .map(|a| {
                let vs = a
                    .variants
                    .iter()
                    .map(|v| (name(v.name), v.payload.clone()))
                    .collect();
                (name(a.name), vs)
            })
            .collect(),
        records: program
            .records
            .iter()
            .map(|r| {
                (
                    name(r.name),
                    r.fields.iter().map(|f| f.ty.clone()).collect(),
                )
            })
            .collect(),
        names: program
            .adts
            .iter()
            .map(|a| a.name)
            .chain(program.records.iter().map(|r| r.name))
            .map(|s| (s, name(s)))
            .collect(),
    }
}

/// A named type: `Type::Record(s)` and `Type::Adt(s)` may each name either
/// kind before resolution, so both are looked up by name.
fn named<'d>(d: &'d Decls, ty: &Type) -> Option<(String, Named<'d>)> {
    let (Type::Record(s) | Type::Adt(s)) = ty else {
        return None;
    };
    let n = d.names.iter().find(|(k, _)| k == s)?.1.clone();
    if let Some(v) = d.adts.get(&n) {
        return Some((n, Named::Adt(v)));
    }
    d.records.get(&n).map(|f| (n, Named::Record(f)))
}

enum Named<'d> {
    Adt(&'d [(String, Vec<Type>)]),
    Record(&'d [Type]),
}

fn param_alternatives(cnf: &mut Cnf, ty: &Type, p: &Decls) -> Vec<Sv> {
    match ty {
        Type::Bool => vec![Sv::B(cnf.fresh())],
        Type::I32 => vec![Sv::I(cnf.fresh_bv(32), true)],
        Type::U32 => vec![Sv::I(cnf.fresh_bv(32), false)],
        Type::Quad => vec![Sv::Q([cnf.fresh(), cnf.fresh()])],
        Type::Unit => vec![Sv::Unit],
        Type::Option(t) => vec![
            adt_sv("Option", "None", 0, vec![]),
            adt_sv("Option", "Some", 1, vec![field(cnf, t, p, 1)]),
        ],
        Type::Result(t, e) => vec![
            adt_sv("Result", "Ok", 0, vec![field(cnf, t, p, 1)]),
            adt_sv("Result", "Err", 1, vec![field(cnf, e, p, 1)]),
        ],
        Type::Tuple(ts) => vec![Sv::Tup(ts.iter().map(|t| field(cnf, t, p, 1)).collect())],
        Type::Record(_) | Type::Adt(_) => match named(p, ty) {
            // One path per variant of a user enum; payloads are symbolic.
            Some((name, Named::Adt(variants))) => variants
                .iter()
                .enumerate()
                .map(|(tag, (variant, payload))| {
                    let fields = payload.iter().map(|t| field(cnf, t, p, 1)).collect();
                    adt_sv(&name, variant, tag as u16, fields)
                })
                .collect(),
            Some((name, Named::Record(fields))) => vec![Sv::Rec {
                name,
                fields: fields.iter().map(|t| field(cnf, t, p, 1)).collect(),
            }],
            None => vec![Sv::Opaque(format!("{ty:?}"))],
        },
        other => vec![Sv::Opaque(format!("{other:?}"))],
    }
}

/// A nested value: scalars, tuples and records (to a bounded depth) are
/// symbolic; nested enums and anything recursive stay opaque, so a function
/// that inspects them is undecided rather than unfolded without bound.
fn field(cnf: &mut Cnf, ty: &Type, p: &Decls, depth: usize) -> Sv {
    match ty {
        Type::Bool | Type::I32 | Type::U32 | Type::Quad | Type::Unit => {
            param_alternatives(cnf, ty, p).remove(0)
        }
        Type::Tuple(ts) if depth < 4 => {
            Sv::Tup(ts.iter().map(|t| field(cnf, t, p, depth + 1)).collect())
        }
        Type::Record(_) | Type::Adt(_) if depth < 4 => match named(p, ty) {
            Some((name, Named::Record(fields))) => Sv::Rec {
                name,
                fields: fields.iter().map(|t| field(cnf, t, p, depth + 1)).collect(),
            },
            _ => Sv::Opaque(format!("{ty:?}")),
        },
        other => Sv::Opaque(format!("{other:?}")),
    }
}

fn adt_sv(name: &str, variant: &str, tag: u16, fields: Vec<Sv>) -> Sv {
    Sv::Adt {
        name: name.to_string(),
        variant: variant.to_string(),
        tag,
        fields,
    }
}

fn bit(model: &[bool], l: Lit) -> bool {
    match l {
        TRUE => true,
        FALSE => false,
        _ => model.get((l >> 1) as usize).copied().unwrap_or(false) ^ (l & 1 == 1),
    }
}

fn witness(model: &[bool], v: &Sv) -> Option<Value> {
    Some(match v {
        Sv::B(l) => Value::Bool(bit(model, *l)),
        Sv::I(bits, signed) => {
            let raw = bits
                .iter()
                .enumerate()
                .fold(0u32, |acc, (i, l)| acc | (u32::from(bit(model, *l)) << i));
            if *signed {
                Value::I32(raw as i32)
            } else {
                Value::U32(raw)
            }
        }
        Sv::Q([a, b]) => Value::Quad(
            [QuadVal::N, QuadVal::F, QuadVal::T, QuadVal::S]
                [usize::from(bit(model, *a)) + 2 * usize::from(bit(model, *b))],
        ),
        Sv::Tup(items) => Value::Tuple(
            items
                .iter()
                .map(|i| witness(model, i))
                .collect::<Option<_>>()?,
        ),
        Sv::Adt {
            name,
            variant,
            tag,
            fields,
        } => Value::Adt(AdtCarrier {
            type_name: name.clone(),
            variant_name: variant.clone(),
            tag: *tag,
            payload: fields
                .iter()
                .map(|f| witness(model, f))
                .collect::<Option<_>>()?,
        }),
        Sv::Unit => Value::Unit,
        Sv::Rec { name, fields } => Value::Record(RecordCarrier {
            type_name: name.clone(),
            slots: fields
                .iter()
                .map(|f| witness(model, f))
                .collect::<Option<_>>()?,
        }),
        Sv::Opaque(_) => return None,
    })
}

struct Engine<'a> {
    code: BTreeMap<&'a str, Code<'a>>,
    cnf: Cnf,
    tables: BTreeMap<&'static str, [[u8; 4]; 4]>,
    entry: String,
    limits: SymLimits,
    queries: usize,
}

impl Engine<'_> {
    fn ask(&mut self, oracle: &mut dyn Oracle, assume: &[Lit]) -> Step<Option<Vec<bool>>> {
        self.queries += 1;
        if self.queries > self.limits.max_queries {
            return Err(format!(
                "limit-queries: more than {} solver queries",
                self.limits.max_queries
            ));
        }
        oracle.query(&self.cnf, assume)
    }
}

type Step<T> = Result<T, String>;

impl Engine<'_> {
    fn quad_eq(&mut self, q: [Lit; 2], k: u8) -> Lit {
        let a = if k & 1 == 1 { q[0] } else { not(q[0]) };
        let b = if k & 2 == 2 { q[1] } else { not(q[1]) };
        self.cnf.and(a, b)
    }

    fn quad_op(&mut self, op: &'static str, a: [Lit; 2], b: [Lit; 2]) -> Step<[Lit; 2]> {
        let t = *self
            .tables
            .get(op)
            .ok_or_else(|| format!("unsupported-op quad {op}"))?;
        let mut out = [FALSE, FALSE];
        for i in 0..4u8 {
            for j in 0..4u8 {
                let r = t[usize::from(i)][usize::from(j)];
                if r == 0 {
                    continue;
                }
                let ai = self.quad_eq(a, i);
                let bj = self.quad_eq(b, j);
                let hit = self.cnf.and(ai, bj);
                for (k, o) in out.iter_mut().enumerate() {
                    if r >> k & 1 == 1 {
                        *o = self.cnf.or(*o, hit);
                    }
                }
            }
        }
        Ok(out)
    }

    fn equal(&mut self, a: &Sv, b: &Sv) -> Step<Lit> {
        Ok(match (a, b) {
            (Sv::B(x), Sv::B(y)) => not(self.cnf.xor(*x, *y)),
            (Sv::I(x, _), Sv::I(y, _)) => self.cnf.eq(x, y),
            (Sv::Q(x), Sv::Q(y)) => self.cnf.eq(x, y),
            (Sv::Unit, Sv::Unit) => TRUE,
            (Sv::Tup(x), Sv::Tup(y)) | (Sv::Rec { fields: x, .. }, Sv::Rec { fields: y, .. })
                if x.len() == y.len() =>
            {
                let mut acc = TRUE;
                for (p, q) in x.iter().zip(y) {
                    let e = self.equal(p, q)?;
                    acc = self.cnf.and(acc, e);
                }
                acc
            }
            (
                Sv::Adt {
                    tag: t1,
                    fields: f1,
                    ..
                },
                Sv::Adt {
                    tag: t2,
                    fields: f2,
                    ..
                },
            ) => {
                if t1 != t2 || f1.len() != f2.len() {
                    FALSE
                } else {
                    let mut acc = TRUE;
                    for (p, q) in f1.iter().zip(f2) {
                        let e = self.equal(p, q)?;
                        acc = self.cnf.and(acc, e);
                    }
                    acc
                }
            }
            _ => return Err("unsupported-op structural comparison of unmodeled values".to_string()),
        })
    }
}

fn get(frame: &Frame, r: u16) -> Step<Sv> {
    frame
        .regs
        .get(&r)
        .cloned()
        .ok_or_else(|| format!("unsupported: register r{r} read before write"))
}

fn as_b(v: Sv) -> Step<Lit> {
    match v {
        Sv::B(l) => Ok(l),
        other => Err(format!("unsupported: expected bool, got {}", kind(&other))),
    }
}

fn as_i(v: Sv) -> Step<Vec<Lit>> {
    match v {
        Sv::I(b, _) => Ok(b),
        other => Err(format!(
            "unsupported: expected integer, got {}",
            kind(&other)
        )),
    }
}

fn as_q(v: Sv) -> Step<[Lit; 2]> {
    match v {
        Sv::Q(q) => Ok(q),
        other => Err(format!("unsupported: expected quad, got {}", kind(&other))),
    }
}

fn kind(v: &Sv) -> String {
    match v {
        Sv::Opaque(t) => format!("opaque value of type {t}"),
        Sv::B(_) => "bool".into(),
        Sv::I(..) => "integer".into(),
        Sv::Q(_) => "quad".into(),
        Sv::Tup(_) => "tuple".into(),
        Sv::Rec { .. } => "record".into(),
        Sv::Adt { .. } => "adt".into(),
        Sv::Unit => "unit".into(),
    }
}

fn op_name(i: &IrInstr) -> String {
    let s = format!("{i:?}");
    s.split([' ', '{', '(']).next().unwrap_or("?").to_string()
}

const I32_MIN: u64 = 0x8000_0000;
const MINUS_ONE: u64 = 0xFFFF_FFFF;

/// Explores `entry` with symbolic parameters of `params` types.
pub(crate) fn explore(
    ir: &[IrFunction],
    entry: &str,
    params: &[Type],
    decls: &Decls,
    oracle: &mut dyn Oracle,
    limits: SymLimits,
) -> Exploration {
    let mut out = Exploration::default();
    let mut code = BTreeMap::new();
    for f in ir {
        let mut labels = BTreeMap::new();
        let mut ordinal = BTreeMap::new();
        let mut k = 0;
        for (i, instr) in f.instrs.iter().enumerate() {
            match instr {
                IrInstr::Label { name } => {
                    labels.insert(name.as_str(), i);
                }
                IrInstr::Assert { .. } => {
                    ordinal.insert(i, k);
                    k += 1;
                }
                _ => {}
            }
        }
        code.insert(f.name.as_str(), Code { f, labels, ordinal });
    }
    let mut tables = BTreeMap::new();
    for op in [
        "and",
        "or",
        "implies",
        "truth_and",
        "truth_or",
        "truth_implies",
        "not",
        "truth_not",
    ] {
        if let Some(t) = sm_vm::quad_op_table(op) {
            tables.insert(op, t);
        }
    }
    let mut e = Engine {
        code,
        cnf: Cnf::new(),
        tables,
        entry: entry.to_string(),
        limits,
        queries: 0,
    };
    if !e.code.contains_key(entry) {
        out.aborted = Some(format!("no IR function '{entry}'"));
        return out;
    }
    // One initial path per combination of ADT variants of the parameters.
    let mut starts: Vec<Vec<Sv>> = vec![Vec::new()];
    for ty in params {
        let alts = param_alternatives(&mut e.cnf, ty, decls);
        starts = starts
            .into_iter()
            .flat_map(|prefix| {
                alts.iter().map(move |a| {
                    let mut p = prefix.clone();
                    p.push(a.clone());
                    p
                })
            })
            .collect();
    }
    let mut work: Vec<(Path, Vec<Sv>)> = starts
        .into_iter()
        .rev()
        .map(|args| {
            let regs = args
                .iter()
                .enumerate()
                .map(|(i, v)| (i as u16, v.clone()))
                .collect();
            let frame = Frame {
                func: entry.to_string(),
                ip: 0,
                regs,
                vars: BTreeMap::new(),
                ret_dst: None,
            };
            (
                Path {
                    frames: vec![frame],
                    pc: Vec::new(),
                    steps: 0,
                },
                args,
            )
        })
        .collect();
    while let Some((path, args)) = work.pop() {
        out.paths += 1;
        if out.paths > e.limits.max_paths {
            out.aborted = Some(format!(
                "limit-paths: more than {} paths",
                e.limits.max_paths
            ));
            return out;
        }
        if e.cnf.vars > e.limits.max_vars {
            out.aborted = Some(format!(
                "limit-encoding: more than {} variables",
                e.limits.max_vars
            ));
            return out;
        }
        match run_path(&mut e, path, &args, oracle, &mut out) {
            Ok(forks) => work.extend(forks.into_iter().rev().map(|p| (p, args.clone()))),
            Err(reason) => {
                out.aborted = Some(reason);
                return out;
            }
        }
    }
    out
}

/// Runs one path until it ends (`Ok(vec![])`) or forks.
fn run_path(
    e: &mut Engine<'_>,
    mut path: Path,
    args: &[Sv],
    oracle: &mut dyn Oracle,
    out: &mut Exploration,
) -> Step<Vec<Path>> {
    loop {
        path.steps += 1;
        if path.steps > e.limits.max_steps_per_path {
            return Err(format!(
                "limit-unroll: a path exceeded {} instructions",
                e.limits.max_steps_per_path
            ));
        }
        let depth = path.frames.len();
        let fi = depth - 1;
        let func = path.frames[fi].func.clone();
        let ip = path.frames[fi].ip;
        let (instr, ordinal) = {
            let c = &e.code[func.as_str()];
            let instr =
                c.f.instrs
                    .get(ip)
                    .cloned()
                    .ok_or_else(|| format!("unsupported: fell off the end of '{func}'"))?;
            (instr, c.ordinal.get(&ip).copied())
        };
        path.frames[fi].ip += 1;
        let frame = &path.frames[fi];
        macro_rules! set {
            ($dst:expr, $v:expr) => {{
                let v = $v;
                path.frames[fi].regs.insert($dst, v);
            }};
        }
        match instr {
            IrInstr::Label { .. } => {}
            IrInstr::LoadBool { dst, val } => set!(dst, Sv::B(if val { TRUE } else { FALSE })),
            IrInstr::LoadI32 { dst, val } => {
                set!(dst, Sv::I(Cnf::constant(u64::from(val as u32), 32), true))
            }
            IrInstr::LoadU32 { dst, val } => {
                set!(dst, Sv::I(Cnf::constant(u64::from(val), 32), false))
            }
            IrInstr::LoadQ { dst, val } => {
                let k = match format!("{val:?}").as_str() {
                    "N" => 0u64,
                    "F" => 1,
                    "T" => 2,
                    "S" => 3,
                    other => return Err(format!("unsupported: quad literal {other}")),
                };
                let c = Cnf::constant(k, 2);
                set!(dst, Sv::Q([c[0], c[1]]))
            }
            IrInstr::LoadVar { dst, name } => {
                let v =
                    frame.vars.get(&name).cloned().ok_or_else(|| {
                        format!("unsupported: variable '{name}' read before write")
                    })?;
                set!(dst, v)
            }
            IrInstr::StoreVar { name, src, .. } => {
                let v = get(frame, src)?;
                path.frames[fi].vars.insert(name, v);
            }
            IrInstr::BoolAnd { dst, lhs, rhs } | IrInstr::BoolOr { dst, lhs, rhs } => {
                let (a, b) = (as_b(get(frame, lhs)?)?, as_b(get(frame, rhs)?)?);
                let r = if matches!(instr, IrInstr::BoolAnd { .. }) {
                    e.cnf.and(a, b)
                } else {
                    e.cnf.or(a, b)
                };
                set!(dst, Sv::B(r))
            }
            IrInstr::BoolNot { dst, src } => set!(dst, Sv::B(not(as_b(get(frame, src)?)?))),
            IrInstr::QAnd { dst, lhs, rhs }
            | IrInstr::QOr { dst, lhs, rhs }
            | IrInstr::QImpl { dst, lhs, rhs }
            | IrInstr::QTruthAnd { dst, lhs, rhs }
            | IrInstr::QTruthOr { dst, lhs, rhs }
            | IrInstr::QTruthImpl { dst, lhs, rhs } => {
                let op = match instr {
                    IrInstr::QAnd { .. } => "and",
                    IrInstr::QOr { .. } => "or",
                    IrInstr::QImpl { .. } => "implies",
                    IrInstr::QTruthAnd { .. } => "truth_and",
                    IrInstr::QTruthOr { .. } => "truth_or",
                    _ => "truth_implies",
                };
                let (a, b) = (as_q(get(frame, lhs)?)?, as_q(get(frame, rhs)?)?);
                let r = e.quad_op(op, a, b)?;
                set!(dst, Sv::Q(r))
            }
            IrInstr::QNot { dst, src } | IrInstr::QTruthNot { dst, src } => {
                let op = if matches!(instr, IrInstr::QNot { .. }) {
                    "not"
                } else {
                    "truth_not"
                };
                let a = as_q(get(frame, src)?)?;
                let r = e.quad_op(op, a, a)?;
                set!(dst, Sv::Q(r))
            }
            IrInstr::CmpEq { dst, lhs, rhs } | IrInstr::CmpNe { dst, lhs, rhs } => {
                let (a, b) = (get(frame, lhs)?, get(frame, rhs)?);
                let eq = e.equal(&a, &b)?;
                set!(
                    dst,
                    Sv::B(if matches!(instr, IrInstr::CmpEq { .. }) {
                        eq
                    } else {
                        not(eq)
                    })
                )
            }
            IrInstr::CmpI32Lt { dst, lhs, rhs }
            | IrInstr::CmpI32Le { dst, lhs, rhs }
            | IrInstr::CmpU32Lt { dst, lhs, rhs }
            | IrInstr::CmpU32Le { dst, lhs, rhs } => {
                let (a, b) = (as_i(get(frame, lhs)?)?, as_i(get(frame, rhs)?)?);
                let r = match instr {
                    IrInstr::CmpI32Lt { .. } => e.cnf.slt(&a, &b),
                    IrInstr::CmpI32Le { .. } => not(e.cnf.slt(&b, &a)),
                    IrInstr::CmpU32Lt { .. } => e.cnf.ult(&a, &b),
                    _ => not(e.cnf.ult(&b, &a)),
                };
                set!(dst, Sv::B(r))
            }
            IrInstr::AddI32 { dst, lhs, rhs }
            | IrInstr::SubI32 { dst, lhs, rhs }
            | IrInstr::MulI32 { dst, lhs, rhs } => {
                let (a, b) = (as_i(get(frame, lhs)?)?, as_i(get(frame, rhs)?)?);
                let r = match instr {
                    IrInstr::AddI32 { .. } => e.cnf.add(&a, &b, FALSE).0,
                    IrInstr::SubI32 { .. } => e.cnf.sub(&a, &b).0,
                    _ => e.cnf.mul(&a, &b, 32),
                };
                set!(dst, Sv::I(r, true))
            }
            IrInstr::DivI32 { dst, lhs, rhs } | IrInstr::ModI32 { dst, lhs, rhs } => {
                let (a, b) = (as_i(get(frame, lhs)?)?, as_i(get(frame, rhs)?)?);
                let zero = e.cnf.eq(&b, &Cnf::constant(0, 32));
                let amin = e.cnf.eq(&a, &Cnf::constant(I32_MIN, 32));
                let bneg = e.cnf.eq(&b, &Cnf::constant(MINUS_ONE, 32));
                let ovf = e.cnf.and(amin, bneg);
                let trap = e.cnf.or(zero, ovf);
                path.pc.push(not(trap));
                let (q, r) = e.cnf.sdivmod(&a, &b);
                set!(
                    dst,
                    Sv::I(
                        if matches!(instr, IrInstr::DivI32 { .. }) {
                            q
                        } else {
                            r
                        },
                        true
                    )
                )
            }
            IrInstr::AddU32 { dst, lhs, rhs }
            | IrInstr::SubU32 { dst, lhs, rhs }
            | IrInstr::MulU32 { dst, lhs, rhs } => {
                let (a, b) = (as_i(get(frame, lhs)?)?, as_i(get(frame, rhs)?)?);
                let r = match instr {
                    IrInstr::AddU32 { .. } => {
                        let (s, carry) = e.cnf.add(&a, &b, FALSE);
                        path.pc.push(not(carry));
                        s
                    }
                    IrInstr::SubU32 { .. } => {
                        let (d, ge) = e.cnf.sub(&a, &b);
                        path.pc.push(ge);
                        d
                    }
                    _ => {
                        let wide = e.cnf.mul(&a, &b, 64);
                        let mut high = FALSE;
                        for l in &wide[32..] {
                            high = e.cnf.or(high, *l);
                        }
                        path.pc.push(not(high));
                        wide[..32].to_vec()
                    }
                };
                set!(dst, Sv::I(r, false))
            }
            IrInstr::DivU32 { dst, lhs, rhs } | IrInstr::ModU32 { dst, lhs, rhs } => {
                let (a, b) = (as_i(get(frame, lhs)?)?, as_i(get(frame, rhs)?)?);
                let zero = e.cnf.eq(&b, &Cnf::constant(0, 32));
                path.pc.push(not(zero));
                let (q, r) = e.cnf.udivmod(&a, &b);
                set!(
                    dst,
                    Sv::I(
                        if matches!(instr, IrInstr::DivU32 { .. }) {
                            q
                        } else {
                            r
                        },
                        false
                    )
                )
            }
            IrInstr::MakeTuple { dst, items } => {
                let v = items.iter().map(|r| get(frame, *r)).collect::<Step<_>>()?;
                set!(dst, Sv::Tup(v))
            }
            IrInstr::TupleGet { dst, src, index } => match get(frame, src)? {
                Sv::Tup(items) => {
                    let v = items
                        .get(usize::from(index))
                        .cloned()
                        .ok_or("unsupported: tuple index")?;
                    set!(dst, v)
                }
                other => return Err(format!("unsupported: tuple access on {}", kind(&other))),
            },
            IrInstr::MakeRecord {
                dst, name, items, ..
            } => {
                let v = items.iter().map(|r| get(frame, *r)).collect::<Step<_>>()?;
                set!(dst, Sv::Rec { name, fields: v })
            }
            IrInstr::RecordGet {
                dst, src, index, ..
            } => match get(frame, src)? {
                Sv::Rec { fields: items, .. } => {
                    let v = items
                        .get(usize::from(index))
                        .cloned()
                        .ok_or("unsupported: record index")?;
                    set!(dst, v)
                }
                other => return Err(format!("unsupported: field access on {}", kind(&other))),
            },
            IrInstr::MakeAdt {
                dst,
                adt_name,
                variant_name,
                tag,
                items,
            } => {
                let fields = items.iter().map(|r| get(frame, *r)).collect::<Step<_>>()?;
                set!(
                    dst,
                    Sv::Adt {
                        name: adt_name,
                        variant: variant_name,
                        tag,
                        fields
                    }
                )
            }
            IrInstr::AdtTag { dst, src, .. } => match get(frame, src)? {
                Sv::Adt { tag, .. } => set!(dst, Sv::I(Cnf::constant(u64::from(tag), 32), true)),
                other => return Err(format!("unsupported: tag of {}", kind(&other))),
            },
            IrInstr::AdtGet {
                dst, src, index, ..
            } => match get(frame, src)? {
                Sv::Adt { fields, .. } => {
                    let v = fields
                        .get(usize::from(index))
                        .cloned()
                        .ok_or("unsupported: payload index")?;
                    set!(dst, v)
                }
                other => return Err(format!("unsupported: payload of {}", kind(&other))),
            },
            IrInstr::Jmp { label } => {
                let target = e.code[func.as_str()].labels.get(label.as_str()).copied();
                path.frames[fi].ip =
                    target.ok_or_else(|| format!("unsupported: unknown label {label}"))?;
            }
            IrInstr::JmpIf { cond, label } => {
                let c = as_b(get(frame, cond)?)?;
                let target = e.code[func.as_str()]
                    .labels
                    .get(label.as_str())
                    .copied()
                    .ok_or_else(|| format!("unsupported: unknown label {label}"))?;
                if c == TRUE {
                    path.frames[fi].ip = target;
                } else if c != FALSE {
                    let mut forks = Vec::new();
                    for (lit, jump) in [(c, true), (not(c), false)] {
                        let mut assume = path.pc.clone();
                        assume.push(lit);
                        if e.ask(oracle, &assume)?.is_some() {
                            let mut p = path.clone();
                            p.pc.push(lit);
                            if jump {
                                p.frames[fi].ip = target;
                            }
                            forks.push(p);
                        }
                    }
                    return Ok(forks);
                }
            }
            IrInstr::Assert { cond, origin } => {
                let c = as_b(get(frame, cond)?)?;
                let root = depth == 1 && func == e.entry;
                if root && matches!(origin, AssertOrigin::Requires(_)) {
                    path.pc.push(c);
                } else {
                    let site = (func.clone(), ordinal.expect("assert ordinal"));
                    *out.reached.entry(site.clone()).or_insert(0) += 1;
                    if c != TRUE {
                        let mut assume = path.pc.clone();
                        assume.push(not(c));
                        if let Some(model) = e.ask(oracle, &assume)? {
                            let w: Option<Vec<Value>> =
                                args.iter().map(|a| witness(&model, a)).collect();
                            out.failing.entry(site).or_insert(w);
                        }
                    }
                    path.pc.push(c);
                }
                if c == FALSE {
                    return Ok(Vec::new());
                }
            }
            IrInstr::Call {
                dst,
                name,
                args: call_args,
            } => {
                if !e.code.contains_key(name.as_str()) {
                    return Err(format!("unsupported-op call {name}"));
                }
                if depth >= e.limits.max_depth {
                    return Err(format!(
                        "limit-depth: call depth {} exceeded",
                        e.limits.max_depth
                    ));
                }
                let regs = call_args
                    .iter()
                    .enumerate()
                    .map(|(i, r)| Ok((i as u16, get(frame, *r)?)))
                    .collect::<Step<_>>()?;
                path.frames.push(Frame {
                    func: name,
                    ip: 0,
                    regs,
                    vars: BTreeMap::new(),
                    ret_dst: dst,
                });
            }
            IrInstr::Ret { src } => {
                let v = match src {
                    Some(r) => get(frame, r)?,
                    None => Sv::Unit,
                };
                let done = path.frames.pop().expect("frame");
                match path.frames.last_mut() {
                    None => return Ok(Vec::new()),
                    Some(caller) => {
                        if let Some(d) = done.ret_dst {
                            caller.regs.insert(d, v);
                        }
                    }
                }
            }
            other => return Err(format!("unsupported-op {}", op_name(&other))),
        }
        if path.pc.last() == Some(&FALSE) {
            return Ok(Vec::new());
        }
    }
}

/// The parameter types of `name` in `program`.
pub(crate) fn param_types(program: &Program, name: &str) -> Option<Vec<Type>> {
    program
        .functions
        .iter()
        .find(|f| program.arena.symbol_name(f.name) == name)
        .map(|f| f.params.iter().map(|(_, t)| t.clone()).collect())
}

/// Renders a witness value; [`parse_witness`] is its inverse.
pub(crate) fn render(v: &Value) -> String {
    let list = |xs: &[Value]| xs.iter().map(render).collect::<Vec<_>>().join(", ");
    match v {
        Value::Bool(b) => b.to_string(),
        Value::I32(x) => x.to_string(),
        Value::U32(x) => format!("{x}u32"),
        Value::Quad(q) => format!("{q:?}"),
        Value::Unit => "()".to_string(),
        Value::Tuple(items) => format!("({})", list(items)),
        Value::Record(r) => format!("{} {{{}}}", r.type_name, list(&r.slots)),
        Value::Adt(a) if a.payload.is_empty() => a.variant_name.clone(),
        Value::Adt(a) => format!("{}({})", a.variant_name, list(&a.payload)),
        other => format!("{other:?}"),
    }
}

pub(crate) fn render_args(args: &[Value]) -> String {
    format!(
        "({})",
        args.iter().map(render).collect::<Vec<_>>().join(", ")
    )
}

/// Parses `render_args` output back into values of `types`.
pub(crate) fn parse_witness(text: &str, types: &[Type], decls: &Decls) -> Option<Vec<Value>> {
    let inner = text.strip_prefix('(')?.strip_suffix(')')?;
    let parts = split_top(inner);
    if parts.len() != types.len() {
        return None;
    }
    parts
        .iter()
        .zip(types)
        .map(|(p, t)| parse_value(p.trim(), t, decls))
        .collect()
}

fn split_top(s: &str) -> Vec<&str> {
    if s.trim().is_empty() {
        return Vec::new();
    }
    let (mut depth, mut start, mut out) = (0i32, 0usize, Vec::new());
    for (i, c) in s.char_indices() {
        match c {
            '(' | '{' => depth += 1,
            ')' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn parse_value(s: &str, ty: &Type, d: &Decls) -> Option<Value> {
    let many = |inner: &str, ts: &[Type]| -> Option<Vec<Value>> {
        let parts = split_top(inner);
        if parts.len() != ts.len() {
            return None;
        }
        parts
            .iter()
            .zip(ts)
            .map(|(p, t)| parse_value(p.trim(), t, d))
            .collect()
    };
    Some(match ty {
        Type::Bool => Value::Bool(s.parse().ok()?),
        Type::I32 => Value::I32(s.parse().ok()?),
        Type::U32 => Value::U32(s.strip_suffix("u32")?.parse().ok()?),
        Type::Quad => Value::Quad(match s {
            "N" => QuadVal::N,
            "F" => QuadVal::F,
            "T" => QuadVal::T,
            "S" => QuadVal::S,
            _ => return None,
        }),
        Type::Unit if s == "()" => Value::Unit,
        Type::Tuple(ts) => Value::Tuple(many(s.strip_prefix('(')?.strip_suffix(')')?, ts)?),
        Type::Option(t) => {
            if s == "None" {
                adt("Option", "None", 0, vec![])
            } else {
                let p = s.strip_prefix("Some(")?.strip_suffix(')')?;
                adt("Option", "Some", 1, vec![parse_value(p.trim(), t, d)?])
            }
        }
        Type::Result(t, er) => {
            if let Some(p) = s.strip_prefix("Ok(").and_then(|x| x.strip_suffix(')')) {
                adt("Result", "Ok", 0, vec![parse_value(p.trim(), t, d)?])
            } else {
                let p = s.strip_prefix("Err(")?.strip_suffix(')')?;
                adt("Result", "Err", 1, vec![parse_value(p.trim(), er, d)?])
            }
        }
        Type::Record(_) | Type::Adt(_) => match named(d, ty)? {
            (name, Named::Record(fields)) => {
                let inner = s.strip_prefix(name.as_str())?.trim_start();
                let inner = inner.strip_prefix('{')?.strip_suffix('}')?;
                Value::Record(RecordCarrier {
                    type_name: name.clone(),
                    slots: many(inner, fields)?,
                })
            }
            (name, Named::Adt(variants)) => {
                let (head, inner) = match s.split_once('(') {
                    Some((h, rest)) => (h, Some(rest.strip_suffix(')')?)),
                    None => (s, None),
                };
                let tag = variants.iter().position(|(v, _)| v == head)?;
                let payload = match inner {
                    Some(i) => many(i, &variants[tag].1)?,
                    None if variants[tag].1.is_empty() => Vec::new(),
                    None => return None,
                };
                adt(&name, head, tag as u16, payload)
            }
        },
        _ => return None,
    })
}

fn adt(name: &str, variant: &str, tag: u16, payload: Vec<Value>) -> Value {
    Value::Adt(AdtCarrier {
        type_name: name.to_string(),
        variant_name: variant.to_string(),
        tag,
        payload,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sm_ir::{compile_program_to_semcode_and_ir, CompileProfile, OptLevel};
    use sm_runtime_core::{ExecutionConfig, ExecutionContext};
    use sm_verify::verify_semcode_token_with_quotas;
    use sm_vm::{run_verified_function_semcode_observing_asserts, semcode_assert_sites};

    const SRC: &str = r#"
record Pt { x: i32, y: i32 }

enum Shape {
    Dot,
    Seg(i32, i32),
}

fn manhattan(p: Pt) -> i32
    requires(p.x >= 0 && p.y >= 0)
    ensures(result >= 0)
{
    return p.x + p.y;
}

fn width(s: Shape) -> i32
    ensures(result >= 0)
{
    match s {
        Shape::Dot => { return 0; }
        Shape::Seg(a, b) => { if a < b { return b - a; } return a - b; }
    }
}

fn clamp(x: i32, lo: i32, hi: i32) -> i32
    requires(lo <= hi)
    ensures(result >= lo && result <= hi)
{
    if x < lo { return lo; }
    if x > hi { return hi; }
    return x;
}

fn pick(o: Option(i32)) -> i32
    ensures(result >= 0)
{
    match o {
        Option::Some(v) => { if v < 0 { return 0 - v; } return v; }
        Option::None => { return 0; }
    }
}

fn guarded(a: i32, b: i32) -> i32 {
    let q: i32 = a / b;
    assert(b != 0);
    return q;
}

fn uadd(a: u32, b: u32) -> u32
    ensures(result >= a)
{
    return a + b;
}

fn absdiff(a: i32, b: i32) -> i32
    ensures(result >= 0)
{
    if a < b { return b - a; }
    return a - b;
}

fn res(r: Result(i32, i32)) -> i32
    ensures(result != 7)
{
    match r {
        Result::Ok(v) => { return v; }
        Result::Err(e) => { return 0; }
    }
}

fn helper(k: i32) -> i32
    requires(k > 0)
{
    return k;
}

fn caller(k: i32) -> i32 {
    if k > -5 { return helper(k); }
    return 0;
}

fn quad_rank(a: quad) -> i32
    ensures(result > 0)
{
    if a == T { return 1; }
    if a == S { return 2; }
    return 3;
}

fn main() { return; }
"#;

    const NAMES: [&str; 10] = [
        "clamp",
        "pick",
        "guarded",
        "uadd",
        "absdiff",
        "res",
        "caller",
        "quad_rank",
        "manhattan",
        "width",
    ];

    fn adt_of(name: &str, variant: &str, tag: u16, payload: Vec<Value>) -> Value {
        adt(name, variant, tag, payload)
    }

    fn grid(ty: &Type, d: &Decls) -> Vec<Value> {
        match ty {
            Type::Bool => vec![Value::Bool(false), Value::Bool(true)],
            Type::I32 => [
                i32::MIN,
                i32::MIN + 1,
                -7,
                -1,
                0,
                1,
                2,
                7,
                i32::MAX - 1,
                i32::MAX,
            ]
            .into_iter()
            .map(Value::I32)
            .collect(),
            Type::U32 => [0, 1, 2, 0x8000_0000, u32::MAX - 1, u32::MAX]
                .into_iter()
                .map(Value::U32)
                .collect(),
            Type::Quad => [QuadVal::N, QuadVal::F, QuadVal::T, QuadVal::S]
                .into_iter()
                .map(Value::Quad)
                .collect(),
            Type::Option(t) => std::iter::once(adt_of("Option", "None", 0, vec![]))
                .chain(
                    grid(t, d)
                        .into_iter()
                        .map(|v| adt_of("Option", "Some", 1, vec![v])),
                )
                .collect(),
            Type::Result(t, e) => grid(t, d)
                .into_iter()
                .map(|v| adt_of("Result", "Ok", 0, vec![v]))
                .chain(
                    grid(e, d)
                        .into_iter()
                        .map(|v| adt_of("Result", "Err", 1, vec![v])),
                )
                .collect(),
            Type::Record(_) | Type::Adt(_) => match named(d, ty).expect("declared") {
                (n, Named::Record(fs)) => product(fs, d)
                    .into_iter()
                    .map(|slots| {
                        Value::Record(RecordCarrier {
                            type_name: n.clone(),
                            slots,
                        })
                    })
                    .collect(),
                (n, Named::Adt(vs)) => vs
                    .iter()
                    .enumerate()
                    .flat_map(|(tag, (v, ps))| {
                        product(ps, d)
                            .into_iter()
                            .map(|pl| adt_of(&n, v, tag as u16, pl))
                            .collect::<Vec<_>>()
                    })
                    .collect(),
            },
            other => panic!("no grid for {other:?}"),
        }
    }

    fn product(types: &[Type], d: &Decls) -> Vec<Vec<Value>> {
        types.iter().fold(vec![Vec::new()], |acc, t| {
            let g = grid(t, d);
            acc.into_iter()
                .flat_map(|p| {
                    g.iter().map(move |v| {
                        let mut q = p.clone();
                        q.push(v.clone());
                        q
                    })
                })
                .collect()
        })
    }

    fn is_requires(ir: &[IrFunction], f: &str, ordinal: usize) -> bool {
        ir.iter()
            .find(|g| g.name == f)
            .and_then(|g| {
                g.instrs
                    .iter()
                    .filter_map(|i| match i {
                        IrInstr::Assert { origin, .. } => Some(*origin),
                        _ => None,
                    })
                    .nth(ordinal)
            })
            .is_some_and(|o| matches!(o, AssertOrigin::Requires(_)))
    }

    /// Soundness differential: an admissible grid point that fails a site in
    /// the VM must make `explore` report that site as failing (never proved);
    /// every symbolic counterexample must fail at its site in the VM; and the
    /// prover's log must re-check through the independent RUP checker.
    #[test]
    fn symbolic_verdicts_agree_with_the_vm_on_edge_grids() {
        let program = sm_front::parse_program(SRC).expect("parse");
        let (bytes, ir) =
            compile_program_to_semcode_and_ir(SRC, CompileProfile::RustLike, OptLevel::O0)
                .expect("compile");
        let sites = semcode_assert_sites(&bytes).expect("sites");
        let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        let token = verify_semcode_token_with_quotas(&bytes, config.quotas).expect("token");
        let ordinal_of = |f: &str, pc: usize| {
            sites
                .iter()
                .filter(|s| s.0 == f)
                .position(|s| s.1 == pc)
                .expect("site")
        };
        let mut refuted = BTreeMap::new();
        for name in NAMES {
            let types = param_types(&program, name).expect("types");
            let mut prover = ProverOracle {
                log: String::new(),
                max_conflicts: SymLimits::default().max_conflicts,
            };
            let x = explore(
                &ir,
                name,
                &types,
                &decls(&program),
                &mut prover,
                SymLimits::default(),
            );
            assert!(x.aborted.is_none(), "{name}: {:?}", x.aborted);
            let mut checker = CheckerOracle {
                lines: prover.log.lines(),
            };
            let y = explore(
                &ir,
                name,
                &types,
                &decls(&program),
                &mut checker,
                SymLimits::default(),
            );
            assert!(y.aborted.is_none(), "{name}: checker {:?}", y.aborted);
            assert!(
                y.failing.keys().eq(x.failing.keys()),
                "{name}: checker disagrees"
            );
            let entry = token.require_entry(name).expect("entry");
            for args in product(&types, &decls(&program)) {
                let (_, seen) =
                    run_verified_function_semcode_observing_asserts(&entry, args.clone(), config);
                if let Some((f, pc)) = seen.failed {
                    let k = ordinal_of(&f, pc);
                    if f == name && is_requires(&ir, &f, k) {
                        continue;
                    }
                    assert!(
                        x.failing.contains_key(&(f.clone(), k)),
                        "{name}{args:?} fails {f}#{k} in the VM but sym-sat would prove it"
                    );
                }
            }
            for (site, w) in &x.failing {
                let args = w.clone().expect("constructible witness");
                let (_, seen) =
                    run_verified_function_semcode_observing_asserts(&entry, args.clone(), config);
                let (f, pc) = seen.failed.expect("witness fails");
                assert_eq!(
                    (f.clone(), ordinal_of(&f, pc)),
                    site.clone(),
                    "{name}{args:?}"
                );
            }
            refuted.insert(name, x.failing.len());
        }
        // The expected verdicts, so a vacuous engine cannot pass.
        assert_eq!(refuted["clamp"], 0);
        assert_eq!(
            refuted["guarded"], 0,
            "a trap ends the path before the assert"
        );
        assert_eq!(refuted["uadd"], 0, "u32 overflow traps");
        assert_eq!(refuted["quad_rank"], 0);
        assert_eq!(refuted["pick"], 1, "0 - i32::MIN wraps");
        assert_eq!(refuted["absdiff"], 2, "both subtractions wrap");
        assert_eq!(refuted["res"], 1);
        assert_eq!(refuted["caller"], 1, "helper's requires for -4..=0");
        assert_eq!(refuted["manhattan"], 1, "record fields: i32::MAX + 1 wraps");
        assert_eq!(
            refuted["width"], 2,
            "user enum payload: both subtractions wrap"
        );
    }

    #[test]
    fn witnesses_round_trip_through_text() {
        let ty = [
            Type::Option(Box::new(Type::I32)),
            Type::Result(Box::new(Type::U32), Box::new(Type::Bool)),
            Type::Quad,
        ];
        for args in product(&ty, &Decls::default()) {
            let text = render_args(&args);
            assert_eq!(
                parse_witness(&text, &ty, &Decls::default()),
                Some(args),
                "{text}"
            );
        }
        // User records and enums, resolved through the program's declarations.
        let program = sm_front::parse_program(SRC).expect("parse");
        let d = decls(&program);
        for f in ["manhattan", "width"] {
            let ty = param_types(&program, f).expect("types");
            for args in product(&ty, &d) {
                let text = render_args(&args);
                assert_eq!(parse_witness(&text, &ty, &d), Some(args), "{text}");
            }
        }
    }

    #[test]
    fn a_tampered_proof_log_is_rejected() {
        let program = sm_front::parse_program(SRC).expect("parse");
        let (_, ir) =
            compile_program_to_semcode_and_ir(SRC, CompileProfile::RustLike, OptLevel::O0)
                .expect("compile");
        let types = param_types(&program, "clamp").expect("types");
        let mut prover = ProverOracle {
            log: String::new(),
            max_conflicts: SymLimits::default().max_conflicts,
        };
        let _ = explore(
            &ir,
            "clamp",
            &types,
            &decls(&program),
            &mut prover,
            SymLimits::default(),
        );
        // Claim every query UNSAT with an empty proof: the checker must refuse.
        let forged: String = prover
            .log
            .lines()
            .filter(|l| *l == "sat" || l.starts_with("unsat"))
            .map(|_| "unsat 0\n")
            .collect();
        let mut checker = CheckerOracle {
            lines: forged.lines(),
        };
        let y = explore(
            &ir,
            "clamp",
            &types,
            &decls(&program),
            &mut checker,
            SymLimits::default(),
        );
        assert!(y.aborted.is_some(), "forged proofs accepted");
    }
}
